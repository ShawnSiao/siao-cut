mod anthropic;
mod gemini;
mod openai;
mod openai_compatible;
mod transport;

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
pub(crate) mod test_support;

use std::time::Duration;

use serde_json::Value;

use super::{
    network::NetworkStore,
    types::{AiModelInfo, AiProtocol, ResolvedAiService},
};
use crate::ai_services::error::AiError;

pub struct GenerationInput {
    pub model_id: String,
    pub system: String,
    pub prompt: String,
    pub schema_name: String,
    pub schema: Value,
}

#[derive(Clone, Debug)]
pub struct ProviderOutput {
    pub output_text: String,
    pub provider_request_id: Option<String>,
    pub usage: Option<Value>,
    pub retry_count: u32,
}

#[derive(Debug)]
pub struct ProviderFailure {
    pub error: AiError,
    pub provider_request_id: Option<String>,
    pub retry_after: Option<Duration>,
    pub usage: Option<Value>,
}

impl ProviderFailure {
    fn invalid_generation(payload: &Value, request_id: Option<String>) -> Self {
        Self {
            error: AiError::InvalidResponse,
            provider_request_id: payload
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or(request_id),
            usage: payload
                .get("usage")
                .or_else(|| payload.get("usageMetadata"))
                .cloned(),
            retry_after: None,
        }
    }
}

impl From<AiError> for ProviderFailure {
    fn from(error: AiError) -> Self {
        Self {
            error,
            provider_request_id: None,
            retry_after: None,
            usage: None,
        }
    }
}

pub fn list_models(
    service: &ResolvedAiService,
    network: &NetworkStore,
) -> Result<Vec<AiModelInfo>, ProviderFailure> {
    let _provider_id = service.provider_id;
    match service.protocol {
        AiProtocol::OpenaiResponses => openai::list_models(service, network),
        AiProtocol::AnthropicMessages => anthropic::list_models(service, network),
        AiProtocol::GeminiGenerateContent => gemini::list_models(service, network),
        AiProtocol::OpenaiChatCompletions => openai_compatible::list_models(service, network),
    }
}

pub fn generate(
    service: &ResolvedAiService,
    network: &NetworkStore,
    input: &GenerationInput,
) -> Result<ProviderOutput, ProviderFailure> {
    // A lost response may already have consumed quota. Never repeat a generation implicitly.
    generate_once(service, network, input)
}

fn generate_once(
    service: &ResolvedAiService,
    network: &NetworkStore,
    input: &GenerationInput,
) -> Result<ProviderOutput, ProviderFailure> {
    match service.protocol {
        AiProtocol::OpenaiResponses => openai::generate(service, network, input),
        AiProtocol::AnthropicMessages => anthropic::generate(service, network, input),
        AiProtocol::GeminiGenerateContent => gemini::generate(service, network, input),
        AiProtocol::OpenaiChatCompletions => openai_compatible::generate(service, network, input),
    }
}
