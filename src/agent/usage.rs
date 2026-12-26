use crate::model::AgentRunBatch;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub fn record(
    db: &Connection,
    batch_id: &str,
    request_id: Option<&str>,
    usage: Option<&Value>,
    retries: u32,
) -> Result<()> {
    if request_id.is_none() && usage.is_none() && retries == 0 {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE agent_run_batches SET provider_request_id=?2,usage_json=?3,retry_count=?4
         WHERE id=?1 AND status='running'",
        params![
            batch_id,
            request_id,
            usage.map(serde_json::to_string).transpose()?,
            retries
        ],
    )?;
    if changed == 1 && (request_id.is_some() || retries > 0) {
        tx.execute(
            "UPDATE agent_runs SET provider_request_id=COALESCE(?2,provider_request_id),retry_count=retry_count+?3
             WHERE id=(SELECT run_id FROM agent_run_batches WHERE id=?1)",
            params![batch_id, request_id, retries],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn codex_usage(value: &Value) -> Option<Value> {
    // Never store arbitrary CLI events or unrecognized text in the project.
    let tokens = [
        "input_tokens",
        "cached_input_tokens",
        "output_tokens",
        "total_tokens",
    ]
    .into_iter()
    .filter_map(|key| Some((key.to_owned(), Value::from(value.get(key)?.as_u64()?))))
    .collect::<serde_json::Map<_, _>>();
    (!tokens.is_empty()).then_some(Value::Object(tokens))
}

#[derive(Default)]
struct Counter {
    sum: u64,
    reported: usize,
}

impl Counter {
    fn include(&mut self, amount: Option<u64>) {
        if let Some(next) = amount.and_then(|n| self.sum.checked_add(n)) {
            self.sum = next;
            self.reported += 1;
        }
    }
    fn known(&self) -> Option<u64> {
        (self.reported > 0).then_some(self.sum)
    }
}

pub fn summary(batches: &[AgentRunBatch]) -> Option<Value> {
    let mut input = Counter::default();
    let mut cached = Counter::default();
    let mut output = Counter::default();
    let mut total = Counter::default();
    let mut attempted = 0;
    let mut retried = false;
    for batch in batches {
        // Reused translations are seeded as completed without a new provider call.
        if batch.attempt_count == 0 && batch.usage.is_none() {
            continue;
        }
        attempted += 1;
        retried |= batch.attempt_count > 1 || batch.retry_count > 0;
        let Some(usage) = &batch.usage else { continue };
        let number = |keys: &[&str]| keys.iter().find_map(|key| usage.get(key)?.as_u64());
        let read = number(&["cache_read_input_tokens"]);
        let write = number(&["cache_creation_input_tokens"]);
        // Messages reports cache reads and writes outside its ordinary input count.
        let prompt = number(&["input_tokens", "prompt_tokens", "promptTokenCount"])
            .and_then(|n| n.checked_add(read.unwrap_or_default()))
            .and_then(|n| n.checked_add(write.unwrap_or_default()));
        let completion = number(&["output_tokens", "completion_tokens", "candidatesTokenCount"])
            .and_then(|n| n.checked_add(number(&["thoughtsTokenCount"]).unwrap_or_default()));
        let cache = read
            .or_else(|| {
                number(&[
                    "cached_input_tokens",
                    "cachedContentTokenCount",
                    "prompt_cache_hit_tokens",
                ])
            })
            .or_else(|| {
                usage
                    .pointer("/input_tokens_details/cached_tokens")?
                    .as_u64()
            })
            .or_else(|| {
                usage
                    .pointer("/prompt_tokens_details/cached_tokens")?
                    .as_u64()
            });
        // A reported total takes priority. Cached inputs are already part of prompt.
        let tokens = number(&["total_tokens", "totalTokenCount"])
            .or_else(|| prompt?.checked_add(completion?));
        total.include(tokens);
        input.include(prompt);
        output.include(completion);
        cached.include(cache);
    }
    (attempted > 0).then(|| {
        json!({
            "total_tokens": total.known(),
            "input_tokens": input.known(),
            "output_tokens": output.known(),
            "cached_input_tokens": cached.known(),
            "reported_batches": total.reported,
            "attempted_batches": attempted,
            "input_batches": input.reported,
            "output_batches": output.reported,
            "cached_batches": cached.reported,
            // Only one receipt is stored per batch. A retry may have cost more.
            "complete": total.reported == attempted && !retried,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(usage: Option<Value>) -> AgentRunBatch {
        AgentRunBatch {
            id: "batch".into(),
            status: "completed".into(),
            ordinal: 0,
            segment_ids: vec![],
            codex_thread_id: None,
            provider_request_id: None,
            usage,
            retry_count: 0,
            attempt_count: 1,
            started_at: None,
            completed_at: None,
            error_code: None,
            error_message: None,
        }
    }

    #[test]
    fn twenty_receipts_are_counted_once_including_different_providers_and_caches() {
        let input = [
            json!({"input_tokens":100,"output_tokens":20,"input_tokens_details":{"cached_tokens":30}}),
            json!({"prompt_tokens":100,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":30}}),
            json!({"input_tokens":60,"cache_creation_input_tokens":10,"cache_read_input_tokens":30,"output_tokens":20}),
            json!({"promptTokenCount":100,"cachedContentTokenCount":30,"candidatesTokenCount":17,"thoughtsTokenCount":3,"totalTokenCount":120}),
            json!({"input_tokens":100,"cached_input_tokens":30,"output_tokens":20}),
        ];
        let rows = (0..20)
            .map(|i| batch(Some(input[i % input.len()].clone())))
            .collect::<Vec<_>>();
        let total = summary(&rows).unwrap();
        assert_eq!(total["input_tokens"], 2000);
        assert_eq!(total["cached_input_tokens"], 600);
        assert_eq!(total["output_tokens"], 400);
        assert_eq!(total["total_tokens"], 2400);
        assert_eq!(total["reported_batches"], 20);
        assert_eq!(total["complete"], true);
        assert_eq!(summary(&rows).unwrap(), total);
    }

    #[test]
    fn reused_translation_is_not_an_unreported_call() {
        let mut reused = batch(None);
        reused.attempt_count = 0;
        assert!(summary(std::slice::from_ref(&reused)).is_none());

        let fresh = batch(Some(json!({"total_tokens":120})));
        let usage = summary(&[reused, fresh]).unwrap();
        assert_eq!(usage["attempted_batches"], 1);
        assert_eq!(usage["reported_batches"], 1);
        assert_eq!(usage["total_tokens"], 120);
        assert_eq!(usage["complete"], true);
    }

    #[test]
    fn missing_usage_is_never_zero_and_queued_work_is_not_counted() {
        let mut queued = batch(None);
        queued.status = "queued".into();
        queued.attempt_count = 0;
        assert!(summary(std::slice::from_ref(&queued)).is_none());
        let missing = summary(&[batch(None)]).unwrap();
        assert_eq!(missing["complete"], false);
        assert!(missing["total_tokens"].is_null());
        let mut failed = batch(Some(json!({"total_tokens":90})));
        failed.status = "failed".into();
        let partial = summary(&[
            failed,
            batch(None),
            batch(Some(json!({"input_tokens":0}))),
            queued,
        ])
        .unwrap();
        assert_eq!(partial["total_tokens"], 90);
        assert_eq!(partial["input_tokens"], 0);
        assert_eq!(partial["input_batches"], 1);
        assert!(partial["output_tokens"].is_null());
        assert!(partial["cached_input_tokens"].is_null());
        assert_eq!(partial["reported_batches"], 1);
        assert_eq!(partial["attempted_batches"], 3);
        assert_eq!(partial["complete"], false);
        let mut retried = batch(Some(json!({"total_tokens":30})));
        retried.attempt_count = 2;
        assert_eq!(summary(&[retried]).unwrap()["complete"], false);
    }
}
