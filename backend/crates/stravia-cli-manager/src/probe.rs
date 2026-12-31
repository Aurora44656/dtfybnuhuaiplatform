//! Custom UA 渠道模型能力探测器。
//!
//! 直接复用与 `stravia-vendor-custom-ua` 一致的 UA 预设、伴随请求头与协议映射，
//! 对指定中转渠道及模型发起轻量实测，验证：
//! - `basic`: 基础文本连通与协议解析
//! - `web_search`: 联网搜索穿透（区分“真实触发搜索工具/引用”与“静默忽略工具”）
//! - `vision`: 图片识别（发送 8x8 纯红 PNG Base64 校验多模态输入透传）
//! - `tool_calling`: 结构化工具调用（Function Calling / Tool Use）

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stravia_core::Gateway;

/// 8x8 纯红（#FF0000）合法 PNG 图片 Base64（100 字节），用于图片识别能力实测。
const RED_PNG_8X8_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEklEQVR4nGP4z8CAFWEXHbQSACj/P8Fu7N9hAAAAAElFTkSuQmCC";

const PROBE_TIMEOUT_SECS: u64 = 25;

// 与 stravia-vendor-custom-ua/src/lib.rs 同步的官方预设 UA 与伴随请求头
const CLAUDE_CODE_SDK_VERSION: &str = "0.128.0";
const CLAUDE_CODE_UA: &str = "claude-cli/2.1.346 (external, cli)";
const CODEX_ORIGINATOR: &str = "codex-tui";
const CODEX_CLIENT_VERSION: &str = "0.177.3";
const CODEX_UA: &str =
    "codex-tui/0.177.3 (Linux Unknown; x86_64) unknown (codex-tui; 0.177.3)";
