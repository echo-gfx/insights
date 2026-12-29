//! Official Google Perfetto `trace_processor_shell` adapter: exports `.pftrace`/`.pb`/`.gz`
//! into a fingerprinted SQLite cache and maps standard Perfetto SQL tables into [`TraceSession`].

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use insights_model::{
    AnnotationValue, CallStackTable, CounterSample, CounterTrack, FlowEdge, FlowKind,
    RawAnnotation, RawSlice, SourceFormat, StringPool, TraceSession, Track, TrackId, TrackKind,
};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::canonical_path;
use insights_tools::process::run_with_timeout;
use insights_tools::trace_processor::{TraceProcessorMissing, discover_binary};
use rusqlite::{Connection, OpenFlags};
use rustc_hash::FxHashMap;

use crate::vendor_cli::converter_timeout;

const PERFETTO_SQLITE_CACHE_SCHEMA: u32 = 1;

/// Export `path` via official `trace_processor_shell -e <sqlite>` (cached by file fingerprint)
/// and read the resulting SQLite database into a [`TraceSession`].
pub(super) fn read_via_trace_processor(path: &Path, use_cache: bool) -> Result<TraceSession> {
    let meta = path
        .metadata()
        .with_context(|| format!("missing Perfetto trace {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() > 0,
        "missing or empty Perfetto trace {}",
        path.display()
    );

    let Some(tp_exe) = discover_binary() else {
        return Err(anyhow::Error::new(TraceProcessorMissing::current()));
    };

    let fp = FileFingerprint::from_path(path)?;
    let variant = cache::tool_variant(&tp_exe);
    let key = cache::cache_key(PERFETTO_SQLITE_CACHE_SCHEMA, path, &fp, &variant, "sqlite");
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "perfetto",
        Some("INSIGHTS_PERFETTO_CACHE_DIR"),
        &key,
        "perfetto.sqlite",
        use_cache,
        |staged| {
            let mut cmd = Command::new(&tp_exe);
            cmd.arg("-e").arg(staged).arg(&capture);

            let out = run_with_timeout(&mut cmd, converter_timeout()).with_context(|| {
                format!(
                    "running Perfetto trace_processor_shell via '{}'",
                    tp_exe.display()
                )
            })?;
            if !out.status.success() {
                let stderr = out.stderr_lossy();
                bail!(
                    "trace_processor_shell failed ({}): {}",
                    out.status,
                    if stderr.is_empty() {
                        "no error output"
                    } else {
                        &stderr
                    }
                );
            }
            ensure!(
                staged.is_file() && staged.metadata().is_ok_and(|m| m.len() > 0),
                "trace_processor_shell succeeded without producing an exported SQLite database"
            );
            Ok(())
        },
    )?;

    read_exported_sqlite(artifact.path())
}

#[derive(Default)]
struct TrackMeta {
    name: Option<String>,
    track_type: Option<String>,
    parent_id: Option<i64>,
    utid: Option<i64>,
    upid: Option<i64>,
    cpu: Option<i64>,
    unit: Option<String>,
    has_gpu_dim: bool,
}

struct ThreadMeta {
    tid: i64,
    name: Option<String>,
    upid: Option<i64>,
}

struct ProcessMeta {
    pid: i64,
    name: Option<String>,
}

struct RawDbSlice {
    slice_id: i64,
    track_id: i64,
    ts: i64,
    dur: i64,
    depth: u16,
    name: String,
    category: String,
}

