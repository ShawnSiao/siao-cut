use crate::{
    model::{AgentPatchItem, AgentPatchSet, Project},
    project, translation,
    util::{new_id, now},
};
use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use std::collections::BTreeSet;

struct ProposedItem {
    segment_id: Option<String>,
    target: String,
    before_text: String,
    after_text: String,
    current_text: String,
    reason: String,
    confidence: Option<f64>,
    status: String,
}

struct ReviewItem {
    id: String,
    set_id: String,
    project_id: String,
    language: Option<String>,
    target: String,
    before_text: String,
    after_text: String,
    current_text_at_submit: String,
    reason: String,
    status: String,
    segment_id: Option<String>,
}

pub(crate) fn validate_processed_segments(expected: &BTreeSet<&str>, result: &Value) -> Result<()> {
    let processed = result
        .get("processedSegmentIds")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("agent_batch_incomplete: Agent 结果缺少已处理字幕段"))?;
    let mut processed_ids = BTreeSet::new();
    for value in processed {
        let id = value
            .as_str()
            .ok_or_else(|| anyhow!("agent_output_invalid: 已处理字幕段 ID 无效"))?;
        if !processed_ids.insert(id) {
            bail!("agent_segment_duplicate: Agent 结果重复声明字幕段")
        }
        if !expected.contains(id) {
            bail!("agent_segment_unauthorized: Agent 结果包含批次外字幕段")
        }
    }
    if &processed_ids != expected {
        bail!("agent_batch_incomplete: Agent 未确认处理批次中的全部字幕段")
    }
    Ok(())
}

pub(crate) fn stage_in_transaction(
    tx: &Transaction<'_>,
    task_id: &str,
    project_id: &str,
    kind: &str,
    language: Option<&str>,
    base_version_id: &str,
    response: &Value,
) -> Result<AgentPatchSet> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_patch_sets WHERE task_id=?1)",
        [task_id],
        |row| row.get(0),
    )?;
    if exists {
        bail!("task_patch_already_submitted: 任务已提交过补丁")
    }
    let (status, items) = if kind == "proofread"
        && response
            .get("patches")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        if response.get("segments").is_some()
            || [
                ("taskId", task_id),
                ("projectId", project_id),
                ("kind", kind),
            ]
            .iter()
            .any(|(field, expected)| {
                response
                    .get(*field)
                    .is_some_and(|value| value.as_str() != Some(*expected))
            })
        {
            bail!("agent_output_invalid: 校对结果与当前任务不匹配")
        }
        if project::current_version_id(tx, project_id)?.as_deref() != Some(base_version_id) {
            bail!("agent_project_version_conflict: 校对期间项目版本已变化，请重新校对")
        }
        // An empty stored scope must not fall back to all current project segments.
        let ids = tx
            .prepare("SELECT segment_id FROM task_segments WHERE task_id=?1")?
            .query_map([task_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            bail!("agent_batch_incomplete: 校对任务没有目标字幕")
        }
        validate_processed_segments(&ids.iter().map(String::as_str).collect(), response)?;
        ("no_changes", Vec::new())
    } else {
        let base_project = load_version_project(tx, project_id, base_version_id)?;
        let items = proposed_items(tx, project_id, kind, language, &base_project, response)?;
        if items.is_empty() {
            bail!("Agent 响应没有可审阅的修改")
        }
        ("pending_review", items)
    };
    let patch_set_id = new_id("patch");
    let created_at = now();
    tx.execute(
        "INSERT INTO agent_patch_sets(id,task_id,project_id,kind,language,status,base_version_id,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![&patch_set_id, task_id, project_id, kind, language, status, base_version_id, &created_at],
    )?;
    for (ordinal, item) in items.iter().enumerate() {
        tx.execute(
            "INSERT INTO agent_patch_items(id,patch_set_id,segment_id,target,before_text,after_text,current_text_at_submit,reason,confidence,status,ordinal) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![new_id("pi"), &patch_set_id, &item.segment_id, &item.target, &item.before_text, &item.after_text, &item.current_text, &item.reason, item.confidence, &item.status, ordinal as i64],
        )?;
    }
    load_by_task(tx, task_id)
}

