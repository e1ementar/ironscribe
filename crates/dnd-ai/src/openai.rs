use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::provider::{
    CompletionRequest, CompletionResponse, LlmError, LlmProvider, ProviderKind, ToolCall,
};

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    pub base_url: String,
    pub api_key: SecretString,
    pub allow_private_urls: bool,
    pub timeout_secs: u64,
    pub proxy_url: Option<String>,
}

/// Validate a base URL against SSRF in hosted mode.
pub fn validate_base_url(url: &str, allow_private: bool) -> Result<reqwest::Url, LlmError> {
    let normalized = if url.ends_with('/') {
        url.to_owned()
    } else {
        format!("{url}/")
    };
    let parsed = reqwest::Url::parse(&normalized)
        .map_err(|e| LlmError::InvalidResponse(format!("invalid base_url: {e}")))?;

    if !allow_private {
        if parsed.scheme() != "https" {
            return Err(LlmError::InvalidResponse(format!(
                "base_url scheme '{}' is not allowed (only https in SaaS mode)",
                parsed.scheme()
            )));
        }
        let Some(host) = parsed.host_str() else {
            return Err(LlmError::InvalidResponse("base_url missing host".into()));
        };
        if is_private_host(host) {
            return Err(LlmError::InvalidResponse(format!(
                "base_url host '{host}' points to a private/loopback range"
            )));
        }
    }

    Ok(parsed)
}

fn is_private_host(host: &str) -> bool {
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if bare == "localhost" || bare.ends_with(".localhost") || bare.ends_with(".internal") {
        return true;
    }
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => is_private_ipv4(v4),
        Ok(IpAddr::V6(v6)) => is_private_ipv6(v6),
        Err(_) => false,
    }
}

const fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 0
        || o[0] == 127
        || o[0] == 10
        || (o[0] == 172 && o[1] >= 16 && o[1] <= 31)
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 169 && o[1] == 254)
}

fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_ipv4(v4);
    }
    let seg = ip.segments();
    (seg[0] & 0xfe00) == 0xfc00 || (seg[0] & 0xffc0) == 0xfe80
}

pub struct OpenAiCompatibleProvider {
    config: OpenAiConfig,
    base: reqwest::Url,
    client: reqwest::Client,
}

#[derive(Serialize)]
struct ChatCompletionsRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'a str,
    content: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireOutgoingToolCall<'a>>,
}

#[derive(Serialize)]
struct WireOutgoingToolCall<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireOutgoingFunction<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extra_content: Option<&'a serde_json::Value>,
}

#[derive(Serialize)]
struct WireOutgoingFunction<'a> {
    name: &'a str,
    arguments: String,
}

#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunction<'a>,
}

#[derive(Serialize)]
struct WireFunction<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a serde_json::Value,
}

#[derive(Deserialize)]
struct ChatCompletionsResponse {
    choices: Vec<Choice>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
}

#[derive(Deserialize)]
struct WireToolCall {
    id: String,
    function: WireToolCallFunction,
    #[serde(default)]
    extra_content: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct WireToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct PromptTokensDetails {
    cached_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct CompletionTokensDetails {
    reasoning_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
}

impl OpenAiCompatibleProvider {
    pub fn new(config: OpenAiConfig) -> Result<Self, LlmError> {
        let base = validate_base_url(&config.base_url, config.allow_private_urls)?;
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs.max(1)))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = config
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(LlmError::Http)?);
        }
        let client = builder.build().map_err(LlmError::Http)?;
        Ok(Self {
            config,
            base,
            client,
        })
    }

    fn endpoint(&self) -> Result<reqwest::Url, LlmError> {
        self.base
            .join("chat/completions")
            .map_err(|e| LlmError::InvalidResponse(format!("bad endpoint url: {e}")))
    }

    async fn send_with_retry(
        &self,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, LlmError> {
        const MAX_RETRIES: u32 = 3;
        let mut attempt = 0u32;
        loop {
            let resp = self
                .client
                .post(self.endpoint()?)
                .bearer_auth(self.config.api_key.expose_secret())
                .json(body)
                .send()
                .await?;

            let status = resp.status();
            if status == reqwest::StatusCode::PAYMENT_REQUIRED {
                let text = resp.text().await.unwrap_or_default();
                return Err(LlmError::BillingExhausted(format!("{status}: {text}")));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let text = resp.text().await.unwrap_or_default();
                if is_billing_or_quota_error(status, &text) {
                    return Err(LlmError::BillingExhausted(format!("{status}: {text}")));
                }
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(LlmError::InvalidResponse(format!(
                        "provider returned {status} after {attempt} attempts: {text}"
                    )));
                }
                tokio::time::sleep(Duration::from_millis(250 * 2u64.pow(attempt - 1))).await;
                continue;
            }
            if status.is_server_error() {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    let text = resp.text().await.unwrap_or_default();
                    return Err(LlmError::InvalidResponse(format!(
                        "provider returned {status} after {attempt} attempts: {text}"
                    )));
                }
                tokio::time::sleep(Duration::from_millis(250 * 2u64.pow(attempt - 1))).await;
                continue;
            }

            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                if is_billing_or_quota_error(status, &text) {
                    return Err(LlmError::BillingExhausted(format!("{status}: {text}")));
                }
                return Err(LlmError::InvalidResponse(format!(
                    "provider returned {status}: {text}"
                )));
            }

            return resp.json().await.map_err(|e| {
                LlmError::InvalidResponse(format!("malformed JSON in response: {e}"))
            });
        }
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatibleProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }

    async fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let messages: Vec<WireMessage<'_>> = request
            .messages
            .iter()
            .map(|m| WireMessage {
                role: &m.role,
                content: &m.content,
                tool_call_id: m.tool_call_id.as_deref(),
                tool_calls: m
                    .tool_calls
                    .iter()
                    .map(|tc| WireOutgoingToolCall {
                        id: &tc.id,
                        kind: "function",
                        function: WireOutgoingFunction {
                            name: &tc.name,
                            arguments: tc.arguments.to_string(),
                        },
                        extra_content: tc.extra_content.as_ref(),
                    })
                    .collect(),
            })
            .collect();

        let tools: Vec<WireTool<'_>> = request
            .tools
            .iter()
            .map(|t| WireTool {
                kind: "function",
                function: WireFunction {
                    name: &t.name,
                    description: &t.description,
                    parameters: &t.parameters,
                },
            })
            .collect();

        let body = serde_json::to_value(ChatCompletionsRequest {
            model: &request.model,
            messages,
            tools,
            max_tokens: Some(request.max_tokens),
            reasoning_effort: request
                .reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        })
        .map_err(|e| LlmError::InvalidResponse(format!("failed to encode request: {e}")))?;

        let json = self.send_with_retry(&body).await?;
        parse_chat_completion(&json)
    }
}