const OPENCODE_UA: &str = "opencode/latest/2.4.2/cli";
const ANTIGRAVITY_UA: &str = "antigravity/cli/1.6.1 (aidev_client; os_type=linux; arch=amd64; cl=1048171266; auth_method=consumer; datacollection_opt_in=false; host_path=unknown/unknown)";
const KIRO_UA: &str = "aws-sdk-js/1.0.0 lang/js m/N KiroCLI/3.13.0 KAS/0.66.179 os/linux md/appVersion-3.13.0 app/AmazonQ-For-CLI acp-client/kiro-cli";
const KIRO_X_AMZ_UA: &str = "aws-sdk-js/1.0.0 KiroCLI/3.13.0 KAS/0.66.179 os/linux md/appVersion-3.13.0 app/AmazonQ-For-CLI acp-client/kiro-cli";
const COMMAND_CODE_VERSION: &str = "1.82.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Basic,
    WebSearch,
    Vision,
    ToolCalling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Supported,
    Degraded,
    Unsupported,
    Error,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustomUaProbeRequest {
    /// 编辑已有供应商时传入，用于在表单 API Key 留空时安全读取已保存密钥。
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// `"openai-chat"` | `"openai-responses"` | `"anthropic-messages"`
    #[serde(default)]
    pub protocol_mode: Option<String>,
    #[serde(default)]
    pub user_agent_preset: Option<String>,
    #[serde(default)]
    pub custom_user_agent: Option<String>,
    #[serde(default)]
    pub extra_headers: Option<String>,
    /// `"disabled"` | `"openai-responses"` | `"deepseek-responses"` | `"anthropic-messages"`
    #[serde(default)]
    pub web_search_mode: Option<String>,
    /// `"system"` | `"none"` | `"proxy:<id>"`
    #[serde(default)]
    pub proxy_mode: Option<String>,
    pub model: String,
    #[serde(default)]
    pub tests: Vec<ProbeKind>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeItemResult {
    pub kind: ProbeKind,
    pub status: ProbeStatus,
    pub http_status: Option<u16>,
    pub latency_ms: u64,
    pub endpoint: String,
    pub summary: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomUaProbeResponse {
    pub model: String,
    pub protocol_mode: String,
    pub resolved_user_agent: String,
    pub results: Vec<ProbeItemResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WireProtocol {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
}

impl WireProtocol {
    fn from_mode(mode: &str) -> Self {
        match mode.trim() {
            "openai-responses" | "deepseek-responses" => Self::OpenAiResponses,
            "anthropic-messages" => Self::AnthropicMessages,
            m if m.contains("responses") => Self::OpenAiResponses,
            m if m.contains("anthropic") => Self::AnthropicMessages,
            _ => Self::OpenAiChat,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai-chat",
            Self::OpenAiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
        }
    }
}

struct PresetIdentity {
    user_agent: &'static str,
    companion_headers: &'static [(&'static str, &'static str)],
}

fn preset_identity(preset: &str) -> Option<PresetIdentity> {
    match preset {
        "claude-code" => Some(PresetIdentity {
            user_agent: CLAUDE_CODE_UA,
            companion_headers: &[
                ("x-app", "cli"),
                ("x-stainless-package-version", CLAUDE_CODE_SDK_VERSION),
            ],
        }),
        "codex" => Some(PresetIdentity {
            user_agent: CODEX_UA,
            companion_headers: &[
                ("originator", CODEX_ORIGINATOR),
                ("version", CODEX_CLIENT_VERSION),
            ],
        }),
        "opencode" => Some(PresetIdentity {
            user_agent: OPENCODE_UA,
            companion_headers: &[("x-opencode-client", "cli")],
        }),
        "antigravity" => Some(PresetIdentity {
            user_agent: ANTIGRAVITY_UA,
            companion_headers: &[],
        }),
        "kiro" => Some(PresetIdentity {
            user_agent: KIRO_UA,
            companion_headers: &[("x-amz-user-agent", KIRO_X_AMZ_UA)],
        }),
        "command-code" => Some(PresetIdentity {
            user_agent: "cli",
            companion_headers: &[("x-command-code-version", COMMAND_CODE_VERSION)],
        }),
        "deepseek-harness" => Some(PresetIdentity {
            user_agent: "deepseek-harness/1.0.0",
            companion_headers: &[],
        }),
        "pi" => Some(PresetIdentity {
            user_agent: "pi-coding-agent/1.0.0",
            companion_headers: &[],
        }),
        _ => None,
    }
}

fn parse_extra_headers(raw: &str) -> BTreeMap<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return BTreeMap::new();
    }
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        return map
            .into_iter()
            .filter_map(|(k, v)| {
                let s = match v {
                    Value::String(s) => s,
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return None,
                };
                let k = k.trim().to_owned();
                let s = s.trim().to_owned();
                if k.is_empty() || s.is_empty() {
                    None
                } else {
                    Some((k, s))
                }
            })
            .collect();
    }
    let mut out = BTreeMap::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() {
                out.insert(k.to_owned(), v.to_owned());
            }
        }
    }
    out
}

fn build_headers(
    protocol: WireProtocol,
    api_key: &str,
    preset_name: &str,
    custom_ua: Option<&str>,
    extra_headers_raw: Option<&str>,
) -> (HeaderMap, String) {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));

    let trimmed_key = api_key.trim();
    match protocol {
        WireProtocol::AnthropicMessages => {
            if !trimmed_key.is_empty()
                && let Ok(v) = HeaderValue::from_str(trimmed_key)
            {
                headers.insert(HeaderName::from_static("x-api-key"), v);
            }
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            );
        }
        WireProtocol::OpenAiChat | WireProtocol::OpenAiResponses => {
            if !trimmed_key.is_empty()
                && let Ok(v) = HeaderValue::from_str(&format!("Bearer {trimmed_key}"))
            {
                headers.insert(reqwest::header::AUTHORIZATION, v);
            }
        }
    }

    let mut resolved_ua = String::new();
    if let Some(identity) = preset_identity(preset_name) {
        resolved_ua = identity.user_agent.to_owned();
        if let Ok(v) = HeaderValue::from_str(identity.user_agent) {
            headers.insert(USER_AGENT, v);
        }
        for (k, v) in identity.companion_headers {
            if let (Ok(hn), Ok(hv)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v))
            {
                headers.insert(hn, hv);
            }
        }
    }

    if let Some(ua) = custom_ua.map(str::trim).filter(|s| !s.is_empty()) {
        resolved_ua = ua.to_owned();
        if let Ok(v) = HeaderValue::from_str(ua) {
            headers.insert(USER_AGENT, v);
        }
    }

    if let Some(extra) = extra_headers_raw {
        for (k, v) in parse_extra_headers(extra) {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                if k.eq_ignore_ascii_case("user-agent") {
                    resolved_ua = v.clone();
                }
                headers.insert(hn, hv);
            }
        }
    }

    (headers, resolved_ua)
}

