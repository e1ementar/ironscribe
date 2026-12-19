use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::provider::{
    CompletionRequest, CompletionResponse, LlmError, LlmProvider, ProviderKind, ToolCall,
    ToolChoice,
};

const MAX_ERROR_BODY_BYTES: usize = 2048;
const MAX_SUCCESS_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct OpenAiConfig {
    pub base_url: String,
    pub api_key: SecretString,
    pub allow_private_urls: bool,
    pub timeout_secs: u64,
    pub proxy_url: Option<String>,
}

impl fmt::Debug for OpenAiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("allow_private_urls", &self.allow_private_urls)
            .field("timeout_secs", &self.timeout_secs)
            .field("proxy_url", &self.proxy_url.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// DNS resolver that rejects any private/loopback/metadata IP at connect time,
/// preventing DNS rebinding TOCTOU between preflight check and TCP connect.
struct FilteringDnsResolver;

impl Resolve for FilteringDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::AddrNotAvailable,
                    format!("DNS returned no addresses for {host}"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            for addr in &addrs {
                if is_private_ip(addr.ip()) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("blocked private/loopback IP {} for host {host}", addr.ip()),
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Validate a base URL against SSRF in hosted mode.
pub fn validate_base_url(url: &str, allow_private: bool) -> Result<reqwest::Url, LlmError> {
    let raw_parsed = reqwest::Url::parse(url)
        .map_err(|e| LlmError::InvalidResponse(format!("invalid base_url: {e}")))?;
    if raw_parsed.query().is_some() || raw_parsed.fragment().is_some() {
        return Err(LlmError::InvalidResponse(
            "base_url must not contain query parameters or fragments".into(),
        ));
    }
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
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if bare == "localhost"
        || bare.ends_with(".localhost")
        || bare.ends_with(".internal")
        || std::path::Path::new(&bare)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("local"))
    {
        return true;
    }
    match bare.parse::<IpAddr>() {
        Ok(ip) => is_private_ip(ip),
        Err(_) => false,
    }
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_ipv4(v4),
        IpAddr::V6(v6) => is_private_ipv6(v6),
    }
}

const fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 0
        || o[0] == 127
        || o[0] == 10
        || (o[0] == 100 && o[1] >= 64 && o[1] <= 127)
        || (o[0] == 172 && o[1] >= 16 && o[1] <= 31)
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 169 && o[1] == 254)
        || o[0] >= 224
}

fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_ipv4(v4);
    }
    let seg = ip.segments();
    // Deprecated IPv4-compatible (::/96): low 32 bits are IPv4.
    if seg[0..6] == [0, 0, 0, 0, 0, 0] {
        let v4 = Ipv4Addr::from(((u32::from(seg[6])) << 16) | u32::from(seg[7]));
        return is_private_ipv4(v4);
    }
    // NAT64 well-known prefix (64:ff9b::/96) and local-use (64:ff9b:1::/48): low 32 bits embed IPv4.
    if seg[0] == 0x0064 && seg[1] == 0xff9b && (seg[2] == 0 || seg[2] == 1) {
        let v4 = Ipv4Addr::from(((u32::from(seg[6])) << 16) | u32::from(seg[7]));
        return is_private_ipv4(v4);
    }
    // 6to4 (2002::/16): segments 1..=2 embed IPv4.
    if seg[0] == 0x2002 {
        let v4 = Ipv4Addr::from(((u32::from(seg[1])) << 16) | u32::from(seg[2]));
        return is_private_ipv4(v4);
    }
    // Teredo (2001::/32), ULA (fc00::/7), link-local (fe80::/10), site-local (fec0::/10).
    (seg[0] == 0x2001 && seg[1] == 0x0000)
        || (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] & 0xffc0) == 0xfec0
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
    tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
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
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ResponseMessage {
    #[serde(default)]
    content: Option<serde_json::Value>,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
}