fn is_billing_or_quota_error(status: reqwest::StatusCode, body: &str) -> bool {
    if status == reqwest::StatusCode::PAYMENT_REQUIRED {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    let has_billing_hint = lower.contains("insufficient_quota")
        || lower.contains("exceeded your current quota")
        || lower.contains("resource_exhausted")
        || lower.contains("insufficient balance")
        || lower.contains("credit balance")
        || lower.contains("billing")
        || lower.contains("payment");
    (status == reqwest::StatusCode::TOO_MANY_REQUESTS || status == reqwest::StatusCode::FORBIDDEN)
        && has_billing_hint
}

fn parse_chat_completion(json: &serde_json::Value) -> Result<CompletionResponse, LlmError> {
    let parsed: ChatCompletionsResponse = serde_json::from_value(json.clone())
        .map_err(|e| LlmError::InvalidResponse(format!("bad completions payload: {e}")))?;

    let choice = parsed
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| LlmError::InvalidResponse("response has no choices".into()))?;

    let tool_calls = choice
        .message
        .tool_calls
        .into_iter()
        .map(|tc| {
            let arguments: serde_json::Value = serde_json::from_str(&tc.function.arguments)
                .unwrap_or(serde_json::Value::String(tc.function.arguments));
            ToolCall {
                id: tc.id,
                name: tc.function.name,
                arguments,
                extra_content: tc.extra_content,
            }
        })
        .collect();

    let usage = parsed.usage;
    Ok(CompletionResponse {
        text: choice.message.content,
        tool_calls,
        input_tokens: usage.as_ref().and_then(|u| u.prompt_tokens).unwrap_or(0),
        output_tokens: usage
            .as_ref()
            .and_then(|u| u.completion_tokens)
            .unwrap_or(0),
        cached_tokens: usage
            .as_ref()
            .and_then(|u| u.prompt_tokens_details.as_ref())
            .and_then(|d| d.cached_tokens)
            .unwrap_or(0),
        reasoning_tokens: usage
            .as_ref()
            .and_then(|u| u.completion_tokens_details.as_ref())
            .and_then(|d| d.reasoning_tokens)
            .unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_http_and_private_ranges_in_saas_mode() {
        for url in [
            "http://api.example.com/v1",
            "https://127.0.0.1:8080/v1",
            "https://10.0.0.5/v1",
            "https://172.16.0.1/v1",
            "https://192.168.1.1/v1",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]:8080/v1",
            "https://[::ffff:127.0.0.1]/v1",
            "https://[fc00::1]/v1",
            "https://[fe80::1]/v1",
            "https://localhost/v1",
        ] {
            assert!(
                validate_base_url(url, false).is_err(),
                "{url} should be blocked"
            );
        }
    }

    #[test]
    fn allows_public_https_and_joins_endpoint_correctly() {
        let base = validate_base_url("https://openrouter.ai/api/v1", false).unwrap();
        assert_eq!(
            base.join("chat/completions").unwrap().as_str(),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert!(validate_base_url("http://localhost:11434/v1", true).is_ok());
    }

    #[test]
    fn parses_response_with_tool_calls() {
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_abc123",
                        "type": "function",
                        "function": {
                            "name": "propose_stakes",
                            "arguments": "{\"dc\": 15, \"formula\": \"1d20+5\"}"
                        },
                        "extra_content": {
                            "google": { "thought_signature": "sig_test_123" }
                        }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 35 }
        });

        let resp = parse_chat_completion(&json).unwrap();
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "propose_stakes");
        assert_eq!(resp.tool_calls[0].arguments["dc"], 15);
        assert_eq!(
            resp.tool_calls[0]
                .extra_content
                .as_ref()
                .and_then(|v| v["google"]["thought_signature"].as_str()),
            Some("sig_test_123")
        );
        assert_eq!(resp.input_tokens, 120);
        assert_eq!(resp.output_tokens, 35);
    }

    #[test]
    fn detects_billing_and_quota_errors() {
        assert!(is_billing_or_quota_error(
            reqwest::StatusCode::PAYMENT_REQUIRED,
            ""
        ));
        assert!(is_billing_or_quota_error(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"You exceeded your current quota"}}"#
        ));
        assert!(is_billing_or_quota_error(
            reqwest::StatusCode::FORBIDDEN,
            "Billing account disabled"
        ));
        assert!(!is_billing_or_quota_error(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            "Rate limit per minute exceeded, retry in 5s"
        ));
        assert!(!is_billing_or_quota_error(
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            "billing service unavailable"
        ));
    }
}