fn is_version_segment(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest[digits..].bytes().all(|b| b.is_ascii_lowercase())
}

fn ends_with_version_segment(base: &str) -> bool {
    let path_part = match base.find("://") {
        Some(idx) => match base[idx + 3..].find('/') {
            Some(slash) => &base[idx + 3 + slash..],
            None => "",
        },
        None => base,
    };
    path_part
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .is_some_and(is_version_segment)
}

fn endpoint_url(base_url: &str, protocol: WireProtocol) -> String {
    let trimmed = base_url.trim();
    if let Some(exact) = trimmed.strip_suffix('#') {
        let exact = exact.trim();
        if !exact.is_empty() {
            return exact.to_owned();
        }
    }
    let base = trimmed.trim_end_matches('/');
    let has_version = ends_with_version_segment(base);
    match protocol {
        WireProtocol::OpenAiResponses => {
            if base.ends_with("/responses") {
                base.to_owned()
            } else if has_version {
                format!("{base}/responses")
            } else {
                format!("{base}/v1/responses")
            }
        }
        WireProtocol::OpenAiChat => {
            if base.ends_with("/chat/completions") {
                base.to_owned()
            } else if has_version {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            }
        }
        WireProtocol::AnthropicMessages => {
            if base.ends_with("/messages") {
                base.to_owned()
            } else if has_version {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            }
        }
    }
}

/// 从 JSON 或强制 SSE 响应中提取文本、搜索证据与工具调用证据。
struct ParsedResponse {
    text: String,
    saw_web_search: bool,
    saw_tool_call: bool,
}