#[derive(Deserialize)]
struct WireToolCall {
    #[serde(default)]
    id: Option<String>,
    function: WireToolCallFunction,
    #[serde(default)]
    extra_content: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct WireToolCallFunction {
    name: String,
    #[serde(default)]
    arguments: serde_json::Value,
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
    cached_tokens: Option<u32>,
    #[serde(default)]
    cache_read_input_tokens: Option<u32>,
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
        if !config.allow_private_urls {
            builder = builder.dns_resolver(Arc::new(FilteringDnsResolver));
        }
        if let Some(proxy) = config
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut p = reqwest::Proxy::all(proxy)
                .map_err(|_| LlmError::InvalidResponse("invalid proxy_url configuration".into()))?;
            if config.allow_private_urls {
                p = p.no_proxy(reqwest::NoProxy::from_env());
            }
            builder = builder.proxy(p);
        } else {
            // Explicitly disable ambient environment proxies unless `proxy_url` was configured.
            builder = builder.no_proxy();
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
        const MAX_TIMEOUT_RETRIES: u32 = 1;
        let mut attempt = 0u32;
        let mut timeout_retries = 0u32;
        loop {
            let resp = match self
                .client
                .post(self.endpoint()?)
                .bearer_auth(self.config.api_key.expose_secret())
                .json(body)
                .send()
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    if err.is_timeout() {
                        timeout_retries += 1;
                        if timeout_retries > MAX_TIMEOUT_RETRIES {
                            return Err(LlmError::Http(err));
                        }
                        tokio::time::sleep(backoff_with_jitter(timeout_retries, None)).await;
                        continue;
                    }
                    let retryable = err.is_connect();
                    attempt += 1;
                    if !retryable || attempt > MAX_RETRIES {
                        return Err(LlmError::Http(err));
                    }
                    tokio::time::sleep(backoff_with_jitter(attempt, None)).await;
                    continue;
                }
            };

            let status = resp.status();
            let retry_after = parse_retry_after_header(resp.headers());
            if status == reqwest::StatusCode::PAYMENT_REQUIRED {
                let raw_text = read_error_body(resp).await;
                let text = truncate_error_body(&raw_text);
                return Err(LlmError::BillingExhausted(format!("{status}: {text}")));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let raw_text = read_error_body(resp).await;
                let text = truncate_error_body(&raw_text);
                if is_billing_or_quota_error(status, &raw_text) {
                    return Err(LlmError::BillingExhausted(format!("{status}: {text}")));
                }
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(LlmError::InvalidResponse(format!(
                        "provider returned {status} after {attempt} attempts: {text}"
                    )));
                }
                let hint = retry_after.or_else(|| parse_retry_delay_from_body(&raw_text));
                tokio::time::sleep(backoff_with_jitter(attempt, hint)).await;
                continue;
            }
            if status.is_server_error() {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    let raw_text = read_error_body(resp).await;
                    let text = truncate_error_body(&raw_text);
                    return Err(LlmError::InvalidResponse(format!(
                        "provider returned {status} after {attempt} attempts: {text}"
                    )));
                }
                tokio::time::sleep(backoff_with_jitter(attempt, retry_after)).await;
                continue;
            }

            if !status.is_success() {
                let raw_text = read_error_body(resp).await;
                let text = truncate_error_body(&raw_text);
                if is_billing_or_quota_error(status, &raw_text) {
                    return Err(LlmError::BillingExhausted(format!("{status}: {text}")));
                }
                return Err(LlmError::InvalidResponse(format!(
                    "provider returned {status}: {text}"
                )));
            }

            let bytes = read_capped_bytes(resp, MAX_SUCCESS_BODY_BYTES).await?;
            return serde_json::from_slice(&bytes).map_err(|e| {
                LlmError::InvalidResponse(format!("malformed JSON in response: {e}"))
            });
        }
    }
}

