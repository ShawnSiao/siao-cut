use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::ai_services::{
    config::AiServiceStore,
    network::NetworkStore,
    providers::{self, GenerationInput},
    types::ResolvedAiService,
};

use super::execution::ExecutionTarget;

pub fn validate_target(target: &ExecutionTarget) -> Result<Option<String>> {
    let home = crate::db::home_dir();
    validate_target_with(
        target,
        &AiServiceStore::for_home(&home),
        &NetworkStore::for_home(&home),
    )
}

fn validate_target_with(
    target: &ExecutionTarget,
    services: &AiServiceStore,
    network: &NetworkStore,
) -> Result<Option<String>> {
    let ExecutionTarget::Api {
        service_config_id,
        service_revision,
        network_revision,
        ..
    } = target
    else {
        return Ok(None);
    };
    let service = resolve_service(
        services,
        network,
        service_config_id,
        *service_revision,
        *network_revision,
    )?;
    if services
        .stored_credential(service_config_id)
        .map_err(ai_error)?
        .is_none()
    {
        bail!("credential_missing: 尚未保存 API Key")
    }
    Ok(Some(service.provider_id.as_str().to_owned()))
}

pub fn execute(
    target: &ExecutionTarget,
    payload: &Value,
    schema: &Value,
    record: impl FnOnce(Option<&str>, Option<&Value>, u32) -> Result<()>,
) -> Result<Value> {
    let home = crate::db::home_dir();
    execute_with(
        target,
        payload,
        schema,
        &AiServiceStore::for_home(&home),
        &NetworkStore::for_home(&home),
        record,
    )
}

fn execute_with(
    target: &ExecutionTarget,
    payload: &Value,
    schema: &Value,
    services: &AiServiceStore,
    network: &NetworkStore,
    record: impl FnOnce(Option<&str>, Option<&Value>, u32) -> Result<()>,
) -> Result<Value> {
    let ExecutionTarget::Api {
        service_config_id,
        service_revision,
        network_revision,
        model_id,
    } = target
    else {
        bail!("invalid_request: API 执行器收到非 API 目标")
    };
    let service = resolve_service(
        services,
        network,
        service_config_id,
        *service_revision,
        *network_revision,
    )?;
    let api_key = services
        .stored_credential(service_config_id)
        .map_err(ai_error)?
        .ok_or_else(|| anyhow!("credential_missing: 尚未保存 API Key"))?;
    let resolved = ResolvedAiService {
        service_config_id: Some(service_config_id.clone()),
        provider_id: service.provider_id,
        protocol: service.protocol,
        base_url: service.base_url,
        model_id: Some(model_id.clone()),
        api_key,
    };
    let remote = remote_payload(payload.clone())?;
    let kind = remote
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("polish");
    let output = providers::generate(&resolved, network, &GenerationInput {
        model_id: model_id.clone(),
        system: "只处理已明确授权的字幕文本和结构约束。不要推断、请求或返回本机文件、媒体、数据库或凭据。所有结果仅供人工审核。".to_owned(),
        prompt: serde_json::to_string(&json!({
            "protocol":"siaocut-agent-v1",
            "task":remote,
            "completionRule":"processedSegmentIds 必须恰好包含全部字幕段 ID；建议不得超出任务范围。"
        }))?,
        schema_name: format!("siaocut_{kind}_result"),
        schema: schema.clone(),
    });
    let output = match output {
        Ok(output) => output,
        Err(failure) => {
            record(
                failure.provider_request_id.as_deref(),
                failure.usage.as_ref(),
                0,
            )?;
            let request = failure
                .provider_request_id
                .as_deref()
                .map(|id| format!("；厂商请求 ID：{id}"))
                .unwrap_or_default();
            bail!(
                "{}: {}{}{}",
                failure.error.code(),
                failure.error,
                request,
                failure
                    .retry_after
                    .map(|delay| format!("；服务建议 {} 秒后再尝试，请重新授权", delay.as_secs()))
                    .unwrap_or_default()
            )
        }
    };
    // The response may already be billable even if its text fails JSON or task validation.
    record(
        output.provider_request_id.as_deref(),
        output.usage.as_ref(),
        output.retry_count,
    )?;
    serde_json::from_str(&output.output_text)
        .map_err(|_| anyhow!("invalid_response: AI 服务返回的结果不是有效 JSON"))
}

fn resolve_service(
    services: &AiServiceStore,
    network: &NetworkStore,
    service_config_id: &str,
    service_revision: u64,
    network_revision: u64,
) -> Result<crate::ai_services::types::AiServiceConfig> {
    let service = services
        .configured_service(service_config_id)
        .map_err(ai_error)?;
    if service.revision != service_revision
        || network.snapshot().map_err(ai_error)?.revision != network_revision
    {
        bail!("service_revision_changed: AI 服务配置已经改变，请重新确认")
    }
    Ok(service)
}

fn ai_error(error: crate::ai_services::error::AiError) -> anyhow::Error {
    anyhow!("{}: {}", error.code(), error)
}