fn load_version_project(db: &Connection, project_id: &str, version_id: &str) -> Result<Project> {
    let raw: String = db
        .query_row(
            "SELECT snapshot_json FROM versions WHERE id=?1 AND project_id=?2",
            params![version_id, project_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow!("任务基线版本不存在：{version_id}"))?;
    Ok(serde_json::from_str(&raw)?)
}

fn proposed_items(
    db: &Connection,
    project_id: &str,
    kind: &str,
    language: Option<&str>,
    base_project: &Project,
    response: &Value,
) -> Result<Vec<ProposedItem>> {
    if kind == "speaker_names" {
        let raw_items = response
            .get("speakers")
            .and_then(Value::as_array)
            .filter(|items| !items.is_empty())
            .ok_or_else(|| anyhow!("人物姓名任务响应需要非空 speakers 数组"))?;
        let mut seen = BTreeSet::new();
        let mut proposed = Vec::with_capacity(raw_items.len());
        for item in raw_items {
            let speaker_id = item
                .get("speakerId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("人物姓名建议缺少 speakerId"))?;
            if !seen.insert(speaker_id.to_owned()) {
                bail!("同一人物不能在一个任务中重复提交")
            }
            let current: String = db
                .query_row(
                    "SELECT label FROM speakers WHERE id=?1 AND project_id=?2",
                    params![speaker_id, project_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| anyhow!("项目中不存在人物：{speaker_id}"))?;
            let before = item
                .get("before")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("人物姓名建议缺少 before"))?;
            if before != current {
                bail!("patch_before_mismatch: 人物姓名建议与当前标签不一致")
            }
            let after = item
                .get("after")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("人物姓名建议缺少非空 after"))?;
            let confidence = item.get("confidence").and_then(Value::as_f64);
            if confidence.is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value)) {
                bail!("补丁置信度必须在 0 到 1 之间")
            }
            proposed.push(ProposedItem {
                segment_id: None,
                target: format!("speaker_name:{speaker_id}"),
                before_text: current.clone(),
                after_text: after.to_owned(),
                current_text: current,
                reason: item
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or("文本证据支持的人物姓名建议")
                    .to_owned(),
                confidence,
                status: "pending".into(),
            });
        }
        return Ok(proposed);
    }
    if kind == "summary" {
        let after = response
            .get("summary")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| anyhow!("摘要任务需要非空 summary"))?;
        let before = db
            .query_row(
                "SELECT text FROM summaries WHERE project_id=?1",
                [project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();
        return Ok(vec![ProposedItem {
            segment_id: None,
            target: "summary".into(),
            before_text: before.clone(),
            after_text: after.trim().to_owned(),
            current_text: before,
            reason: response
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("Agent 摘要建议")
                .to_owned(),
            confidence: response.get("confidence").and_then(Value::as_f64),
            status: "pending".into(),
        }]);
    }

    let raw_items = response
        .get("patches")
        .or_else(|| response.get("segments"))
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| anyhow!("任务响应需要非空 patches 数组"))?;
    let target = match kind {
        "translate" => "translation",
        "cut" => "cut",
        _ => "transcript",
    };
    if target == "translation" && language.is_none() {
        bail!("翻译任务缺少目标语言")
    }
    let uses_patch_shape = response.get("patches").is_some();
    let mut seen = BTreeSet::new();
    let mut proposed = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let segment_id = item
            .get("segmentId")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("补丁缺少 segmentId"))?;
        if !seen.insert(segment_id.to_owned()) {
            bail!("同一字幕段不能在一个任务中重复提交")
        }
        let base_segment = base_project
            .transcript
            .segments
            .iter()
            .find(|segment| segment.id == segment_id)
            .ok_or_else(|| anyhow!("任务基线中不存在字幕段：{segment_id}"))?;
        let before = if uses_patch_shape {
            item.get("before")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("补丁缺少 before"))?
        } else {
            &base_segment.text
        };
        if before != base_segment.text {
            bail!("patch_before_mismatch: 补丁原文与任务基线不一致")
        }
        let after = item
            .get("after")
            .or_else(|| item.get("text"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("补丁缺少 after"))?;
        if after.trim().is_empty() && target != "cut" {
            bail!("补丁建议文本不能为空")
        }
        let reason = item
            .get("reason")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("Agent 建议")
            .to_owned();
        let confidence = item.get("confidence").and_then(Value::as_f64);
        if confidence.is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value)) {
            bail!("补丁置信度必须在 0 到 1 之间")
        }
        let current_source: String = db
            .query_row(
                "SELECT text FROM segments WHERE id=?1 AND project_id=?2",
                params![segment_id, project_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("当前项目中不存在字幕段：{segment_id}"))?;
        let current_text = if target == "translation" {
            db.query_row(
                "SELECT text FROM translation_segments WHERE project_id=?1 AND language=?2 AND segment_id=?3",
                params![project_id, language, segment_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default()
        } else {
            current_source.clone()
        };
        proposed.push(ProposedItem {
            segment_id: Some(segment_id.to_owned()),
            target: target.into(),
            before_text: before.to_owned(),
            after_text: after.trim().to_owned(),
            current_text,
            reason,
            confidence,
            status: if current_source == base_segment.text {
                "pending".into()
            } else {
                "conflict".into()
            },
        });
    }
    Ok(proposed)
}

pub fn load_by_task(db: &Connection, task_id: &str) -> Result<AgentPatchSet> {
    let set_id: String = db
        .query_row(
            "SELECT id FROM agent_patch_sets WHERE task_id=?1",
            [task_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow!("任务尚无待审补丁：{task_id}"))?;
    load_set(db, &set_id)
}

pub fn for_project(db: &Connection, project_id: &str) -> Result<Vec<AgentPatchSet>> {
    let ids = db
        .prepare("SELECT id FROM agent_patch_sets WHERE project_id=?1 ORDER BY created_at DESC")?
        .query_map([project_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.into_iter().map(|id| load_set(db, &id)).collect()
}

fn load_set(db: &Connection, set_id: &str) -> Result<AgentPatchSet> {
    let (task_id, project_id, kind, language, status, base_version_id, created_at): (
        String,
        String,
        String,
        Option<String>,
        String,
        String,
        String,
    ) = db.query_row(
        "SELECT task_id,project_id,kind,language,status,base_version_id,created_at FROM agent_patch_sets WHERE id=?1",
        [set_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
    )?;
    let mut items = db
        .prepare("SELECT id,segment_id,target,before_text,after_text,current_text_at_submit,reason,confidence,status FROM agent_patch_items WHERE patch_set_id=?1 ORDER BY ordinal")?
        .query_map([set_id], |row| {
            Ok(AgentPatchItem {
                id: row.get(0)?,
                segment_id: row.get(1)?,
                target: row.get(2)?,
                before_text: row.get(3)?,
                after_text: row.get(4)?,
                current_text: row.get(5)?,
                reason: row.get(6)?,
                confidence: row.get(7)?,
                status: row.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for item in &mut items {
        let current = match item.target.as_str() {
            "transcript" | "cut" => db
                .query_row(
                    "SELECT text FROM segments WHERE id=?1 AND project_id=?2",
                    params![&item.segment_id, &project_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or_default(),
            "translation" => db
                .query_row(
                    "SELECT text FROM translation_segments WHERE project_id=?1 AND language=?2 AND segment_id=?3",
                    params![&project_id, &language, &item.segment_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or_default(),
            "summary" => db
                .query_row(
                    "SELECT text FROM summaries WHERE project_id=?1",
                    [&project_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or_default(),
            target if target.starts_with("speaker_name:") => db
                .query_row(
                    "SELECT label FROM speakers WHERE id=?1 AND project_id=?2",
                    params![target.trim_start_matches("speaker_name:"), &project_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or_default(),
            _ => item.current_text.clone(),
        };
        if item.status == "pending" && current != item.current_text {
            item.status = "conflict".into();
        }
        item.current_text = current;
    }
    Ok(AgentPatchSet {
        id: set_id.to_owned(),
        task_id,
        kind,
        language,
        status,
        base_version_id,
        created_at,
        items,
    })
}

pub fn review_item(
    db: &mut Connection,
    patch_item_id: &str,
    action: &str,
) -> Result<(String, AgentPatchSet)> {
    validate_review_action(action)?;
    let tx = crate::write_transaction::WriteTransaction::begin(db)?;
    let item = load_review_item(&tx, patch_item_id)?
        .ok_or_else(|| anyhow!("补丁不存在：{patch_item_id}"))?;
    assert_reviewable(&item)?;
    if action == "apply" && !apply_precondition_matches(&tx, &item)? {
        tx.execute(
            "UPDATE agent_patch_items SET status='conflict' WHERE id=?1",
            [&item.id],
        )?;
        tx.commit()?;
        bail!("patch_current_changed: 当前项目内容已变化，旧补丁不能应用")
    }
    let changed_project = if action == "apply" {
        apply_review_item(&tx, &item)?;
        true
    } else {
        false
    };
    tx.execute(
        "UPDATE agent_patch_items SET status=?2 WHERE id=?1",
        params![&item.id, if action == "apply" { "applied" } else { "kept" }],
    )?;
    finalize_if_resolved(&tx, &item.set_id)?;
    if changed_project {
        project::snapshot_in_transaction(
            &tx,
            &item.project_id,
            &format!("应用 Agent 建议：{}", item.reason),
        )?;
    }
    let project_id = item.project_id.clone();
    let set_id = item.set_id.clone();
    tx.commit()?;
    Ok((project_id, load_set(db, &set_id)?))
}

pub fn review_all(
    db: &mut Connection,
    task_id: &str,
    action: &str,
) -> Result<(String, AgentPatchSet)> {
    validate_review_action(action)?;
    let tx = crate::write_transaction::WriteTransaction::begin(db)?;
    let set_id: String = tx
        .query_row(
            "SELECT id FROM agent_patch_sets WHERE task_id=?1",
            [task_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow!("任务尚无待审补丁：{task_id}"))?;
    let item_ids = tx
        .prepare(
            "SELECT id FROM agent_patch_items WHERE patch_set_id=?1 AND status IN ('pending','conflict') ORDER BY ordinal",
        )?
        .query_map([&set_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if item_ids.is_empty() {
        bail!("任务没有待审补丁")
    }
    let items = item_ids
        .iter()
        .map(|item_id| {
            load_review_item(&tx, item_id)?.ok_or_else(|| anyhow!("补丁不存在：{item_id}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let project_id = items[0].project_id.clone();

    if action == "apply" {
        let mut conflicts = Vec::new();
        for item in &items {
            assert_reviewable(item)?;
            if !apply_precondition_matches(&tx, item)? {
                conflicts.push(item.id.clone());
            }
        }
        if !conflicts.is_empty() {
            for item_id in conflicts {
                tx.execute(
                    "UPDATE agent_patch_items SET status='conflict' WHERE id=?1",
                    [item_id],
                )?;
            }
            tx.commit()?;
            bail!("patch_current_changed: 当前项目内容已变化，整批旧补丁均未应用")
        }
        for item in &items {
            apply_review_item(&tx, item)?;
            tx.execute(
                "UPDATE agent_patch_items SET status='applied' WHERE id=?1",
                [&item.id],
            )?;
        }
        finalize_if_resolved(&tx, &set_id)?;
        project::snapshot_in_transaction(
            &tx,
            &project_id,
            &format!("批量应用 Agent 建议（{} 项）", items.len()),
        )?;
    } else {
        for item in &items {
            assert_reviewable(item)?;
            tx.execute(
                "UPDATE agent_patch_items SET status='kept' WHERE id=?1",
                [&item.id],
            )?;
        }
        finalize_if_resolved(&tx, &set_id)?;
    }
    tx.commit()?;
    Ok((project_id, load_set(db, &set_id)?))
}

fn validate_review_action(action: &str) -> Result<()> {
    if !["apply", "keep"].contains(&action) {
        bail!("审阅动作必须为 apply 或 keep")
    }
    Ok(())
}

fn load_review_item(db: &Connection, patch_item_id: &str) -> Result<Option<ReviewItem>> {
    db.query_row(
        "SELECT pi.id,ps.id,ps.project_id,ps.language,pi.target,pi.before_text,pi.after_text,pi.current_text_at_submit,pi.reason,pi.status,pi.segment_id FROM agent_patch_items pi JOIN agent_patch_sets ps ON ps.id=pi.patch_set_id WHERE pi.id=?1",
        [patch_item_id],
        |row| {
            Ok(ReviewItem {
                id: row.get(0)?,
                set_id: row.get(1)?,
                project_id: row.get(2)?,
                language: row.get(3)?,
                target: row.get(4)?,
                before_text: row.get(5)?,
                after_text: row.get(6)?,
                current_text_at_submit: row.get(7)?,
                reason: row.get(8)?,
                status: row.get(9)?,
                segment_id: row.get(10)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn assert_reviewable(item: &ReviewItem) -> Result<()> {
    if !["pending", "conflict"].contains(&item.status.as_str()) {
        bail!("补丁已经审阅：{}", item.id)
    }
    Ok(())
}

fn apply_precondition_matches(db: &Connection, item: &ReviewItem) -> Result<bool> {
    if item.status == "conflict" {
        return Ok(false);
    }
    let matches = match item.target.as_str() {
        "transcript" | "cut" => {
            let Some(segment_id) = item.segment_id.as_deref() else {
                return Ok(false);
            };
            db.query_row(
                "SELECT text FROM segments WHERE id=?1 AND project_id=?2",
                params![segment_id, &item.project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|current| current == item.current_text_at_submit)
        }
        "translation" => {
            let Some(segment_id) = item.segment_id.as_deref() else {
                return Ok(false);
            };
            let Some(language) = item.language.as_deref() else {
                return Ok(false);
            };
            let source_matches = db
                .query_row(
                    "SELECT text FROM segments WHERE id=?1 AND project_id=?2",
                    params![segment_id, &item.project_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .is_some_and(|current| current == item.before_text);
            let current_translation = db
                .query_row(
                    "SELECT text FROM translation_segments WHERE project_id=?1 AND language=?2 AND segment_id=?3",
                    params![&item.project_id, language, segment_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .unwrap_or_default();
            let glossary_versions: (Option<i64>, i64) = db.query_row(
                "SELECT t.glossary_version,pg.current_version
                 FROM agent_patch_sets ps
                 JOIN tasks t ON t.id=ps.task_id
                 JOIN project_glossaries pg ON pg.project_id=ps.project_id
                 WHERE ps.id=?1",
                [&item.set_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            source_matches
                && glossary_versions.0 == Some(glossary_versions.1)
                && current_translation == item.current_text_at_submit
        }
        "summary" => {
            let current = db
                .query_row(
                    "SELECT text FROM summaries WHERE project_id=?1",
                    [&item.project_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .unwrap_or_default();
            current == item.current_text_at_submit
        }
        target if target.starts_with("speaker_name:") => db
            .query_row(
                "SELECT label FROM speakers WHERE id=?1 AND project_id=?2",
                params![target.trim_start_matches("speaker_name:"), &item.project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|current| current == item.current_text_at_submit),
        _ => bail!("未知补丁目标：{}", item.target),
    };
    Ok(matches)
}

fn apply_review_item(tx: &Connection, item: &ReviewItem) -> Result<()> {
    match item.target.as_str() {
        "transcript" => {
            let segment_id = item
                .segment_id
                .as_deref()
                .ok_or_else(|| anyhow!("补丁缺少字幕段"))?;
            let changed = tx.execute(
                "UPDATE segments SET text=?2 WHERE id=?1 AND project_id=?3 AND text=?4",
                params![
                    segment_id,
                    &item.after_text,
                    &item.project_id,
                    &item.current_text_at_submit
                ],
            )?;
            if changed != 1 {
                bail!("patch_current_changed: 当前字幕已变化，旧补丁不能应用")
            }
            translation::invalidate_segments(tx, &item.project_id, &[segment_id])?;
        }
        "translation" => {
            let segment_id = item
                .segment_id
                .as_deref()
                .ok_or_else(|| anyhow!("补丁缺少字幕段"))?;
            let language = item
                .language
                .as_deref()
                .ok_or_else(|| anyhow!("补丁缺少目标语言"))?;
            let source_text: String = tx.query_row(
                "SELECT text FROM segments WHERE id=?1 AND project_id=?2",
                params![segment_id, &item.project_id],
                |row| row.get(0),
            )?;
            if source_text != item.before_text {
                bail!("patch_current_changed: 原字幕已变化，旧译文补丁不能应用")
            }
            let glossary_version: i64 = tx.query_row(
                "SELECT current_version FROM project_glossaries WHERE project_id=?1",
                [&item.project_id],
                |row| row.get(0),
            )?;
            let timestamp = now();
            tx.execute("INSERT INTO translations(project_id,language,status,updated_at,glossary_version) VALUES(?1,?2,'stale',?3,?4) ON CONFLICT(project_id,language) DO UPDATE SET updated_at=excluded.updated_at,glossary_version=excluded.glossary_version",params![&item.project_id,language,&timestamp,glossary_version])?;
            let changed = tx.execute(
                "INSERT INTO translation_segments(project_id,language,segment_id,text,source_hash,status,updated_at) VALUES(?1,?2,?3,?4,?5,'current',?6) ON CONFLICT(project_id,language,segment_id) DO UPDATE SET text=excluded.text,source_hash=excluded.source_hash,status='current',updated_at=excluded.updated_at WHERE translation_segments.text=?7",
                params![
                    &item.project_id,
                    language,
                    segment_id,
                    &item.after_text,
                    translation::source_hash(&source_text),
                    &timestamp,
                    &item.current_text_at_submit
                ],
            )?;
            if changed != 1 {
                bail!("patch_current_changed: 当前译文已变化，旧补丁不能应用")
            }
            translation::refresh_language_status(
                tx,
                &item.project_id,
                language,
                glossary_version.max(0) as u32,
            )?;
        }
        "summary" => {
            let changed = tx.execute(
                "INSERT INTO summaries(project_id,text,updated_at) VALUES(?1,?2,?3) ON CONFLICT(project_id) DO UPDATE SET text=excluded.text,updated_at=excluded.updated_at WHERE summaries.text=?4",
                params![
                    &item.project_id,
                    &item.after_text,
                    now(),
                    &item.current_text_at_submit
                ],
            )?;
            if changed != 1 {
                bail!("patch_current_changed: 当前摘要已变化，旧补丁不能应用")
            }
        }
        "cut" => {
            let segment_id = item
                .segment_id
                .as_deref()
                .ok_or_else(|| anyhow!("补丁缺少字幕段"))?;
            let (start, end): (f64, f64) = tx.query_row(
                "SELECT start_seconds,end_seconds FROM segments WHERE id=?1 AND project_id=?2 AND text=?3",
                params![segment_id, &item.project_id, &item.current_text_at_submit],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            tx.execute("INSERT INTO edits(id,project_id,kind,status,segment_id,start_seconds,end_seconds,reason,created_at) VALUES(?1,?2,'semantic_cut','applied',?3,?4,?5,?6,?7)",params![new_id("e"),&item.project_id,segment_id,start,end,&item.reason,now()])?;
        }
        target if target.starts_with("speaker_name:") => {
            let speaker_id = target.trim_start_matches("speaker_name:");
            let changed = tx.execute(
                "UPDATE speakers SET label=?3 WHERE id=?1 AND project_id=?2 AND label=?4",
                params![
                    speaker_id,
                    &item.project_id,
                    &item.after_text,
                    &item.current_text_at_submit
                ],
            )?;
            if changed != 1 {
                bail!("patch_current_changed: 当前人物名称已变化，旧补丁不能应用")
            }
        }
        _ => bail!("未知补丁目标：{}", item.target),
    }
    Ok(())
}

fn finalize_if_resolved(db: &Connection, set_id: &str) -> Result<()> {
    let (task_id, project_id): (String, String) = db.query_row(
        "SELECT task_id,project_id FROM agent_patch_sets WHERE id=?1",
        [set_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let unresolved: i64 = db.query_row(
        "SELECT COUNT(*) FROM agent_patch_items WHERE patch_set_id=?1 AND status IN ('pending','conflict')",
        [set_id],
        |row| row.get(0),
    )?;
    let applied: i64 = db.query_row(
        "SELECT COUNT(*) FROM agent_patch_items WHERE patch_set_id=?1 AND status='applied'",
        [set_id],
        |row| row.get(0),
    )?;
    let set_status = if unresolved > 0 {
        if applied > 0 {
            "partially_applied"
        } else {
            "pending_review"
        }
    } else if applied > 0 {
        "applied"
    } else {
        "kept"
    };
    db.execute(
        "UPDATE agent_patch_sets SET status=?2 WHERE id=?1",
        params![set_id, set_status],
    )?;
    if unresolved == 0 {
        let completed_at = now();
        db.execute(
            "UPDATE tasks SET status='done',completed_at=?2 WHERE id=?1",
            params![&task_id, &completed_at],
        )?;
        db.execute(
            "UPDATE workflows SET status='completed',updated_at=?2 WHERE task_id=?1",
            params![&task_id, &completed_at],
        )?;
        db.execute(
            "INSERT INTO task_events(task_id,project_id,kind,progress,message,created_at) VALUES(?1,?2,'completed',1,'补丁审阅完成',?3)",
            params![&task_id, &project_id, &completed_at],
        )?;
    }
    Ok(())
}
