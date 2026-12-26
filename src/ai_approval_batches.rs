use super::*;
use crate::agent::batching;

pub(super) fn plan(spec: &AiSendSpec, segments: &[Value]) -> Result<Vec<Vec<String>>> {
    let mut ids = Vec::with_capacity(segments.len());
    let mut counts = Vec::with_capacity(segments.len());
    for segment in segments {
        let id = segment["id"]
            .as_str()
            .ok_or_else(|| anyhow!("invalid_request: 字幕缺少 ID"))?;
        ids.push(id.to_owned());
        counts.push(segment["text"].as_str().unwrap_or_default().chars().count());
    }
    batching::split(
        &ids,
        &counts,
        matches!(spec.kind.as_str(), "summary" | "speaker_names"),
    )
}

// Only a completed prefix of the last failed translation is eligible. A change
// anywhere in the task (including glossary or receiver) invalidates all reuse.
pub(super) fn reusable_prefix(
    db: &Connection,
    spec: &AiSendSpec,
    hash: &str,
    revision: &str,
    batches: &[Vec<String>],
) -> Result<(Option<String>, u32)> {
    if spec.kind != "translate" {
        return Ok((None, 0));
    }
    let candidate = db
        .query_row(
            "SELECT a.run_id, a.preview_json, r.status FROM ai_send_approvals a
         JOIN agent_runs r ON r.id=a.run_id JOIN tasks t ON t.id=r.task_id
         WHERE a.project_id=?1 AND a.base_version_id=?2 AND t.kind='translate'
         ORDER BY a.rowid DESC LIMIT 1",
            params![spec.project_id, spec.expected_version_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((run, raw, status)) = candidate else {
        return Ok((None, 0));
    };
    let old: AiSendPreview = serde_json::from_str(&raw)?;
    if !matches!(status.as_str(), "failed" | "interrupted")
        || old.payload_hash != hash
        || old.configuration_revision != revision
        || old.spec.target != spec.target
    {
        return Ok((None, 0));
    }
    let mut stmt = db.prepare(
        "SELECT ordinal, segment_ids_json FROM agent_run_batches WHERE run_id=?1
         AND status='completed' AND result_json IS NOT NULL ORDER BY ordinal",
    )?;
    let mut rows = stmt.query([&run])?;
    let mut count = 0;
    for (index, batch) in batches.iter().enumerate() {
        let Some(row) = rows.next()? else { break };
        if row.get::<_, usize>(0)? != index
            || row.get::<_, String>(1)? != serde_json::to_string(batch)?
        {
            break;
        }
        count += 1;
    }
    Ok(((count > 0).then_some(run), count))
}

pub(super) fn seed(
    db: &Connection,
    preview: &AiSendPreview,
    run: &crate::model::AgentRun,
) -> Result<()> {
    if preview.batch_count != run.batch_count {
        bail!("ai_approval_stale: 任务批次已变化，请重新预检")
    }
    let Some(source) = &preview.reuse_from_run else {
        return Ok(());
    };
    // Copy results only. The worker validates these again before aggregation.
    let copied = db.execute(
        "UPDATE agent_run_batches AS dst
         SET status='completed',result_json=src.result_json,completed_at=?4,updated_at=?4
         FROM agent_run_batches AS src JOIN agent_runs r ON r.id=src.run_id
         WHERE dst.run_id=?1 AND src.run_id=?2 AND r.status IN ('failed','interrupted')
           AND src.ordinal=dst.ordinal AND dst.ordinal<?3 AND src.segment_ids_json=dst.segment_ids_json
           AND src.status='completed' AND src.result_json IS NOT NULL AND dst.status='queued'",
        params![run.id, source, preview.reused_batch_count, now()])?;
    if copied != preview.reused_batch_count as usize {
        bail!("ai_approval_stale: 已完成批次已变化，请重新预检")
    }
    Ok(())
}
