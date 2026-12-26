//! Keep large mutation replies lossless even after their source version is retired.
//! Plain JSON remains readable and small acknowledgments avoid compression entirely.
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::io::{Cursor, Read, Write};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const MIN_BYTES: usize = 256 * 1024;

pub(super) fn encode(db: &Connection, result: &Value) -> Result<String> {
    let json = serde_json::to_string(result)?;
    if json.len() < MIN_BYTES {
        return Ok(json);
    }
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1));
    archive.start_file("reply.json", options)?;
    archive.write_all(json.as_bytes())?;
    let bytes = archive.finish()?.into_inner();
    if bytes.len() * 2 + 32 >= json.len() {
        return Ok(json);
    }
    // The existing column contains JSON text. SQLite's codecs avoid another dependency.
    Ok(db.query_row(
        "SELECT json_object('siaocutReceiptZip1', hex(?1))",
        [bytes],
        |row| row.get(0),
    )?)
}

pub(super) fn decode(db: &Connection, stored: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(stored)?;
    let Some(hex) = value.get("siaocutReceiptZip1").and_then(Value::as_str) else {
        return Ok(value);
    };
    let bytes: Vec<u8> = db.query_row("SELECT unhex(?1)", [hex], |row| row.get(0))?;
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let mut json = String::new();
    archive.by_name("reply.json")?.read_to_string(&mut json)?;
    Ok(serde_json::from_str(&json)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db,
        editing::{ProjectMutation, ProjectOperation, mutate},
        project,
    };
    use rusqlite::params;
    use tempfile::tempdir;

    #[test]
    fn large_offset_and_undo_return_their_original_receipts_across_reopen() -> Result<()> {
        let temp = tempdir()?;
        let path = temp.path().join("project.db");
        let mut db = db::open_at(&path)?;
        let source = temp.path().join("source.wav");
        std::fs::write(&source, b"fixture")?;
        let id = project::create(&mut db, &source, None)?.id;
        db.execute(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<1023)
             INSERT INTO segments(id,project_id,start_seconds,end_seconds,text)
             SELECT 's-'||i,?1,i/16.0,i/16.0+0.03125,'字幕 '||i FROM n",
            [&id],
        )?;
        let base = project::snapshot(&db, &id, "baseline")?.id;
        let shift = ProjectMutation {
            project_id: id.clone(),
            mutation_id: "shift".into(),
            expected_version_id: Some(base.clone()),
            operation: ProjectOperation::OffsetAll {
                segment_count: 1024,
                delta: 0.1,
            },
        };
        let shifted = mutate(&mut db, &shift)?;
        let shifted_project = &shifted["structureEdit"]["project"];
        assert_eq!(shifted_project["subtitleQuality"]["issueCount"], 2047);
        assert_eq!(shifted_project["transcript"]["segments"][0]["start"], 0.1);
        let undo = ProjectMutation {
            project_id: id.clone(),
            mutation_id: "undo".into(),
            expected_version_id: project::current_version_id(&db, &id)?,
            operation: ProjectOperation::Undo,
        };
        let restored = mutate(&mut db, &undo)?;
        assert_eq!(restored["versionId"], base);
        assert_eq!(restored["project"]["subtitleQuality"]["issueCount"], 2047);
        assert_eq!(
            restored["project"]["transcript"]["segments"][0]["start"],
            0.0
        );
        drop(db);

        let mut db = db::open_at(&path)?;
        for (request, expected) in [(&shift, &shifted), (&undo, &restored)] {
            let raw = serde_json::to_string(expected)?;
            let stored: String = db.query_row(
                "SELECT response_json FROM editing_receipts WHERE project_id=?1 AND mutation_id=?2",
                params![&id, &request.mutation_id],
                |row| row.get(0),
            )?;
            assert!(stored.len() * 2 < raw.len());
            assert_eq!(mutate(&mut db, request)?, *expected);
            // Pre-existing plain JSON receipts must work without conversion.
            assert_eq!(decode(&db, &raw)?, *expected);
        }
        assert_eq!(project::current_version_id(&db, &id)?, Some(base.clone()));
        let snapshot: String = db.query_row(
            "SELECT snapshot_json FROM versions WHERE id=?1",
            [&base],
            |row| row.get(0),
        )?;
        assert!(snapshot.len() * 2 < serde_json::to_vec(&restored)?.len());
        Ok(())
    }
}