/// Read an SQLite database exported by `trace_processor_shell -e` into [`TraceSession`].
pub(super) fn read_exported_sqlite(db_path: &Path) -> Result<TraceSession> {
    let db = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("open Perfetto exported SQLite '{}'", db_path.display()))?;

    let mut processes: FxHashMap<i64, ProcessMeta> = FxHashMap::default();
    if let Ok(mut stmt) = db.prepare("SELECT upid, pid, name FROM process") {
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let upid: i64 = r.get(0)?;
            let pid: i64 = r.get::<_, Option<i64>>(1)?.unwrap_or(0);
            let name: Option<String> = r.get(2)?;
            processes.insert(upid, ProcessMeta { pid, name });
        }
    }

    let mut threads: FxHashMap<i64, ThreadMeta> = FxHashMap::default();
    if let Ok(mut stmt) = db.prepare("SELECT utid, tid, name, upid FROM thread") {
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let utid: i64 = r.get(0)?;
            let tid: i64 = r.get::<_, Option<i64>>(1)?.unwrap_or(0);
            let name: Option<String> = r.get(2)?;
            let upid: Option<i64> = r.get(3)?;
            threads.insert(utid, ThreadMeta { tid, name, upid });
        }
    }

    let mut tracks_meta: FxHashMap<i64, TrackMeta> = FxHashMap::default();
    let mut dim_arg_to_tracks: FxHashMap<i64, Vec<i64>> = FxHashMap::default();
    let mut src_arg_to_tracks: FxHashMap<i64, Vec<i64>> = FxHashMap::default();
    let track_cols: Vec<String> = db
        .prepare("PRAGMA table_info(track)")
        .ok()
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(1))
                .ok()
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    ensure!(
        track_cols.iter().any(|c| c.eq_ignore_ascii_case("id")),
        "Perfetto exported SQLite missing `track` table; upgrade trace_processor_shell via `insights doctor --download-trace-processor`"
    );
    let has_col = |name: &str| track_cols.iter().any(|c| c.eq_ignore_ascii_case(name));
    let track_sql = format!(
        "SELECT id, {}, {}, {}, {}, {} FROM track",
        if has_col("name") { "name" } else { "NULL" },
        if has_col("type") { "type" } else { "NULL" },
        if has_col("parent_id") {
            "parent_id"
        } else {
            "NULL"
        },
        if has_col("dimension_arg_set_id") {
            "dimension_arg_set_id"
        } else {
            "NULL"
        },
        if has_col("source_arg_set_id") {
            "source_arg_set_id"
        } else {
            "NULL"
        },
    );
    {
        let mut stmt = db
            .prepare(&track_sql)
            .context("failed to read Perfetto `track` table")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let name: Option<String> = r.get(1)?;
            let track_type: Option<String> = r.get(2)?;
            let parent_id: Option<i64> = r.get(3)?;
            let dim_arg_set_id: Option<i64> = r.get(4)?;
            let src_arg_set_id: Option<i64> = r.get(5)?;
            if let Some(arg_id) = dim_arg_set_id {
                dim_arg_to_tracks.entry(arg_id).or_default().push(id);
            }
            if let Some(arg_id) = src_arg_set_id {
                src_arg_to_tracks.entry(arg_id).or_default().push(id);
            }
            tracks_meta.insert(
                id,
                TrackMeta {
                    name,
                    track_type,
                    parent_id,
                    ..Default::default()
                },
            );
        }
    }

    // Legacy Perfetto (< v50) fallback when `dimension_arg_set_id` is absent from `track`.
    if !has_col("dimension_arg_set_id") {
        if let Ok(mut stmt) = db.prepare("SELECT id, utid FROM thread_track") {
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let utid: Option<i64> = r.get(1)?;
                if let Some(meta) = tracks_meta.get_mut(&id) {
                    meta.utid = utid;
                }
            }
        }
        if let Ok(mut stmt) = db.prepare("SELECT id, upid FROM process_track") {
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let upid: Option<i64> = r.get(1)?;
                if let Some(meta) = tracks_meta.get_mut(&id) {
                    meta.upid = upid;
                }
            }
        }
        if let Ok(mut stmt) = db.prepare("SELECT id FROM gpu_track") {
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                if let Some(meta) = tracks_meta.get_mut(&id) {
                    meta.has_gpu_dim = true;
                }
            }
        }
    }

    // Hydrate track dimension/source metadata from `args` (utid, upid, cpu, gpu, unit).
    if (!dim_arg_to_tracks.is_empty() || !src_arg_to_tracks.is_empty())
        && let Ok(mut stmt) = db.prepare(
            "SELECT arg_set_id, key, int_value, string_value FROM args \
             WHERE key IN ('utid', 'upid', 'cpu', 'gpu', 'ugpu', 'hwqueue_id', 'unit', 'unit_name')",
        )
    {
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let arg_set_id: i64 = r.get(0)?;
            let key: String = r.get(1)?;
            let int_val: Option<i64> = r.get(2)?;
            let str_val: Option<String> = r.get(3)?;
            if let Some(tids) = dim_arg_to_tracks.get(&arg_set_id) {
                for &tid in tids {
                    if let Some(meta) = tracks_meta.get_mut(&tid) {
                        match key.as_str() {
                            "utid" => meta.utid = int_val,
                            "upid" => meta.upid = int_val,
                            "cpu" => meta.cpu = int_val,
                            "gpu" | "ugpu" | "hwqueue_id" => meta.has_gpu_dim = true,
                            "unit" | "unit_name" if meta.unit.is_none() => {
                                meta.unit = str_val.clone();
                            }
                            _ => {}
                        }
                    }
                }
            }
            if let Some(tids) = src_arg_to_tracks.get(&arg_set_id) {
                for &tid in tids {
                    if let Some(meta) = tracks_meta.get_mut(&tid)
                        && matches!(key.as_str(), "unit" | "unit_name")
                        && meta.unit.is_none()
                    {
                        meta.unit = str_val.clone();
                    }
                }
            }
        }
    }

    // Read all completed slices (`dur >= 0`).
    let mut raw_slices: Vec<RawDbSlice> = Vec::new();
    let mut min_ts: Option<i64> = None;
    let mut max_ts: Option<i64> = None;
    let mut slice_arg_sets: FxHashMap<i64, Vec<usize>> = FxHashMap::default();
    {
        let mut stmt = db
            .prepare(
                "SELECT id, track_id, ts, dur, depth, name, category, arg_set_id \
                 FROM slice WHERE dur >= 0 ORDER BY track_id, ts, depth",
            )
            .context("Perfetto exported SQLite missing `slice` table")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let slice_id: i64 = r.get(0)?;
            let track_id: i64 = r.get(1)?;
            let ts: i64 = r.get(2)?;
            let dur: i64 = r.get(3)?;
            let depth = u16::try_from(r.get::<_, i64>(4)?.max(0)).unwrap_or(u16::MAX);
            let name = r
                .get::<_, Option<String>>(5)?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "slice".to_owned());
            let category = r.get::<_, Option<String>>(6)?.unwrap_or_default();
            let arg_set_id: Option<i64> = r.get(7)?;
            // A final instant still belongs to the recording's half-open range.
            let end_ts = ts.saturating_add(dur.max(1));
            min_ts = Some(min_ts.map_or(ts, |m| m.min(ts)));
            max_ts = Some(max_ts.map_or(end_ts, |m| m.max(end_ts)));
            let idx = raw_slices.len();
            if let Some(aid) = arg_set_id {
                slice_arg_sets.entry(aid).or_default().push(idx);
            }
            raw_slices.push(RawDbSlice {
                slice_id,
                track_id,
                ts,
                dur,
                depth,
                name,
                category,
            });
        }
    }

    // Load `debug.*` annotations attached to slices.
    let mut slice_annotations: FxHashMap<usize, Vec<(String, DbArgVal)>> = FxHashMap::default();
    if !slice_arg_sets.is_empty()
        && let Ok(mut stmt) = db.prepare(
            "SELECT arg_set_id, key, int_value, real_value, string_value, value_type \
             FROM args WHERE key LIKE 'debug.%'",
        )
    {
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let arg_set_id: i64 = r.get(0)?;
            let Some(indices) = slice_arg_sets.get(&arg_set_id) else {
                continue;
            };
            let key_raw: String = r.get(1)?;
            let key = key_raw
                .strip_prefix("debug.")
                .unwrap_or(&key_raw)
                .to_owned();
            let int_v: Option<i64> = r.get(2)?;
            let real_v: Option<f64> = r.get(3)?;
            let str_v: Option<String> = r.get(4)?;
            let val_type: Option<String> = r.get(5)?;
            let val = match val_type.as_deref() {
                Some("bool") => int_v.map(|v| DbArgVal::Bool(v != 0)),
                Some("uint") => int_v.map(|v| DbArgVal::Uint(v as u64)),
                Some("int") => int_v.map(DbArgVal::Int),
                Some("real") => real_v.map(DbArgVal::Float),
                _ => str_v
                    .map(DbArgVal::Str)
                    .or_else(|| int_v.map(DbArgVal::Int))
                    .or_else(|| real_v.map(DbArgVal::Float)),
            };
            if let Some(v) = val {
                for &idx in indices {
                    slice_annotations
                        .entry(idx)
                        .or_default()
                        .push((key.clone(), v.clone()));
                }
            }
        }
    }

    // Read counters (`counter` table).
    let mut counters_by_track: BTreeMap<i64, Vec<(i64, f64)>> = BTreeMap::new();
    if let Ok(mut stmt) =
        db.prepare("SELECT track_id, ts, value FROM counter ORDER BY track_id, ts")
    {
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let track_id: i64 = r.get(0)?;
            let ts: i64 = r.get(1)?;
            let value: f64 = r.get(2)?;
            if !value.is_finite() {
                continue;
            }
            min_ts = Some(min_ts.map_or(ts, |m| m.min(ts)));
            let end = ts.saturating_add(1);
            max_ts = Some(max_ts.map_or(end, |m| m.max(end)));
            counters_by_track
                .entry(track_id)
                .or_default()
                .push((ts, value));
        }
    }

    let origin_ts = min_ts.unwrap_or(0);
    let session_end_ns = max_ts
        .map(|m| {
            if m >= origin_ts {
                m.abs_diff(origin_ts)
            } else {
                0
            }
        })
        .unwrap_or(0);

    // Group slices by original Perfetto `track_id` in deterministic order.
    let mut slices_by_db_track: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (idx, s) in raw_slices.iter().enumerate() {
        slices_by_db_track.entry(s.track_id).or_default().push(idx);
    }

    let mut strings = StringPool::default();
    let mut db_track_to_id: FxHashMap<i64, TrackId> = FxHashMap::default();
    for (seq, &db_tid) in slices_by_db_track.keys().enumerate() {
        db_track_to_id.insert(db_tid, seq as TrackId);
    }

    let mut slice_loc: FxHashMap<i64, (TrackId, u16, u32, u64, insights_model::TrackDomain)> =
        FxHashMap::default();
    let mut tracks = Vec::with_capacity(slices_by_db_track.len());

    for (db_tid, slice_indices) in slices_by_db_track {
        let track_id = db_track_to_id[&db_tid];
        let meta = tracks_meta.get(&db_tid);
        let (display_name, kind) = resolve_track_identity(db_tid, meta, &threads, &processes);
        let domain = kind.domain();
        let parent_id = meta
            .and_then(|m| m.parent_id)
            .and_then(|pid| db_track_to_id.get(&pid).copied());
        let name_id = strings.intern(&display_name);

        let mut raw_vec = Vec::with_capacity(slice_indices.len());
        let mut anns = Vec::new();
        let mut slice_ids_and_starts = Vec::with_capacity(slice_indices.len());
        for idx in slice_indices {
            let s = &raw_slices[idx];
            let start_ns = s.ts.saturating_sub(origin_ts).max(0) as u64;
            let dur_ns = s.dur.max(0) as u64;
            let s_name_id = strings.intern(&s.name);
            let s_cat_id = strings.intern(&s.category);
            let local_idx = raw_vec.len();
            raw_vec.push(RawSlice {
                start_ns,
                dur_ns,
                depth: s.depth,
                name_id: s_name_id,
                category_id: s_cat_id,
                correlation_key: None,
            });
            slice_ids_and_starts.push((s.slice_id, start_ns));
            if let Some(entries) = slice_annotations.remove(&idx) {
                for (k, v) in entries {
                    let key_id = strings.intern(&k);
                    let value = match v {
                        DbArgVal::Int(i) => AnnotationValue::Int(i),
                        DbArgVal::Uint(u) => AnnotationValue::Uint(u),
                        DbArgVal::Float(f) => AnnotationValue::Double(f),
                        DbArgVal::Bool(b) => AnnotationValue::Bool(b),
                        DbArgVal::Str(sv) => AnnotationValue::String(strings.intern(&sv)),
                    };
                    anns.push((local_idx, RawAnnotation { key_id, value }));
                }
            }
        }
        let (track, placed) =
            Track::from_raw_slices_detailed(track_id, name_id, kind, parent_id, raw_vec, anns);
        for ((slice_id, start_ns), loc) in slice_ids_and_starts.into_iter().zip(placed) {
            if let Some((depth, slice_index)) = loc {
                slice_loc.insert(slice_id, (track_id, depth, slice_index, start_ns, domain));
            }
        }
        tracks.push(track);
    }

    // Build flow edges from `flow` table.
    let mut flows = Vec::new();
    if let Ok(mut stmt) = db.prepare("SELECT slice_out, slice_in FROM flow") {
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let out_id: i64 = r.get(0)?;
            let in_id: i64 = r.get(1)?;
            if let (
                Some(&(src_track_id, src_depth, src_slice_index, src_ts_ns, src_dom)),
                Some(&(dst_track_id, dst_depth, dst_slice_index, dst_ts_ns, dst_dom)),
            ) = (slice_loc.get(&out_id), slice_loc.get(&in_id))
            {
                let kind = if src_dom == insights_model::TrackDomain::Cpu
                    && dst_dom == insights_model::TrackDomain::Gpu
                {
                    FlowKind::CpuToGpu
                } else {
                    FlowKind::CrossTrack
                };
                flows.push(FlowEdge {
                    flow_id: flows.len() as u64,
                    kind,
                    src_track_id,
                    src_depth,
                    src_slice_index,
                    src_ts_ns,
                    dst_track_id,
                    dst_depth,
                    dst_slice_index,
                    dst_ts_ns,
                });
            }
        }
    }

    // Build counter tracks.
    let mut counters = Vec::with_capacity(counters_by_track.len());
    for (db_tid, raw_samples) in counters_by_track {
        let meta = tracks_meta.get(&db_tid);
        let name = resolve_counter_name(db_tid, meta, &threads, &processes);
        let unit = meta.and_then(|m| m.unit.clone());
        let samples: Vec<CounterSample> = raw_samples
            .into_iter()
            .map(|(ts, value)| CounterSample {
                timestamp_ns: ts.saturating_sub(origin_ts).max(0) as u64,
                value,
            })
            .collect();
        let track = CounterTrack::new(name, unit, samples);
        if !track.is_empty() {
            counters.push(track);
        }
    }

    Ok(TraceSession {
        source_format: SourceFormat::Perfetto,
        metadata: Default::default(),
        checkpoints: Vec::new(),
        resources: Vec::new(),
        warnings: Vec::new(),
        device: Default::default(),
        start_ns: 0,
        end_ns: session_end_ns,
        strings,
        stacks: CallStackTable::default(),
        frames: Vec::new(),
        tracks,
        counters,
        flows,
    })
}