fn collect_signals_from_value(val: &Value, out: &mut ParsedResponse) {
    // 1. OpenAI Responses 格式
    if out.text.is_empty()
        && let Some(t) = val.get("output_text").and_then(Value::as_str)
    {
        out.text.push_str(t);
    }
    let ev_type_opt = val.get("type").and_then(Value::as_str);
    if ev_type_opt == Some("response.output_text.delta")
        && let Some(delta) = val.get("delta").and_then(Value::as_str)
    {
        out.text.push_str(delta);
    }
    if let Some(ev_type) = ev_type_opt {
        if ev_type.contains("web_search") {
            out.saw_web_search = true;
        }
        if ev_type == "response.output_item.added" || ev_type == "response.output_item.done" {
            if let Some(item_type) = val.pointer("/item/type").and_then(Value::as_str) {
                if item_type.contains("web_search") {
                    out.saw_web_search = true;
                } else if item_type == "function_call" {
                    out.saw_tool_call = true;
                }
            }
        }
        if ev_type == "content_block_start" {
            if let Some(bt) = val.pointer("/content_block/type").and_then(Value::as_str) {
                if bt == "server_tool_use" || bt == "web_search_tool_result" {
                    out.saw_web_search = true;
                } else if bt == "tool_use" {
                    out.saw_tool_call = true;
                }
            }
        }
    }

    // OpenAI Responses `output` 数组（顶层或 `response.output`）
    for output_arr in [val.get("output"), val.pointer("/response/output")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
    {
        for item in output_arr {
            let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
            if itype.contains("web_search") {
                out.saw_web_search = true;
            } else if itype == "function_call" {
                out.saw_tool_call = true;
            }
            if let Some(content) = item.get("content").and_then(Value::as_array) {
                let collect_text = ev_type_opt != Some("response.completed") || out.text.is_empty();
                for part in content {
                    if collect_text
                        && let Some(txt) = part.get("text").and_then(Value::as_str)
                    {
                        out.text.push_str(txt);
                    }
                    if let Some(anns) = part.get("annotations").and_then(Value::as_array)
                        && !anns.is_empty()
                    {
                        out.saw_web_search = true;
                    }
                }
            }
        }
    }

    // 2. OpenAI Chat Completions 格式
    if let Some(choices) = val.get("choices").and_then(Value::as_array) {
        for choice in choices {
            for container in [choice.get("message"), choice.get("delta")]
                .into_iter()
                .flatten()
            {
                if let Some(content) = container.get("content").and_then(Value::as_str) {
                    out.text.push_str(content);
                }
                if let Some(tc) = container.get("tool_calls").and_then(Value::as_array)
                    && !tc.is_empty()
                {
                    out.saw_tool_call = true;
                }
                if let Some(anns) = container.get("annotations").and_then(Value::as_array)
                    && !anns.is_empty()
                {
                    out.saw_web_search = true;
                }
            }
        }
    }

    // 3. Anthropic Messages 格式
    if let Some(content) = val.get("content").and_then(Value::as_array) {
        for block in content {
            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
            if btype == "text" {
                if let Some(txt) = block.get("text").and_then(Value::as_str) {
                    out.text.push_str(txt);
                }
                if let Some(cits) = block.get("citations").and_then(Value::as_array)
                    && !cits.is_empty()
                {
                    out.saw_web_search = true;
                }
            } else if btype == "server_tool_use" || btype == "web_search_tool_result" {
                out.saw_web_search = true;
            } else if btype == "tool_use" {
                out.saw_tool_call = true;
            }
        }
    }
    if let Some(delta_text) = val.pointer("/delta/text").and_then(Value::as_str) {
        out.text.push_str(delta_text);
    }
}

fn parse_upstream_body(raw: &str) -> ParsedResponse {
    let mut out = ParsedResponse {
        text: String::new(),
        saw_web_search: false,
        saw_tool_call: false,
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return out;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        collect_signals_from_value(&val, &mut out);
        return out;
    }
    // 兼容部分中转站即使 stream=false 也强制返回 SSE
    for line in trimmed.lines() {
        let line = line.trim();
        if let Some(payload) = line.strip_prefix("data:") {
            let payload = payload.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(payload) {
                collect_signals_from_value(&val, &mut out);
            }
        }
    }
    out
}

fn truncate_excerpt(s: &str, max_chars: usize) -> String {
    let compact = s.trim();
    let mut chars = compact.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn build_probe_payload(kind: ProbeKind, protocol: WireProtocol, model: &str, search_tool_type: &str) -> Value {
    match (kind, protocol) {
        (ProbeKind::Basic, WireProtocol::OpenAiResponses) => json!({
            "model": model,
            "instructions": "You are a concise assistant.",
            "input": "Reply with exactly: OK",
            "max_output_tokens": 256,
            "stream": false
        }),
        (ProbeKind::Basic, WireProtocol::OpenAiChat) => json!({
            "model": model,
            "messages": [{ "role": "user", "content": "Reply with exactly: OK" }],
            "max_tokens": 256,
            "stream": false
        }),
        (ProbeKind::Basic, WireProtocol::AnthropicMessages) => json!({
            "model": model,
            "max_tokens": 256,
            "messages": [{ "role": "user", "content": "Reply with exactly: OK" }]
        }),

        (ProbeKind::WebSearch, WireProtocol::OpenAiResponses) => {
            let mut payload = json!({
                "model": model,
                "instructions": "You MUST use the web search tool to answer the user's question concisely.",
                "tools": [{ "type": search_tool_type }],
                "tool_choice": "auto",
                "input": "Use web search to find the current latest stable version of Rust programming language and reply in one short sentence.",
                "max_output_tokens": 512,
                "stream": false
            });
            if search_tool_type == "web_search" {
                payload["include"] = json!(["web_search_call.action.sources"]);
            }
            payload
        }
        (ProbeKind::WebSearch, WireProtocol::OpenAiChat) => json!({
            "model": model,
            "web_search_options": {},
            "messages": [{
                "role": "user",
                "content": "Use web search to find the current latest stable version of Rust programming language and reply in one short sentence."
            }],
            "max_tokens": 512,
            "stream": false
        }),
        (ProbeKind::WebSearch, WireProtocol::AnthropicMessages) => json!({
            "model": model,
            "max_tokens": 512,
            "tools": [{
                "type": "web_search_20250305",
                "name": "web_search",
                "max_uses": 1
            }],
            "messages": [{
                "role": "user",
                "content": "Use web search to find the current latest stable version of Rust programming language and reply in one short sentence."
            }]
        }),

        (ProbeKind::Vision, WireProtocol::OpenAiResponses) => json!({
            "model": model,
            "instructions": "You are a concise vision assistant.",
            "input": [{
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "What single solid color is this image? Reply with only the color name (e.g. red, blue, green)." },
                    { "type": "input_image", "image_url": format!("data:image/png;base64,{RED_PNG_8X8_BASE64}") }
                ]
            }],
            "max_output_tokens": 256,
            "stream": false
        }),
        (ProbeKind::Vision, WireProtocol::OpenAiChat) => json!({
            "model": model,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "What single solid color is this image? Reply with only the color name (e.g. red, blue, green)." },
                    { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{RED_PNG_8X8_BASE64}") } }
                ]
            }],
            "max_tokens": 256,
            "stream": false
        }),
        (ProbeKind::Vision, WireProtocol::AnthropicMessages) => json!({
            "model": model,
            "max_tokens": 256,
            "messages": [{
                "role": "user",
                "content": [
                    {
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/png",
                            "data": RED_PNG_8X8_BASE64
                        }
                    },
                    {
                        "type": "text",
                        "text": "What single solid color is this image? Reply with only the color name (e.g. red, blue, green)."
                    }
                ]
            }]
        }),

        (ProbeKind::ToolCalling, WireProtocol::OpenAiResponses) => json!({
            "model": model,
            "instructions": "You are a helpful assistant that calls tools when requested.",
            "tools": [{
                "type": "function",
                "name": "get_weather",
                "description": "Get current weather for a city",
                "parameters": {
                    "type": "object",
                    "properties": { "city": { "type": "string" } },
                    "required": ["city"]
                }
            }],
            "tool_choice": "required",
            "input": "Call get_weather for Tokyo.",
            "max_output_tokens": 256,
            "stream": false
        }),
        (ProbeKind::ToolCalling, WireProtocol::OpenAiChat) => json!({
            "model": model,
            "tools": [{
                "type": "function",
                "function": {
                    "name": "get_weather",
                    "description": "Get current weather for a city",
                    "parameters": {
                        "type": "object",
                        "properties": { "city": { "type": "string" } },
                        "required": ["city"]
                    }
                }
            }],
            "tool_choice": "auto",
            "messages": [{ "role": "user", "content": "Call get_weather for Tokyo." }],
            "max_tokens": 256,
            "stream": false
        }),
        (ProbeKind::ToolCalling, WireProtocol::AnthropicMessages) => json!({
            "model": model,
            "max_tokens": 256,
            "tools": [{
                "name": "get_weather",
                "description": "Get current weather for a city",
                "input_schema": {
                    "type": "object",
                    "properties": { "city": { "type": "string" } },
                    "required": ["city"]
                }
            }],
            "tool_choice": { "type": "any" },
            "messages": [{ "role": "user", "content": "Call get_weather for Tokyo." }]
        }),
    }
}