/// Canonical task shared by approval, the API and Codex. Keep the richer manual
/// claim untouched. Applying this projection again at the API boundary is safe.
pub(crate) fn remote_payload(mut payload: Value) -> Result<Value> {
    let remote = payload
        .as_object_mut()
        .ok_or_else(|| anyhow!("agent_output_invalid: Agent 任务载荷无效"))?;
    for forbidden in ["taskId", "projectId", "leaseId", "attemptCount"] {
        remote.remove(forbidden);
    }
    if remote.get("kind").and_then(Value::as_str) == Some("translate") {
        // The batch's segments are the sole source of IDs. Keep line constraints
        // and terminology, but never repeat IDs from other batches.
        let context = remote
            .get_mut("translationContext")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| anyhow!("agent_output_invalid: 翻译任务缺少翻译上下文"))?;
        context.remove("segmentIds");
        let segments = remote
            .get_mut("segments")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| anyhow!("agent_batch_incomplete: 翻译任务缺少字幕段"))?;
        for segment in segments {
            let fields = segment
                .as_object_mut()
                .ok_or_else(|| anyhow!("agent_output_invalid: 翻译任务字幕段无效"))?;
            fields.retain(|key, value| match key.as_str() {
                "id" | "text" | "start" | "end" => true,
                "currentTranslation" | "translationStatus" => !value.is_null(),
                _ => false,
            });
        }
        remote.insert("runnerRequirements".into(), json!({
            "patches": "Return exactly one translation patch per supplied segment, even when unchanged."
        }));
    }
    let serialized = serde_json::to_string(&remote)?.to_ascii_lowercase();
    for forbidden in ["mediaPath", "databasePath", "apiKey", "credential"] {
        if serialized.contains(&forbidden.to_ascii_lowercase()) {
            bail!("agent_output_invalid: AI 请求包含不允许的本机字段")
        }
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::tempdir;

    use crate::ai_services::{
        credentials::tests_support::MemoryCredentialStore,
        providers::test_support::serve_once,
        types::{AiProtocol, AiProviderId, SaveAiServiceInput},
    };

    #[test]
    fn remote_projection_removes_local_identifiers() {
        let value = remote_payload(json!({"taskId":"t","projectId":"p","leaseId":"l","attemptCount":2,"kind":"polish","segments":[{"id":"s","text":"safe"}]})).unwrap();
        assert!(value.get("taskId").is_none());
        assert!(value.get("projectId").is_none());
        assert_eq!(value["segments"][0]["text"], "safe");
    }

    fn mock_api(path: &std::path::Path, url: &str) -> (AiServiceStore, ExecutionTarget) {
        let credentials = Arc::new(MemoryCredentialStore::default());
        let services = AiServiceStore::new(path.join("ai.json"), credentials);
        let settings = services
            .save(SaveAiServiceInput {
                expected_revision: 0,
                id: None,
                provider_id: AiProviderId::Custom,
                display_name: "Mock compatible".into(),
                protocol: AiProtocol::OpenaiChatCompletions,
                base_url: Some(url.to_owned()),
                model_id: Some("test-model".into()),
                api_key: Some("memory-only-secret".into()),
            })
            .unwrap();
        let service = settings.services.first().unwrap();
        let target = ExecutionTarget::Api {
            service_config_id: service.id.clone(),
            service_revision: service.revision,
            network_revision: 0,
            model_id: "test-model".into(),
        };
        (services, target)
    }

    #[test]
    fn malformed_generation_still_reports_request_and_usage_before_rejection() {
        for body in [
            r#"{"id":"chat_bad","choices":[{"message":{"content":"incomplete"}}],"usage":{"total_tokens":19}}"#,
            r#"{"id":"chat_bad","choices":[],"usage":{"total_tokens":19}}"#,
        ] {
            let temp = tempdir().unwrap();
            let server = serve_once(200, body);
            let (services, target) = mock_api(temp.path(), &server.url);
            let mut reported = None;
            let result = execute_with(
                &target,
                &json!({"kind":"polish","segments":[]}),
                &json!({"type":"object"}),
                &services,
                &NetworkStore::for_home(temp.path()),
                |id, usage, _| {
                    reported = Some((id.map(str::to_owned), usage.cloned()));
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(
                reported,
                Some((Some("chat_bad".into()), Some(json!({"total_tokens":19}))))
            );
            server.finish();
        }
    }

    #[test]
    fn api_executor_uses_memory_credentials_and_sends_only_projected_text() {
        let temp = tempdir().unwrap();
        let server = serve_once(
            200,
            r#"{"id":"chat_1","choices":[{"message":{"content":"{\"baseVersionId\":\"v1\",\"processedSegmentIds\":[\"s1\"],\"patches\":[]}"}}],"usage":{"total_tokens":9}}"#,
        );
        let (services, target) = mock_api(temp.path(), &server.url);
        let result = execute_with(
            &target,
            &json!({
                "taskId":"task-local","projectId":"project-local","leaseId":"lease-local",
                "kind":"translate","baseVersionId":"v1","language":"en",
                "translationContext":{"segmentIds":["s1","other-batch"],"targetLanguage":"en"},
                "segments":[{"id":"s1","start":0,"end":1,"text":"safe subtitle",
                    "sourceHash":"source-hash","words":[{"text":"word-level"}],
                    "currentTranslation":"previous translation","translationStatus":"stale"}]
            }),
            &json!({"type":"object"}),
            &services,
            &NetworkStore::for_home(temp.path()),
            |id, usage, retries| {
                assert_eq!(id, Some("chat_1"));
                assert_eq!(usage, Some(&json!({"total_tokens":9})));
                assert_eq!(retries, 0);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result["baseVersionId"], "v1");
        let request = server.finish();
        let body = request.split("\r\n\r\n").nth(1).unwrap_or_default();
        assert!(body.contains("safe subtitle"));
        let wire: Value = serde_json::from_str(body).unwrap();
        let prompt: Value =
            serde_json::from_str(wire["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            prompt["task"]["segments"][0]["currentTranslation"],
            "previous translation"
        );
        assert_eq!(prompt["task"]["segments"][0]["translationStatus"], "stale");
        for forbidden in [
            "task-local",
            "project-local",
            "lease-local",
            "memory-only-secret",
            "mediaPath",
            "databasePath",
            "source-hash",
            "word-level",
            "other-batch",
        ] {
            assert!(!body.contains(forbidden), "request body leaked {forbidden}");
        }
    }
}