#[derive(Clone)]
enum DbArgVal {
    Int(i64),
    Uint(u64),
    Float(f64),
    Bool(bool),
    Str(String),
}

fn resolve_track_identity(
    db_tid: i64,
    meta: Option<&TrackMeta>,
    threads: &FxHashMap<i64, ThreadMeta>,
    processes: &FxHashMap<i64, ProcessMeta>,
) -> (String, TrackKind) {
    let explicit_name = meta
        .and_then(|m| m.name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let track_type = meta.and_then(|m| m.track_type.as_deref()).unwrap_or("");
    let is_gpu_type = meta.is_some_and(|m| m.has_gpu_dim)
        || track_type.starts_with("gpu_")
        || matches!(
            track_type,
            "gpu_render_stage" | "vulkan_events" | "drm_fence" | "drm_vblank"
        )
        || track_type.contains("gpu");

    if is_gpu_type {
        let queue_name = explicit_name
            .map(str::to_owned)
            .unwrap_or_else(|| format!("GPU Track #{db_tid}"));
        return (queue_name.clone(), TrackKind::GpuQueue { queue_name });
    }

    if let Some(utid) = meta.and_then(|m| m.utid) {
        let th = threads.get(&utid);
        let tid = th.map(|t| t.tid.max(0) as u64).unwrap_or(0);
        let thread_name = explicit_name
            .or_else(|| th.and_then(|t| t.name.as_deref()).filter(|s| !s.is_empty()))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Thread {tid}"));
        let display = if let Some(upid) = th.and_then(|t| t.upid)
            && let Some(proc_name) = processes
                .get(&upid)
                .and_then(|p| p.name.as_deref())
                .filter(|s| !s.is_empty())
            && !thread_name.contains(proc_name)
        {
            format!("{proc_name} · {thread_name}")
        } else {
            thread_name
        };
        return (display, TrackKind::Thread { tid });
    }

    let fallback_name = explicit_name
        .map(str::to_owned)
        .or_else(|| {
            meta.and_then(|m| m.upid)
                .and_then(|upid| processes.get(&upid))
                .map(|p| {
                    p.name
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Process {}", p.pid))
                })
        })
        .unwrap_or_else(|| format!("Track #{db_tid}"));

    if looks_like_gpu_track_name(&fallback_name) {
        (
            fallback_name.clone(),
            TrackKind::GpuQueue {
                queue_name: fallback_name,
            },
        )
    } else {
        (fallback_name, TrackKind::Generic)
    }
}

fn looks_like_gpu_track_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("gpu")
        || lower.contains("queue")
        || lower.contains("render stage")
        || lower.contains("vulkan")
        || lower.contains("d3d12")
}

fn resolve_counter_name(
    db_tid: i64,
    meta: Option<&TrackMeta>,
    threads: &FxHashMap<i64, ThreadMeta>,
    processes: &FxHashMap<i64, ProcessMeta>,
) -> String {
    let base = meta
        .and_then(|m| m.name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("counter");
    if let Some(cpu) = meta.and_then(|m| m.cpu) {
        return format!("{base} (cpu {cpu})");
    }
    if let Some(utid) = meta.and_then(|m| m.utid)
        && let Some(th) = threads.get(&utid)
    {
        let label = th
            .name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("tid {}", th.tid));
        return format!("{base} ({label})");
    }
    if let Some(upid) = meta.and_then(|m| m.upid)
        && let Some(proc) = processes.get(&upid)
    {
        let label = proc
            .name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("pid {}", proc.pid));
        return format!("{base} ({label})");
    }
    if base == "counter" {
        format!("Counter #{db_tid}")
    } else {
        base.to_owned()
    }
}
