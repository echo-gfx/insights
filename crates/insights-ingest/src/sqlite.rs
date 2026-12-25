//! Optional read-only adapters. Private capture formats stay in the vendor tools.
use crate::{
    events::{Events, ZoneRecord},
    manifest::ManifestAssetKind,
};
use anyhow::{Context, Result, ensure};
use insights_model::{SourceFormat, TraceSession, TrackDomain};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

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

pub fn read(path: &Path, kind: ManifestAssetKind) -> Result<TraceSession> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let pix = kind == ManifestAssetKind::Pix;
    let mut events = Events::new(if pix {
        SourceFormat::Pix
    } else {
        SourceFormat::NsightSystems
    });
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
        // Only the user-configured absolute path can select native code. Capture
        // paths and manifest fields never select an SQLite extension.
        if let Some(file) = std::env::var_os("INSIGHTS_PIX_STORAGE") {
            let path = Path::new(&file);
            ensure!(
                path.is_absolute() && path.is_file(),
                "set INSIGHTS_PIX_STORAGE to the absolute path of the trusted Microsoft PixStorage.dll"
            );
            // SAFETY: operator-supplied trusted extension. No other SQL executes
            // between enabling extension loading and disabling it.
            unsafe {
                db.load_extension_enable()?;
                let loaded = db.load_extension(path, Some("sqlite3_batchexpand_init"));
                db.load_extension_disable()?;
                loaded?;
            }
        }
        events.session.device.backend = Some("D3D12".into());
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
            let sql=format!("SELECT e.BeginTimestamp,e.EndTimestamp,n.Value,coalesce(l.Value,'')||'/'||t.Id,NULL
                FROM {table} e JOIN PixEventInfo p ON e.EventId=p.Id JOIN Strings n ON p.NameId=n.Id JOIN {join}
                WHERE e.BeginTimestamp >= (SELECT Value FROM CaptureFacts WHERE Id=2)
                  AND e.EndTimestamp <= (SELECT Value FROM CaptureFacts WHERE Id=24)");
            read_rows(&db,&mut events,table,domain,&sql).context("expected a PIX Timing Capture with INSIGHTS_PIX_STORAGE set to PixStorage.dll. Link GPU captures as attachments")?;
        }
    } else {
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
    }
    events
        .finish()
        .context("no usable CPU/GPU events. Check export version and selected capture providers")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_pix_without_timing_tables_stays_available_but_invalid_timing_data_fails() {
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