async fn read_capped_bytes(mut resp: reqwest::Response, limit: usize) -> Result<Vec<u8>, LlmError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(LlmError::Http)? {
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(LlmError::InvalidResponse(format!(
                "response body exceeded {limit} bytes limit"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn read_error_body(mut resp: reqwest::Response) -> String {
    let cap = MAX_ERROR_BODY_BYTES * 4;
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remain = cap.saturating_sub(buf.len());
        if remain == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..chunk.len().min(remain)]);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn truncate_error_body(raw: &str) -> String {
    if raw.len() <= MAX_ERROR_BODY_BYTES {
        return raw.to_owned();
    }
    let mut end = MAX_ERROR_BODY_BYTES;
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... [truncated {} bytes]", &raw[..end], raw.len() - end)
}

fn parse_retry_after_header(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let val = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    let secs: f64 = val.parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(secs.min(30.0)))
}

fn parse_retry_delay_from_body(body: &str) -> Option<Duration> {
    // Matches Gemini JSON `"retryDelay": "12s"` or `"retryDelay": "4.5s"`.
    let key = "\"retryDelay\"";
    let start = body.find(key)? + key.len();
    let rest = body[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    let val = rest[..end].trim().trim_end_matches('s');
    let secs: f64 = val.parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(secs.min(30.0)))
}

fn backoff_with_jitter(attempt: u32, hint: Option<Duration>) -> Duration {
    let jitter_ms = rand::RngExt::random_range(&mut rand::rng(), 0_u64..250_u64);
    if let Some(d) = hint {
        return d.saturating_add(Duration::from_millis(jitter_ms));
    }
    let base_ms = 500_u64
        .saturating_mul(1_u64 << attempt.saturating_sub(1).min(5))
        .min(15_000);
    Duration::from_millis(base_ms + jitter_ms)
}

fn uses_max_completion_tokens(model: &str) -> bool {
    let bare = model.trim().rsplit('/').next().unwrap_or(model.trim());
    let m = bare.to_ascii_lowercase();
    m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4") || m.starts_with("gpt-5")
}

fn encode_tool_choice(choice: Option<&ToolChoice>, has_tools: bool) -> Option<serde_json::Value> {
    if !has_tools {
        return None;
    }
    match choice? {
        ToolChoice::Auto => Some(serde_json::Value::String("auto".to_owned())),
        ToolChoice::Required => Some(serde_json::Value::String("required".to_owned())),
        ToolChoice::Function(name) => Some(serde_json::json!({
            "type": "function",
            "function": { "name": name }
        })),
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

        let tool_choice = encode_tool_choice(request.tool_choice.as_ref(), !tools.is_empty());
        let (max_tokens, max_completion_tokens) = if uses_max_completion_tokens(&request.model) {
            (None, Some(request.max_tokens))
        } else {
            (Some(request.max_tokens), None)
        };

        let body = serde_json::to_value(ChatCompletionsRequest {
            model: &request.model,
            messages,
            tools,
            tool_choice,
            max_tokens,
            max_completion_tokens,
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
    if status == reqwest::StatusCode::FORBIDDEN {
        return lower.contains("billing")
            || lower.contains("payment")
            || lower.contains("credit")
            || lower.contains("account disabled")
            || lower.contains("insufficient_quota");
    }
    if status != reqwest::StatusCode::TOO_MANY_REQUESTS {
        return false;
    }
    // Check hard billing and daily-quota markers BEFORE transient retryDelay/RPM markers,
    // because Google Gemini attaches `RetryInfo.retryDelay` / "Please retry in Ns" to
    // both `PerDay` and `PerMinute` 429s.
    let is_hard_billing_or_daily = lower.contains("insufficient_quota")
        || lower.contains("insufficient balance")
        || lower.contains("credit balance")
        || lower.contains("billing account")
        || lower.contains("billing disabled")
        || lower.contains("payment required")
        || lower.contains("perday")
        || lower.contains("per_day")
        || lower.contains("requestsperday")
        || lower.contains("daily limit");
    if is_hard_billing_or_daily {
        return true;
    }
    // Transient per-minute RPM/TPM rate limits must be retried rather than flagged as exhausted billing.
    let is_transient_rate_limit = lower.contains("per minute")
        || lower.contains("perminute")
        || lower.contains("per_minute")
        || lower.contains("requestsperminute")
        || lower.contains("tokensperminute")
        || lower.contains("rate limit")
        || lower.contains("retrydelay")
        || lower.contains("retry in ");
    if is_transient_rate_limit {
        return false;
    }
    lower.contains("exceeded your current quota")
}

fn strip_nul_value(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::String(s) => {
            if s.contains('\0') {
                *s = s.replace('\0', "");
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                strip_nul_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                strip_nul_value(v);
            }
        }
        _ => {}
    }
}

fn extract_message_text(content: Option<serde_json::Value>) -> Option<String> {
    match content? {
        serde_json::Value::String(s) => Some(s.replace('\0', "")),
        serde_json::Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(s) = part.as_str() {
                    out.push_str(&s.replace('\0', ""));
                } else if let Some(s) = part.get("text").and_then(serde_json::Value::as_str) {
                    out.push_str(&s.replace('\0', ""));
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
fn parse_chat_completion(json: &serde_json::Value) -> Result<CompletionResponse, LlmError> {
    let parsed: ChatCompletionsResponse = serde_json::from_value(json.clone())
        .map_err(|e| LlmError::InvalidResponse(format!("bad completions payload: {e}")))?;

    let choice = parsed
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| LlmError::InvalidResponse("response has no choices".into()))?;

    let finish_reason = choice.finish_reason;
    let is_truncated = finish_reason
        .as_deref()
        .is_some_and(|r| r.eq_ignore_ascii_case("length") || r.eq_ignore_ascii_case("max_tokens"));

    let mut seen_ids = std::collections::HashSet::new();
    let mut tool_calls = Vec::with_capacity(choice.message.tool_calls.len());
    for (idx, tc) in choice.message.tool_calls.into_iter().enumerate() {
        let mut arguments: serde_json::Value = match tc.function.arguments {
            serde_json::Value::Null => {
                if is_truncated {
                    return Err(LlmError::Truncated(format!(
                        "truncated empty arguments for tool '{}'",
                        tc.function.name
                    )));
                }
                serde_json::Value::Object(serde_json::Map::new())
            }
            serde_json::Value::Object(map) => serde_json::Value::Object(map),
            serde_json::Value::String(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    if is_truncated {
                        return Err(LlmError::Truncated(format!(
                            "truncated empty arguments for tool '{}'",
                            tc.function.name
                        )));
                    }
                    serde_json::Value::Object(serde_json::Map::new())
                } else {
                    let parsed_args: serde_json::Value =
                        serde_json::from_str(trimmed).map_err(|e| {
                            let msg = format!(
                                "malformed JSON arguments for tool '{}': {e}",
                                tc.function.name
                            );
                            if is_truncated {
                                LlmError::Truncated(msg)
                            } else {
                                LlmError::InvalidResponse(msg)
                            }
                        })?;
                    if !parsed_args.is_object() {
                        return Err(LlmError::InvalidResponse(format!(
                            "non-object JSON arguments for tool '{}'",
                            tc.function.name
                        )));
                    }
                    parsed_args
                }
            }
            _ => {
                return Err(LlmError::InvalidResponse(format!(
                    "unsupported argument type for tool '{}'",
                    tc.function.name
                )));
            }
        };
        strip_nul_value(&mut arguments);
        let base_id = tc
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("call_{idx}"), ToOwned::to_owned);
        let id = if seen_ids.insert(base_id.clone()) {
            base_id
        } else {
            let dedup = format!("{base_id}_{idx}");
            seen_ids.insert(dedup.clone());
            dedup
        };
        tool_calls.push(ToolCall {
            id,
            name: tc.function.name,
            arguments,
            extra_content: tc.extra_content,
        });
    }

    let content_text = extract_message_text(choice.message.content);
    if is_truncated
        && tool_calls.is_empty()
        && content_text.as_deref().is_none_or(|t| t.trim().is_empty())
    {
        return Err(LlmError::Truncated(
            "completion hit max_tokens with empty content and no tool calls".into(),
        ));
    }

    let usage = parsed.usage;
    let cached_tokens = usage
        .as_ref()
        .and_then(|u| {
            u.prompt_tokens_details
                .as_ref()
                .and_then(|d| d.cached_tokens)
                .or(u.cache_read_input_tokens)
                .or(u.cached_tokens)
        })
        .unwrap_or(0);
    Ok(CompletionResponse {
        text: content_text,
        tool_calls,
        finish_reason,
        input_tokens: usage.as_ref().and_then(|u| u.prompt_tokens).unwrap_or(0),
        output_tokens: usage
            .as_ref()
            .and_then(|u| u.completion_tokens)
            .unwrap_or(0),
        cached_tokens,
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
        // Gemini RPM/TPM 429 RESOURCE_EXHAUSTED must NOT be misclassified as BillingExhausted!
        assert!(!is_billing_or_quota_error(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded for metric GenerateContentRequestsPerMinute","details":[{"retryDelay":"12s"}]}}"#
        ));
        // Gemini PerDay 429 WITH retryDelay MUST be classified as BillingExhausted (not transient!).
        assert!(is_billing_or_quota_error(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"You exceeded your current quota. Please retry in 15s.","details":[{"violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]},{"retryDelay":"15s"}]}}"#
        ));
        assert!(!is_billing_or_quota_error(
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            "billing service unavailable"
        ));
        assert_eq!(
            parse_retry_delay_from_body(r#"{"retryDelay": "7.5s"}"#),
            Some(Duration::from_secs_f64(7.5))
        );
    }

    #[test]
    fn rejects_truncated_or_malformed_tool_call_json_and_blocks_cgnat_ssrf() {
        assert!(validate_base_url("https://localhost./v1", false).is_err());
        assert!(validate_base_url("https://100.64.0.1/v1", false).is_err());
        // NAT64 & 6to4 embedded private IPv4 and query/fragment URLs must be rejected.
        assert!(validate_base_url("https://[64:ff9b::10.0.0.1]/v1", false).is_err());
        assert!(validate_base_url("https://[2002:7f00:0001::1]/v1", false).is_err());
        assert!(validate_base_url("https://api.example.com/v1?foo=bar", false).is_err());
        assert!(uses_max_completion_tokens("openai/o3-mini"));
        assert!(uses_max_completion_tokens("openai/gpt-5"));

        let truncated = serde_json::json!({
            "choices": [{
                "finish_reason": "length",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "propose_stakes",
                            "arguments": "{\"dc\": 15, \"failure_cost\": \"unclosed"
                        }
                    }]
                }
            }]
        });
        assert!(matches!(
            parse_chat_completion(&truncated),
            Err(LlmError::Truncated(_))
        ));

        let truncated_empty = serde_json::json!({
            "choices": [{
                "finish_reason": "MAX_TOKENS",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_2",
                        "type": "function",
                        "function": {
                            "name": "propose_stakes",
                            "arguments": ""
                        }
                    }]
                }
            }]
        });
        assert!(matches!(
            parse_chat_completion(&truncated_empty),
            Err(LlmError::Truncated(_))
        ));
    }
}