async fn run_single_probe(
    client: &reqwest::Client,
    kind: ProbeKind,
    protocol: WireProtocol,
    base_url: &str,
    api_key: &str,
    preset_name: &str,
    custom_ua: Option<&str>,
    extra_headers_raw: Option<&str>,
    model: &str,
    search_tool_type: &str,
) -> ProbeItemResult {
    let url = endpoint_url(base_url, protocol);
    let (headers, _) = build_headers(protocol, api_key, preset_name, custom_ua, extra_headers_raw);
    let payload = build_probe_payload(kind, protocol, model, search_tool_type);
    let started = Instant::now();

    let resp = match client
        .post(&url)
        .headers(headers)
        .json(&payload)
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            return ProbeItemResult {
                kind,
                status: ProbeStatus::Error,
                http_status: None,
                latency_ms: started.elapsed().as_millis() as u64,
                endpoint: url,
                summary: format!("请求失败：{err}"),
                detail: None,
            };
        }
    };

    let status_code = resp.status().as_u16();
    let ok = resp.status().is_success();
    let body = resp.text().await.unwrap_or_default();
    let latency_ms = started.elapsed().as_millis() as u64;

    if !ok {
        return ProbeItemResult {
            kind,
            status: ProbeStatus::Unsupported,
            http_status: Some(status_code),
            latency_ms,
            endpoint: url,
            summary: format!("上游拒绝（HTTP {status_code}）"),
            detail: Some(truncate_excerpt(&body, 500)),
        };
    }

    let parsed = parse_upstream_body(&body);
    let text_excerpt = truncate_excerpt(&parsed.text, 200);

    let (status, summary) = match kind {
        ProbeKind::Basic => {
            if !parsed.text.trim().is_empty() {
                (
                    ProbeStatus::Supported,
                    format!("连通正常，返回：{}", truncate_excerpt(&parsed.text, 60)),
                )
            } else {
                (
                    ProbeStatus::Degraded,
                    "HTTP 200 但未解析到文本内容，请检查协议是否匹配".to_owned(),
                )
            }
        }
        ProbeKind::WebSearch => {
            if parsed.saw_web_search {
                (
                    ProbeStatus::Supported,
                    "支持联网搜索穿透（已检测到上游搜索调用/引用）".to_owned(),
                )
            } else if !parsed.text.trim().is_empty() {
                (
                    ProbeStatus::Degraded,
                    "疑似静默忽略搜索工具（仅返回普通文本，未检测到搜索调用或引用）".to_owned(),
                )
            } else {
                (
                    ProbeStatus::Unsupported,
                    "未检测到搜索结果或有效输出".to_owned(),
                )
            }
        }
        ProbeKind::Vision => {
            let lower = parsed.text.to_lowercase();
            if lower.contains("red")
                || lower.contains("红")
                || lower.contains("crimson")
                || lower.contains("scarlet")
            {
                (
                    ProbeStatus::Supported,
                    format!("支持图片识别（正确识别纯红测试图：{}）", truncate_excerpt(&parsed.text, 40)),
                )
            } else if !parsed.text.trim().is_empty() {
                (
                    ProbeStatus::Degraded,
                    format!(
                        "返回 HTTP 200 但未识别出纯红测试图（回复：{}）",
                        truncate_excerpt(&parsed.text, 60)
                    ),
                )
            } else {
                (
                    ProbeStatus::Unsupported,
                    "图片请求未返回有效内容".to_owned(),
                )
            }
        }
        ProbeKind::ToolCalling => {
            if parsed.saw_tool_call {
                (
                    ProbeStatus::Supported,
                    "支持结构化工具调用（已返回 tool_call / tool_use）".to_owned(),
                )
            } else if !parsed.text.trim().is_empty() {
                (
                    ProbeStatus::Degraded,
                    "未返回结构化工具调用，仅返回了普通文本".to_owned(),
                )
            } else {
                (
                    ProbeStatus::Unsupported,
                    "未检测到工具调用或有效输出".to_owned(),
                )
            }
        }
    };

    ProbeItemResult {
        kind,
        status,
        http_status: Some(status_code),
        latency_ms,
        endpoint: url,
        summary,
        detail: Some(if !text_excerpt.is_empty() {
            format!("文本输出：{text_excerpt}\n\n原始片段：{}", truncate_excerpt(&body, 400))
        } else {
            truncate_excerpt(&body, 500)
        }),
    }
}

