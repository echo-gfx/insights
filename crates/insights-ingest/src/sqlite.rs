//! Optional read-only adapters. Private capture formats stay in the vendor tools.
use crate::{
    events::{Events, ZoneRecord},
    manifest::ManifestAssetKind,
    vendor_cli::converter_timeout,
};
use anyhow::{Context, Result, bail, ensure};
use insights_model::{SourceFormat, TraceSession, TrackDomain};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::process::run_with_timeout;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

/// Hidden CLI dispatch argument used for subprocess-isolated `PixStorage.dll` loading.
pub const INTERNAL_PIX_WORKER_ARG: &str = "__internal-pix-sqlite";

const PIX_TIMING_CACHE_SCHEMA: u32 = 1;

static SELF_WORKER_ISOLATION: AtomicBool = AtomicBool::new(false);

/// Register that the current executable handles [`INTERNAL_PIX_WORKER_ARG`] at startup so
/// `PixStorage.dll` is always loaded in an isolated child process instead of in-process.
pub fn enable_self_worker_isolation() {
    SELF_WORKER_ISOLATION.store(true, Ordering::Relaxed);
}

#[derive(Debug, Serialize, Deserialize)]
struct IsolatedZone {
    domain: TrackDomain,
    track: String,
    name: String,
    category: String,
    start: u64,
    end: u64,
    key: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct IsolatedPixPayload {
    schema_version: u32,
    zones: Vec<IsolatedZone>,
}

fn read_rows(
    db: &Connection,
    events: &mut Events,
    table: &str,
    domain: TrackDomain,
    sql: &str,
) -> Result<usize> {
    let mut query = db
        .prepare(sql)
        .with_context(|| format!("unsupported {table} schema"))?;
    let mut rows = query.query([])?;
    let mut count = 0;
    while let Some(r) = rows.next()? {
        let (a, b): (i64, i64) = (r.get(0)?, r.get(1)?);
        if a < 0 || b <= a {
            continue;
        }
        let label: String = r.get(2)?;
        let lane: String = r.get(3)?;
        let id = r
            .get::<_, Option<i64>>(4)?
            .and_then(|id| u64::try_from(id).ok());
        events.zone(ZoneRecord {
            domain,
            track: &format!("{table}/{lane}"),
            name: &label,
            category: table,
            start: a as u64,
            end: b as u64,
            key: id,
            annotations: vec![],
        });
        count += 1;
    }
    Ok(count)
}

fn query_pix_rows(db: &Connection) -> Result<Vec<IsolatedZone>> {
    let mut zones = Vec::new();
    for (table, domain, join) in [
        (
            "PixCpuExecution",
            TrackDomain::Cpu,
            "Threads t ON e.ThreadRowId=t.Id LEFT JOIN Strings l ON l.Id=t.ThreadNameId",
        ),
        (
            "PixGpuExecution",
            TrackDomain::Gpu,
            "ApiCommandQueue t ON e.ApiCommandQueueId=t.Id LEFT JOIN Strings l ON l.Id=t.NameId",
        ),
    ] {
        let sql = format!(
            "SELECT e.BeginTimestamp,e.EndTimestamp,n.Value,coalesce(l.Value,'')||'/'||t.Id,NULL
                FROM {table} e JOIN PixEventInfo p ON e.EventId=p.Id JOIN Strings n ON p.NameId=n.Id JOIN {join}
                WHERE e.BeginTimestamp >= (SELECT Value FROM CaptureFacts WHERE Id=2)
                  AND e.EndTimestamp <= (SELECT Value FROM CaptureFacts WHERE Id=24)"
        );
        let mut query = db
            .prepare(&sql)
            .with_context(|| format!("unsupported {table} schema"))
            .context("expected a PIX Timing Capture with PixStorage.dll loaded. Link GPU captures as attachments")?;
        let mut rows = query.query([])?;
        while let Some(r) = rows.next()? {
            let (a, b): (i64, i64) = (r.get(0)?, r.get(1)?);
            if a < 0 || b <= a {
                continue;
            }
            let label: String = r.get(2)?;
            let lane: String = r.get(3)?;
            let id = r
                .get::<_, Option<i64>>(4)?
                .and_then(|id| u64::try_from(id).ok());
            zones.push(IsolatedZone {
                domain,
                track: format!("{table}/{lane}"),
                name: label,
                category: table.to_owned(),
                start: a as u64,
                end: b as u64,
                key: id,
            });
        }
    }
    Ok(zones)
}

fn load_pix_storage_extension(db: &Connection, dll_path: &Path) -> Result<()> {
    ensure!(
        dll_path.is_absolute() && dll_path.is_file(),
        "set INSIGHTS_PIX_STORAGE to the absolute path of the trusted Microsoft PixStorage.dll"
    );
    // SAFETY: trusted Microsoft PixStorage.dll discovered from official install path or user
    // configuration. No other SQL executes between enabling and disabling extension loading.
    unsafe {
        db.load_extension_enable()?;
        let loaded = db.load_extension(dll_path, Some("sqlite3_batchexpand_init"));
        db.load_extension_disable()?;
        loaded?;
    }
    Ok(())
}

/// Entry point invoked by the isolated child subprocess (`__internal-pix-sqlite`) to load
/// `PixStorage.dll` and extract timing rows into `out_json_path` without risking main-process crashes.
pub fn run_pix_sqlite_worker(
    capture_path: &Path,
    dll_path: &Path,
    out_json_path: &Path,
) -> Result<()> {
    let db = Connection::open_with_flags(
        capture_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    load_pix_storage_extension(&db, dll_path)?;
    let zones = query_pix_rows(&db)?;
    let payload = IsolatedPixPayload {
        schema_version: PIX_TIMING_CACHE_SCHEMA,
        zones,
    };
    let bytes = serde_json::to_vec(&payload)?;
    std::fs::write(out_json_path, bytes)?;
    Ok(())
}

fn pix_payload_to_session(payload: IsolatedPixPayload) -> Result<TraceSession> {
    let mut events = Events::new(SourceFormat::Pix);
    events.session.device.backend = Some("D3D12".into());
    for z in payload.zones {
        events.zone(ZoneRecord {
            domain: z.domain,
            track: &z.track,
            name: &z.name,
            category: &z.category,
            start: z.start,
            end: z.end,
            key: z.key,
            annotations: vec![],
        });
    }
    events
        .finish()
        .context("no usable CPU/GPU events. Check export version and selected capture providers")
}

fn resolve_pix_worker_exe() -> Option<PathBuf> {
    if let Some(exe) = std::env::var_os("INSIGHTS_PIX_WORKER_EXE").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(exe);
        if path.is_absolute() && path.is_file() {
            return Some(path);
        }
    }
    if SELF_WORKER_ISOLATION.load(Ordering::Relaxed) {
        return std::env::current_exe().ok();
    }
    None
}

fn read_pix_via_isolated_worker(
    worker_exe: &Path,
    capture_path: &Path,
    dll_path: &Path,
    use_cache: bool,
) -> Result<TraceSession> {
    let fp = FileFingerprint::from_path(capture_path)?;
    let variant = cache::tool_variant(dll_path);
    let key = cache::cache_key(PIX_TIMING_CACHE_SCHEMA, capture_path, &fp, &variant, "json");
    let cached = cache::entry_path("pix-timing", Some("INSIGHTS_PIX_CACHE_DIR"), &key);
    if use_cache
        && let Some(dest) = cached.as_deref()
        && let Ok(bytes) = std::fs::read(dest)
        && let Ok(payload) = serde_json::from_slice::<IsolatedPixPayload>(&bytes)
        && payload.schema_version == PIX_TIMING_CACHE_SCHEMA
    {
        return pix_payload_to_session(payload);
    }

    let temp_dir = tempfile::tempdir().context("create temp dir for isolated PIX worker")?;
    let out_json = temp_dir.path().join("pix_timing.json");
    let mut cmd = Command::new(worker_exe);
    cmd.arg(INTERNAL_PIX_WORKER_ARG)
        .arg(capture_path)
        .arg(dll_path)
        .arg(&out_json);

    let out = run_with_timeout(&mut cmd, converter_timeout()).with_context(|| {
        format!(
            "running isolated PIX SQLite worker via '{}'",
            worker_exe.display()
        )
    })?;
    if !out.status.success() {
        let stderr = out.stderr_lossy();
        bail!(
            "isolated PIX SQLite worker failed ({}): {}",
            out.status,
            if stderr.is_empty() {
                "vendor PixStorage.dll exited abnormally"
            } else {
                &stderr
            }
        );
    }
    let bytes = std::fs::read(&out_json)
        .context("isolated PIX SQLite worker exited without writing timing payload")?;
    let payload: IsolatedPixPayload =
        serde_json::from_slice(&bytes).context("invalid JSON from isolated PIX SQLite worker")?;
    if use_cache && let Some(dest) = cached.as_deref() {
        let _ = cache::atomic_write_bytes(dest, &bytes);
    }
    pix_payload_to_session(payload)
}

pub fn read(path: &Path, kind: ManifestAssetKind) -> Result<TraceSession> {
    read_with_options(path, kind, true)
}

pub fn read_with_options(
    path: &Path,
    kind: ManifestAssetKind,
    use_cache: bool,
) -> Result<TraceSession> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let pix = kind == ManifestAssetKind::Pix;
    if pix {
        // A SQLite container alone does not identify a PIX Timing Capture. Keep
        // viewer-only files available, but report database and timing schema errors.
        if ManifestAssetKind::from_path(path) == ManifestAssetKind::Pix
            && !db.query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name COLLATE NOCASE IN
                    ('CaptureFacts', 'PixEventInfo', 'PixCpuExecution', 'PixGpuExecution'))",
                [],
                |row| row.get::<_, bool>(0),
            )?
        {
            return crate::viewer_only(
                path,
                SourceFormat::Pix,
                "No PIX Timing Capture tables found. Open the original capture in PIX.",
            );
        }
        // Only trusted official install paths or explicit user config can select native code.
        // Capture paths and manifest fields never select an SQLite extension.
        if let Some(dll_path) = insights_tools::resolve_pix_storage()? {
            if let Some(worker_exe) = resolve_pix_worker_exe() {
                drop(db);
                return read_pix_via_isolated_worker(&worker_exe, path, &dll_path, use_cache);
            }
            load_pix_storage_extension(&db, &dll_path)?;
        }
        let zones = query_pix_rows(&db)?;
        return pix_payload_to_session(IsolatedPixPayload {
            schema_version: PIX_TIMING_CACHE_SCHEMA,
            zones,
        });
    }
    let mut events = Events::new(SourceFormat::NsightSystems);
    for (table, domain) in [
        ("NVTX_EVENTS", TrackDomain::Cpu),
        ("DX12_API", TrackDomain::Cpu),
        ("VULKAN_API", TrackDomain::Cpu),
        ("VULKAN_DEBUG_API", TrackDomain::Cpu),
        ("VULKAN_WORKLOAD", TrackDomain::Gpu),
        ("DX12_WORKLOAD", TrackDomain::Gpu),
    ] {
        let cols = db
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if cols.is_empty() {
            continue;
        }
        let has = |name: &str| cols.iter().any(|c| c.eq_ignore_ascii_case(name));
        ensure!(
            has("start") && has("end"),
            "unsupported {table} schema, expected ns start/end"
        );
        let mut names = vec![];
        if has("text") {
            names.push("e.text");
        }
        if has("textId") {
            names.push("(SELECT value FROM StringIds WHERE id=e.textId)");
        }
        if has("nameId") {
            names.push("(SELECT value FROM StringIds WHERE id=e.nameId)");
        }
        ensure!(!names.is_empty(), "unsupported {table} event name schema");
        let label = names.join(",");
        let lane = if domain == TrackDomain::Gpu {
            if has("gpu") && has("contextId") {
                "e.gpu||'/'||coalesce(e.contextId,0)"
            } else if has("gpu") {
                "e.gpu"
            } else {
                "0"
            }
        } else if has("globalTid") {
            "e.globalTid"
        } else {
            "0"
        };
        let corr = if has("correlationId") && table != "VULKAN_DEBUG_API" {
            "nullif(e.correlationId,0)"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT e.start,e.end,coalesce({label},'{table}'),cast(coalesce({lane},0) as text),{corr} FROM {table} e WHERE e.end>e.start"
        );
        read_rows(&db, &mut events, table, domain, &sql)?;
    }
    events
        .finish()
        .context("no usable CPU/GPU events. Check export version and selected capture providers")
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn isolated_pix_worker_caches_success_and_contains_dll_crashes() {
        use std::os::unix::fs::PermissionsExt;
        let _lock = crate::vendor_cli::tests::ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();

        let wpix = dir.path().join("timing.wpix");
        let db = Connection::open(&wpix).unwrap();
        db.execute_batch("CREATE TABLE PixCpuExecution(id INTEGER)")
            .unwrap();
        drop(db);

        let fake_dll = dir.path().join("PixStorage.dll");
        std::fs::write(&fake_dll, b"fake-dll").unwrap();
        let calls_log = dir.path().join("worker_calls.log");
        let ok_worker = dir.path().join("ok_worker");
        std::fs::write(
            &ok_worker,
            format!(
                "#!/bin/sh\n\
                 echo called >> \"{}\"\n\
                 printf '{{\"schema_version\":1,\"zones\":[{{\"domain\":\"gpu\",\"track\":\"PixGpuExecution/Direct/1\",\"name\":\"Lighting\",\"category\":\"PixGpuExecution\",\"start\":1000,\"end\":4500,\"key\":null}}]}}' > \"$4\"\n",
                calls_log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ok_worker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cache_dir = dir.path().join("pix_cache");
        let mut guard = crate::vendor_cli::tests::EnvGuard::new();
        guard.set("INSIGHTS_PIX_STORAGE", &fake_dll);
        guard.set("INSIGHTS_PIX_WORKER_EXE", &ok_worker);
        guard.set("INSIGHTS_PIX_CACHE_DIR", &cache_dir);

        let s1 = read_with_options(&wpix, ManifestAssetKind::Pix, true).unwrap();
        assert_eq!(s1.source_format, SourceFormat::Pix);
        assert_eq!(s1.total_slice_count(), 1);
        let s2 = read_with_options(&wpix, ManifestAssetKind::Pix, true).unwrap();
        assert_eq!(s2.total_slice_count(), 1);
        assert_eq!(
            std::fs::read_to_string(&calls_log).unwrap().lines().count(),
            1
        );

        // Simulate a vendor DLL crash (exit 139): parent survives with a clean error.
        let crash_worker = dir.path().join("crash_worker");
        std::fs::write(&crash_worker, "#!/bin/sh\nexit 139\n").unwrap();
        std::fs::set_permissions(&crash_worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        guard.set("INSIGHTS_PIX_WORKER_EXE", &crash_worker);

        let err = read_with_options(&wpix, ManifestAssetKind::Pix, false).unwrap_err();
        assert!(
            err.to_string()
                .contains("isolated PIX SQLite worker failed")
        );
    }
    #[test]
    fn native_pix_without_timing_tables_stays_available_but_invalid_timing_data_fails() {
        let _lock = crate::vendor_cli::tests::ENV_LOCK.lock().unwrap();
        let mut guard = crate::vendor_cli::tests::EnvGuard::new();
        guard.isolate_tool_discovery();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("native.wpix");
        let db = Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE OtherData(id INTEGER)")
            .unwrap();
        let session = crate::open(&file).unwrap().session;
        assert!(session.tracks.is_empty());
        assert!(session.warnings[0].contains("Open the original capture in PIX"));
        db.execute_batch("CREATE TABLE PixCpuExecution(id INTEGER)")
            .unwrap();
        assert!(crate::open(&file).is_err());
    }

    #[test]
    fn pix_expanded_tables_preserve_queue_and_thread_domains() {
        let _lock = crate::vendor_cli::tests::ENV_LOCK.lock().unwrap();
        let mut guard = crate::vendor_cli::tests::EnvGuard::new();
        guard.isolate_tool_discovery();
        let f = tempfile::NamedTempFile::new().unwrap();
        let db = Connection::open(f.path()).unwrap();
        db.execute_batch("CREATE TABLE CaptureFacts(Id INTEGER,Value INTEGER);
        INSERT INTO CaptureFacts VALUES(2,1000),(24,11000);
        CREATE TABLE PixEventInfo(Id INTEGER,NameId INTEGER);
        INSERT INTO PixEventInfo VALUES(11,4),(12,5);
        CREATE TABLE Strings(Id INTEGER,Value TEXT);
        INSERT INTO Strings VALUES(4,'Encode'),(5,'Shadow'),(6,'Render'),(7,'Graphics Queue');
        CREATE TABLE Threads(Id INTEGER,ThreadNameId INTEGER);
        INSERT INTO Threads VALUES(9,6);
        CREATE TABLE ApiCommandQueue(Id INTEGER,NameId INTEGER);
        INSERT INTO ApiCommandQueue VALUES(8,7);
        CREATE TABLE PixGpuExecution(BeginTimestamp INTEGER,EndTimestamp INTEGER,ApiCommandQueueId INTEGER,EventId INTEGER);
        INSERT INTO PixGpuExecution VALUES(3000,8900,8,12);
        CREATE TABLE PixCpuExecution(BeginTimestamp INTEGER,EndTimestamp INTEGER,ThreadRowId INTEGER,EventId INTEGER);
        INSERT INTO PixCpuExecution VALUES(0,500,9,11),(1000,2900,9,11);").unwrap();
        let s = read(f.path(), ManifestAssetKind::Pix).unwrap();
        assert_eq!(s.total_slice_count(), 2);
        assert_eq!(s.device.backend.as_deref(), Some("D3D12"));
        let gpu = s
            .tracks
            .iter()
            .find(|t| t.domain() == TrackDomain::Gpu)
            .unwrap();
        assert_eq!(gpu.slice(0, 0).unwrap().dur_ns, 5900);
        assert_eq!(
            s.strings.get(gpu.name_id),
            Some("PixGpuExecution/Graphics Queue/8")
        );
    }
    #[test]
    fn lazy_tables_and_correlated_workload() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let db = Connection::open(f.path()).unwrap();
        db.execute_batch("CREATE TABLE StringIds(id integer, value text); INSERT INTO StringIds VALUES(1,'vkQueueSubmit'),(2,'Shadow');
          CREATE TABLE VULKAN_API(start integer, end integer, nameId integer,globalTid integer,correlationId integer);
          INSERT INTO VULKAN_API VALUES(1,100,1,2,6);
          CREATE TABLE VULKAN_WORKLOAD(start integer,end integer,nameId integer,gpu integer,correlationId integer);
          INSERT INTO VULKAN_WORKLOAD VALUES(200,800,2,0,6);").unwrap();
        let s = read(f.path(), ManifestAssetKind::NsightSystems).unwrap();
        assert_eq!(s.total_slice_count(), 2);
        assert_eq!(s.flows.len(), 1);
        assert_eq!(s.flows[0].dst_ts_ns - s.flows[0].src_ts_ns, 100);
    }
}
