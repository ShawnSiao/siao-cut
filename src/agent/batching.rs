const MAX_SEGMENTS: usize = 60;
const MAX_CHARACTERS: usize = 12_000;
const MAX_SINGLE_SEGMENT_CHARACTERS: usize = 24_000;

use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::collections::HashMap;

// The stored plan partitions a task. Move each segment into its batch exactly once,
// including when checking previously completed batches on resume.
pub fn take_segments(payload: &mut Value) -> Result<HashMap<String, Value>> {
    let Some(Value::Array(segments)) = payload
        .as_object_mut()
        .and_then(|task| task.remove("segments"))
    else {
        bail!("agent_batch_incomplete: Agent 任务缺少字幕段")
    };
    let mut by_id = HashMap::with_capacity(segments.len());
    for segment in segments {
        let id = segment["id"]
            .as_str()
            .ok_or_else(|| anyhow!("agent_batch_incomplete: Agent 任务缺少字幕段 ID"))?;
        if by_id.insert(id.to_owned(), segment).is_some() {
            bail!("agent_segment_duplicate: Agent 任务包含重复字幕段")
        }
    }
    Ok(by_id)
}

pub fn payload_for_batch(
    common: &Value,
    by_id: &mut HashMap<String, Value>,
    expected_ids: &[String],
) -> Result<Value> {
    let segments = expected_ids
        .iter()
        .map(|id| {
            by_id
                .remove(id)
                .ok_or_else(|| anyhow!("agent_batch_incomplete: Agent 批次字幕段不完整"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut batch = common.clone();
    batch["segments"] = Value::Array(segments);
    Ok(batch)
}

pub fn plan(db: &Connection, kind: &str, segment_ids: &[String]) -> Result<Vec<Vec<String>>> {
    let mut statement = db.prepare("SELECT length(text) FROM segments WHERE id=?1")?;
    let mut character_counts = Vec::with_capacity(segment_ids.len());
    for segment_id in segment_ids {
        let count = statement
            .query_row([segment_id], |row| row.get::<_, i64>(0))
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("agent_batch_incomplete: 字幕段不存在：{segment_id}"))?;
        character_counts.push(count.max(0) as usize);
    }
    split(
        segment_ids,
        &character_counts,
        matches!(kind, "summary" | "speaker_names"),
    )
}

pub fn split(
    segment_ids: &[String],
    character_counts: &[usize],
    atomic: bool,
) -> Result<Vec<Vec<String>>> {
    if segment_ids.len() != character_counts.len() {
        bail!("agent_batch_incomplete: Agent 批次字符统计不完整")
    }
    if character_counts
        .iter()
        .any(|count| *count > MAX_SINGLE_SEGMENT_CHARACTERS)
    {
        bail!("payload_too_large: 单条字幕超过 AI 任务限制")
    }
    if atomic {
        return Ok(vec![segment_ids.to_vec()]);
    }
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut characters = 0;
    for (id, count) in segment_ids.iter().zip(character_counts) {
        if !current.is_empty()
            && (current.len() >= MAX_SEGMENTS || characters + count > MAX_CHARACTERS)
        {
            batches.push(std::mem::take(&mut current));
            characters = 0;
        }
        current.push(id.clone());
        characters += count;
    }
    if !current.is_empty() {
        batches.push(current);
    }
    Ok(batches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::api_executor;
    use serde_json::json;

    #[test]
    fn long_translation_keeps_wire_size_proportional_to_the_current_batch() {
        let ids = (0..1_200).map(|i| format!("s-{i:08x}")).collect::<Vec<_>>();
        let segments = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                json!({
                    "id":id, "start":i, "end":i+1, "text":"测试字幕",
                    "sourceHash":crate::translation::source_hash("测试字幕"),
                    "currentTranslation":null, "translationStatus":null, "confidence":0.9,
                    "words":[{"text":"测试","start":i,"end":i+1,"confidence":0.9}]
                })
            })
            .collect::<Vec<_>>();
        let mut task = json!({
            "kind":"translate", "language":"en", "baseVersionId":"v-1",
            "translationContext":{"segmentIds":ids, "targetLanguage":"en", "glossary":[]}
        });
        // Before projection each batch sent its own text plus every task ID.
        let original = task.clone();
        task["segments"] = Value::Array(segments);
        let mut common = api_executor::remote_payload(task.clone()).unwrap();
        let mut by_id = take_segments(&mut common).unwrap();
        let mut before = 0;
        let mut after = 0;
        let plan = split(&ids, &[4; 1_200], false).unwrap();
        assert_eq!(plan.len(), 20);
        let mut offset = 0;
        for ids in plan {
            let end = offset + ids.len();
            let mut previous = original.clone();
            previous["segments"] = json!(&task["segments"].as_array().unwrap()[offset..end]);
            before += serde_json::to_vec(&previous).unwrap().len();
            let batch = payload_for_batch(&common, &mut by_id, &ids).unwrap();
            let size = serde_json::to_vec(&batch).unwrap().len();
            assert!(size < 6_000, "unexpected batch size: {size}");
            after += size;
            offset = end;
        }
        assert_eq!(offset, 1_200);
        assert!(by_id.is_empty());
        assert!(after * 4 < before);
        println!("1,200-segment fixture: {before} -> {after} task JSON bytes");
    }

    #[test]
    fn splits_on_segment_and_character_limits() {
        let ids = (0..61)
            .map(|index| format!("s-{index}"))
            .collect::<Vec<_>>();
        assert_eq!(
            split(&ids, &vec![10; 61], false)
                .unwrap()
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            vec![60, 1]
        );
        let ids = vec!["a".into(), "b".into(), "c".into()];
        assert_eq!(split(&ids, &[8_000, 5_000, 1], false).unwrap().len(), 2);
    }
}