pub async fn run_custom_ua_probe(
    gateway: &Gateway,
    mut req: CustomUaProbeRequest,
) -> anyhow::Result<CustomUaProbeResponse> {
    let model = req.model.trim().to_owned();
    if model.is_empty() {
        anyhow::bail!("请先填写或选择要探测的模型 ID");
    }

    // 如果处于编辑已有供应商场景且表单未重新输入 Key / Base URL，从 Gateway 安全读取
    if let Some(pid) = req
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Ok(Some(saved)) = gateway.storage.providers().get(pid).await
    {
        if req.base_url.trim().is_empty() {
            req.base_url = saved.base_url.clone();
        }
        if req
            .proxy_mode
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            req.proxy_mode = Some(saved.proxy_mode.clone());
        }
        let form_key_empty = req
            .api_key
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty);
        if form_key_empty {
            // 与 stravia-admin 保持一致：优先读取 adapter_credentials["apiKey"]，旧版 saved.api_key 仅作兜底。
            let mut key = serde_json::from_str::<Value>(&saved.adapter_credentials)
                .ok()
                .and_then(|v| v.get("apiKey").and_then(Value::as_str).map(|s| s.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .unwrap_or_default();
            if key.is_empty() {
                key = saved.api_key.trim().to_owned();
            }
            if !key.is_empty() {
                req.api_key = Some(key);
            }
        }
        // 若表单未传选项，也从 saved.vendor_options 补全
        if let Ok(Value::Object(opts)) = serde_json::from_str::<Value>(&saved.vendor_options) {
            if req.protocol_mode.is_none() {
                req.protocol_mode = opts
                    .get("protocolMode")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if req.user_agent_preset.is_none() {
                req.user_agent_preset = opts
                    .get("userAgentPreset")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if req.custom_user_agent.is_none() {
                req.custom_user_agent = opts
                    .get("customUserAgent")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if req.extra_headers.is_none() {
                req.extra_headers = opts
                    .get("extraHeaders")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if req.web_search_mode.is_none() {
                req.web_search_mode = opts
                    .get("webSearchMode")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }
    }

    let base_url = req.base_url.trim().to_owned();
    if base_url.is_empty() {
        anyhow::bail!("请先填写上游 Base URL");
    }
    let api_key = req.api_key.unwrap_or_default();
    let protocol_mode_str = req
        .protocol_mode
        .as_deref()
        .unwrap_or("openai-chat")
        .trim()
        .to_owned();
    let main_protocol = WireProtocol::from_mode(&protocol_mode_str);
    let (search_protocol, search_tool_type) = match req.web_search_mode.as_deref().map(str::trim) {
        Some("deepseek-responses") => (WireProtocol::OpenAiResponses, "deepseek_web_search"),
        Some("openai-responses") => (WireProtocol::OpenAiResponses, "web_search"),
        Some("anthropic-messages") => (WireProtocol::AnthropicMessages, "web_search_20250305"),
        _ => (main_protocol, "web_search"),
    };

    let preset_name = req
        .user_agent_preset
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("claude-code")
        .to_owned();

    let (_, resolved_user_agent) = build_headers(
        main_protocol,
        &api_key,
        &preset_name,
        req.custom_user_agent.as_deref(),
        req.extra_headers.as_deref(),
    );

    let tests = if req.tests.is_empty() {
        vec![
            ProbeKind::Basic,
            ProbeKind::WebSearch,
            ProbeKind::Vision,
            ProbeKind::ToolCalling,
        ]
    } else {
        req.tests
    };

    let effective_proxy_mode = req
        .proxy_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("system");
    let resolved_proxy = gateway.vendor_proxy_snapshot(effective_proxy_mode).await?;
    let configure_proxy = resolved_proxy.reqwest_client_config()?;
    let connect_timeout = stravia_core::connect_timeout::resolve_effective_connect_timeout(
        gateway.storage.as_ref(),
        req.provider_id.as_deref(),
    )
    .await;
    let mut client_builder = configure_proxy(
        reqwest::Client::builder().timeout(Duration::from_secs(PROBE_TIMEOUT_SECS)),
    );
    if let Some(ct) = connect_timeout {
        client_builder = client_builder.connect_timeout(ct);
    }
    if resolved_proxy.force_http1() {
        client_builder = client_builder.http1_only();
    }
    let client = client_builder.build()?;

    let mut handles = Vec::with_capacity(tests.len());
    for kind in tests {
        let proto = if kind == ProbeKind::WebSearch {
            search_protocol
        } else {
            main_protocol
        };
        let c = client.clone();
        let b = base_url.clone();
        let k = api_key.clone();
        let p = preset_name.clone();
        let cua = req.custom_user_agent.clone();
        let eh = req.extra_headers.clone();
        let m = model.clone();
        handles.push(tokio::spawn(async move {
            run_single_probe(
                &c,
                kind,
                proto,
                &b,
                &k,
                &p,
                cua.as_deref(),
                eh.as_deref(),
                &m,
                search_tool_type,
            )
            .await
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(item) = h.await {
            results.push(item);
        }
    }

    Ok(CustomUaProbeResponse {
        model,
        protocol_mode: main_protocol.as_str().to_owned(),
        resolved_user_agent,
        results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_url_matches_platform_version_segment_rules() {
        // 无版本段时统一补 /v1，与宿主 stravia-vendor-platform::urls::endpoint_url 一致
        assert_eq!(
            endpoint_url("https://88token.vip", WireProtocol::OpenAiChat),
            "https://88token.vip/v1/chat/completions"
        );
        assert_eq!(
            endpoint_url("https://88token.vip/", WireProtocol::OpenAiResponses),
            "https://88token.vip/v1/responses"
        );
        assert_eq!(
            endpoint_url("https://88token.vip", WireProtocol::AnthropicMessages),
            "https://88token.vip/v1/messages"
        );

        // 末尾含任意版本段（v1 / v4 / v1beta）时不重复拼接 /v1
        assert_eq!(
            endpoint_url("https://88token.vip/v1", WireProtocol::OpenAiChat),
            "https://88token.vip/v1/chat/completions"
        );
        assert_eq!(
            endpoint_url("https://open.bigmodel.cn/api/paas/v4", WireProtocol::OpenAiChat),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
        assert_eq!(
            endpoint_url("https://relay.example.com/v1beta/", WireProtocol::AnthropicMessages),
            "https://relay.example.com/v1beta/messages"
        );

        // 已含完整端点后缀时保持原样
        assert_eq!(
            endpoint_url("https://relay.example.com/custom/responses", WireProtocol::OpenAiResponses),
            "https://relay.example.com/custom/responses"
        );

        // 末尾含 # 时禁用路径补全并去掉 #
        assert_eq!(
            endpoint_url("https://relay.example.com/custom/chat#", WireProtocol::OpenAiChat),
            "https://relay.example.com/custom/chat"
        );
    }

    #[test]
    fn anthropic_headers_always_include_version_even_without_api_key() {
        let (headers, _) = build_headers(
            WireProtocol::AnthropicMessages,
            "",
            "claude-code",
            None,
            None,
        );
        assert_eq!(
            headers
                .get("anthropic-version")
                .and_then(|v| v.to_str().ok()),
            Some("2023-06-01")
        );
        assert!(headers.get("x-api-key").is_none());
    }
}
