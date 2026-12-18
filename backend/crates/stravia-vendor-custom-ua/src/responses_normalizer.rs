//! Open Responses (`open-responses/responses/2026-04-24`) 第三方中转兼容清洗层。
//!
//! Stravia 上游 `stravia-protocol-codec` 严格按照 Open Responses 2026-04-24 规范校验
//! 全部 31 个响应字段（如 `completed_at`、`safety_identifier`、`prompt_cache_key` 等）。
//! 第三方中转站（如 NewAPI / OneAPI 等）经常省略这些非核心字段，或省略 SSE `event:` 行、
//! 发出 `annotations: null` / 乱序 `sequence_number` / 尾随 `[DONE]`。
//! 本模块在把原始字节交给宿主 SDK 解码器前将其规范化，避免修改上游核心 crate。

use serde_json::{Map, Value, json};
use stravia_vendor_common::common;
use stravia_vendor_sdk::{
    GuestHost, OperationOutput, PluginError,
    codec::{DecodedDelta, decode_response_raw, open_accumulator, open_stream_decoder},
    net::HttpResponse,
    read_http_body,
};

const OPEN_RESPONSES_PROTOCOL: &str = "open-responses/responses/2026-04-24";
const MAX_UNARY_BODY: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY: usize = 512 * 1024;

const ALLOWED_EVENT_TYPES: &[&str] = &[
    // Dated 2026-04-24 events
    "response.created",
    "response.queued",
    "response.in_progress",
    "response.completed",
    "response.failed",
    "response.incomplete",
    "response.output_item.added",
    "response.output_item.done",
    "response.content_part.added",
    "response.content_part.done",
    "response.output_text.delta",
    "response.output_text.done",
    "response.refusal.delta",
    "response.refusal.done",
    "response.reasoning.delta",
    "response.reasoning.done",
    "response.reasoning_summary_part.added",
    "response.reasoning_summary_part.done",
    "response.reasoning_summary_text.delta",
    "response.reasoning_summary_text.done",
    "response.reasoning_summary.delta",
    "response.reasoning_summary.done",
    "response.output_text.annotation.added",
    "response.function_call_arguments.delta",
    "response.function_call_arguments.done",
    "error",
    // Rolling Responses events accepted by Stravia's parser
    "response.metadata",
    "response.reasoning_text.delta",
    "response.reasoning_text.done",
    "response.custom_tool_call_input.delta",
    "response.custom_tool_call_input.done",
    "response.image_generation_call.in_progress",
    "response.image_generation_call.generating",
    "response.image_generation_call.completed",
    "response.image_generation_call.partial_image",
    "keepalive",
    "response.compaction.compacting",
];

fn ensure_key_default(obj: &mut Map<String, Value>, key: &str, default: Value) {
    if !obj.contains_key(key) {
        obj.insert(key.to_owned(), default);
    }
}

fn ensure_non_null_string(obj: &mut Map<String, Value>, key: &str, default: &str) {
    match obj.get(key) {
        Some(Value::String(s)) if !s.is_empty() => {}
        _ => {
            obj.insert(key.to_owned(), Value::String(default.to_owned()));
        }
    }
}

fn ensure_non_null_bool(obj: &mut Map<String, Value>, key: &str, default: bool) {
    if !matches!(obj.get(key), Some(Value::Bool(_))) {
        obj.insert(key.to_owned(), Value::Bool(default));
    }
}

fn ensure_non_null_array(obj: &mut Map<String, Value>, key: &str) {
    if !matches!(obj.get(key), Some(Value::Array(_))) {
        obj.insert(key.to_owned(), Value::Array(Vec::new()));
    }
}

fn ensure_non_null_object(obj: &mut Map<String, Value>, key: &str, default: Value) {
    if !matches!(obj.get(key), Some(Value::Object(_))) {
        obj.insert(key.to_owned(), default);
    }
}

fn normalize_usage(usage_val: &mut Value) {
    let Some(usage) = usage_val.as_object_mut() else {
        return;
    };
    let input = usage
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = usage
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(input.saturating_add(output));
    usage.insert("input_tokens".to_owned(), json!(input));
    usage.insert("output_tokens".to_owned(), json!(output));
    usage.insert("total_tokens".to_owned(), json!(total));
}

fn normalize_output_item(item: &mut Value, default_status: &str) {
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    let item_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match item_type.as_str() {
        "message" => {
            if !matches!(
                obj.get("status").and_then(Value::as_str),
                Some("in_progress" | "completed" | "incomplete")
            ) {
                obj.insert("status".to_owned(), json!(default_status));
            }
            ensure_non_null_string(obj, "role", "assistant");
            ensure_non_null_array(obj, "content");
            if let Some(content) = obj.get_mut("content").and_then(Value::as_array_mut) {
                for block in content {
                    if let Some(b) = block.as_object_mut() {
                        match b.get("type").and_then(Value::as_str) {
                            Some("output_text") => {
                                if !matches!(b.get("text"), Some(Value::String(_))) {
                                    b.insert("text".to_owned(), json!(""));
                                }
                                if matches!(b.get("annotations"), Some(Value::Null)) {
                                    b.remove("annotations");
                                }
                                if matches!(b.get("logprobs"), Some(Value::Null)) {
                                    b.remove("logprobs");
                                }
                            }
                            Some("refusal") => {
                                if !matches!(b.get("refusal"), Some(Value::String(_))) {
                                    b.insert("refusal".to_owned(), json!(""));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "function_call" => {
            if !matches!(
                obj.get("status").and_then(Value::as_str),
                Some("in_progress" | "completed" | "incomplete")
            ) {
                obj.insert("status".to_owned(), json!(default_status));
            }
            if !matches!(obj.get("arguments"), Some(Value::String(_))) {
                obj.insert("arguments".to_owned(), json!(""));
            }
        }
        "custom_tool_call" => {
            if !matches!(
                obj.get("status").and_then(Value::as_str),
                Some("in_progress" | "completed" | "incomplete")
            ) {
                obj.insert("status".to_owned(), json!(default_status));
            }
            if !matches!(obj.get("input"), Some(Value::String(_))) {
                obj.insert("input".to_owned(), json!(""));
            }
        }
        "reasoning" => {
            ensure_non_null_array(obj, "summary");
            if let Some(summary) = obj.get_mut("summary").and_then(Value::as_array_mut) {
                for part in summary {
                    if let Some(p) = part.as_object_mut() {
                        ensure_non_null_string(p, "type", "summary_text");
                        if !matches!(p.get("text"), Some(Value::String(_))) {
                            p.insert("text".to_owned(), json!(""));
                        }
                    }
                }
            }
            if let Some(content) = obj.get_mut("content").and_then(Value::as_array_mut) {
                for part in content {
                    if let Some(p) = part.as_object_mut() {
                        ensure_non_null_string(p, "type", "reasoning_text");
                        if !matches!(p.get("text"), Some(Value::String(_))) {
                            p.insert("text".to_owned(), json!(""));
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// 将任意 OpenAI / 中转返回的 `response` 对象补齐到满足 Open Responses 2026-04-24 必填字段校验。
pub(crate) fn normalize_response_object(
    resp: &mut Value,
    fallback_model: &str,
    expected_status: Option<&str>,
) {
    let Some(obj) = resp.as_object_mut() else {
        return;
    };

    ensure_non_null_string(obj, "id", "resp_custom_ua");
    obj.insert("object".to_owned(), json!("response"));
    if !matches!(obj.get("created_at"), Some(Value::Number(n)) if n.is_i64()) {
        obj.insert("created_at".to_owned(), json!(0));
    }
    ensure_key_default(obj, "completed_at", Value::Null);

    let status_valid = matches!(
        obj.get("status").and_then(Value::as_str),
        Some("queued" | "in_progress" | "completed" | "incomplete" | "failed")
    );
    if let Some(expected) = expected_status {
        obj.insert("status".to_owned(), json!(expected));
    } else if !status_valid {
        obj.insert("status".to_owned(), json!("completed"));
    }

    ensure_key_default(obj, "incomplete_details", Value::Null);
    ensure_non_null_string(obj, "model", fallback_model);
    ensure_key_default(obj, "previous_response_id", Value::Null);
    ensure_key_default(obj, "instructions", Value::Null);
    ensure_non_null_array(obj, "output");

    let item_default_status = match obj.get("status").and_then(Value::as_str) {
        Some("in_progress" | "queued") => "in_progress",
        Some("incomplete") => "incomplete",
        _ => "completed",
    };
    if let Some(output) = obj.get_mut("output").and_then(Value::as_array_mut) {
        for item in output {
            normalize_output_item(item, item_default_status);
        }
    }

    ensure_key_default(obj, "error", Value::Null);
    ensure_non_null_array(obj, "tools");
    ensure_key_default(obj, "tool_choice", json!("auto"));
    ensure_non_null_string(obj, "truncation", "disabled");
    ensure_non_null_bool(obj, "parallel_tool_calls", true);
    ensure_non_null_object(obj, "text", json!({ "format": { "type": "text" } }));
    ensure_key_default(obj, "top_p", Value::Null);
    ensure_key_default(obj, "presence_penalty", Value::Null);
    ensure_key_default(obj, "frequency_penalty", Value::Null);
    ensure_key_default(obj, "top_logprobs", Value::Null);
    ensure_key_default(obj, "temperature", Value::Null);
    ensure_key_default(obj, "reasoning", Value::Null);

    ensure_key_default(obj, "usage", Value::Null);
    if let Some(usage) = obj.get_mut("usage")
        && !usage.is_null()
    {
        normalize_usage(usage);
    }

    ensure_key_default(obj, "max_output_tokens", Value::Null);
    ensure_key_default(obj, "max_tool_calls", Value::Null);
    ensure_non_null_bool(obj, "store", false);
    ensure_non_null_bool(obj, "background", false);
    ensure_non_null_string(obj, "service_tier", "default");
    ensure_non_null_object(obj, "metadata", json!({}));
    ensure_key_default(obj, "safety_identifier", Value::Null);
    ensure_key_default(obj, "prompt_cache_key", Value::Null);
}

/// 清洗单条 SSE 帧；返回 `None` 表示跳过（例如 `[DONE]`、空帧或未知事件）。
pub(crate) fn normalize_sse_frame(
    raw_event: Option<&str>,
    raw_data: &str,
    fallback_model: &str,
) -> Option<String> {
    let data = raw_data.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }

    let Ok(mut payload) = serde_json::from_str::<Value>(data) else {
        // 非 JSON 保持原样透传给解码器报错，避免静默吞异常。
        return Some(format_sse(raw_event, data));
    };

    let Some(obj) = payload.as_object_mut() else {
        return Some(format_sse(raw_event, data));
    };

    // 决定事件名：优先 payload.type，缺失时回退到 SSE event 行。
    let event_name = obj
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| raw_event.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))?;

    // 过滤不在 Stravia 白名单内的第三方自定义心跳/扩展事件，防止触发 unsupported event 报错。
    if !ALLOWED_EVENT_TYPES.contains(&event_name.as_str()) {
        return None;
    }

    obj.insert("type".to_owned(), Value::String(event_name.clone()));

    // 移除第三方中转可能不连续或重复的 sequence_number，让解码器使用内置递增序号。
    obj.remove("sequence_number");

    match event_name.as_str() {
        "response.created" => {
            if let Some(resp) = obj.get_mut("response") {
                normalize_response_object(resp, fallback_model, Some("in_progress"));
            }
        }
        "response.queued" => {
            if let Some(resp) = obj.get_mut("response") {
                normalize_response_object(resp, fallback_model, Some("queued"));
            }
        }
        "response.in_progress" => {
            if let Some(resp) = obj.get_mut("response") {
                normalize_response_object(resp, fallback_model, Some("in_progress"));
            }
        }
        "response.completed" => {
            if let Some(resp) = obj.get_mut("response") {
                normalize_response_object(resp, fallback_model, Some("completed"));
            }
        }
        "response.incomplete" => {
            if let Some(resp) = obj.get_mut("response") {
                normalize_response_object(resp, fallback_model, Some("incomplete"));
            }
        }
        "response.failed" => {
            if let Some(resp) = obj.get_mut("response") {
                normalize_response_object(resp, fallback_model, Some("failed"));
            }
        }
        "response.output_item.added" => {
            if let Some(item) = obj.get_mut("item") {
                normalize_output_item(item, "in_progress");
            }
        }
        "response.output_item.done" => {
            if let Some(item) = obj.get_mut("item") {
                normalize_output_item(item, "completed");
            }
        }
        "response.content_part.added" | "response.content_part.done" => {
            if let Some(part) = obj.get_mut("part").and_then(Value::as_object_mut) {
                if part.get("type").and_then(Value::as_str) == Some("output_text") {
                    if !matches!(part.get("text"), Some(Value::String(_))) {
                        part.insert("text".to_owned(), json!(""));
                    }
                    if matches!(part.get("annotations"), Some(Value::Null)) {
                        part.remove("annotations");
                    }
                    if matches!(part.get("logprobs"), Some(Value::Null)) {
                        part.remove("logprobs");
                    }
                }
            }
        }
        _ => {}
    }

    let serialized = serde_json::to_string(&payload).ok()?;
    Some(format_sse(Some(&event_name), &serialized))
}

fn format_sse(event: Option<&str>, data: &str) -> String {
    let mut out = String::with_capacity(data.len() + 48);
    if let Some(ev) = event {
        out.push_str("event: ");
        out.push_str(ev);
        out.push('\n');
    }
    out.push_str("data: ");
    out.push_str(data);
    out.push_str("\n\n");
    out
}

/// 增量 SSE 帧缓冲与清洗器。
struct SseNormalizer {
    pending: Vec<u8>,
    current_event: Option<String>,
    current_data: Vec<String>,
    fallback_model: String,
}

impl SseNormalizer {
    fn new(fallback_model: &str) -> Self {
        Self {
            pending: Vec::new(),
            current_event: None,
            current_data: Vec::new(),
            fallback_model: fallback_model.to_owned(),
        }
    }

    fn push_chunk(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.pending.drain(..=pos).collect();
            if line_bytes.last() == Some(&b'\n') {
                line_bytes.pop();
            }
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            self.process_line(&line, &mut out);
        }
        out
    }

    fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let mut tail = std::mem::take(&mut self.pending);
            if tail.last() == Some(&b'\r') {
                tail.pop();
            }
            let line = String::from_utf8_lossy(&tail);
            self.process_line(&line, &mut out);
        }
        self.flush_frame(&mut out);
        out
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<u8>) {
        if line.is_empty() {
            self.flush_frame(out);
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((k, v)) => (k, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => {
                self.current_event = Some(value.to_owned());
            }
            "data" => {
                self.current_data.push(value.to_owned());
            }
            _ => {}
        }
    }

    fn flush_frame(&mut self, out: &mut Vec<u8>) {
        let event = self.current_event.take();
        if self.current_data.is_empty() {
            return;
        }
        let data = self.current_data.join("\n");
        self.current_data.clear();
        if let Some(frame) = normalize_sse_frame(event.as_deref(), &data, &self.fallback_model) {
            out.extend_from_slice(frame.as_bytes());
        }
    }
}

fn emit_deltas_and_accumulate(
    host: &GuestHost,
    accumulator: &mut stravia_vendor_sdk::codec::ResponseAccumulator,
    deltas: Vec<DecodedDelta>,
) -> Result<(), PluginError> {
    if deltas.is_empty() {
        return Ok(());
    }
    let mut to_accumulate: Vec<Vec<u8>> = Vec::with_capacity(deltas.len());
    let mut stream_err: Option<PluginError> = None;

    for delta in deltas {
        match delta.kind.as_str() {
            "unexpected_eof" => {
                if stream_err.is_none() {
                    stream_err = Some(common::model_error(
                        stravia_runtime_contract::protocol::ir::AiErrorKind::UnexpectedEof,
                        "upstream inference stream ended unexpectedly",
                    ));
                }
                host.emit_raw_delta(&delta.payload)?;
                to_accumulate.push(delta.payload);
            }
            "stream_error" => {
                if stream_err.is_none() {
                    let (kind, msg) = delta
                        .decode()
                        .ok()
                        .and_then(|d| match d {
                            stravia_runtime_contract::protocol::ir::AiStreamDelta::StreamError {
                                error,
                            } => Some((error.kind, error.message)),
                            _ => None,
                        })
                        .unwrap_or_else(|| {
                            (
                                stravia_runtime_contract::protocol::ir::AiErrorKind::ServerError,
                                "upstream inference stream ended with an error".to_owned(),
                            )
                        });
                    stream_err = Some(common::model_error(kind, msg));
                }
                host.emit_raw_delta(&delta.payload)?;
                to_accumulate.push(delta.payload);
            }
            _ => {
                host.emit_raw_delta(&delta.payload)?;
                to_accumulate.push(delta.payload);
            }
        }
    }

    accumulator
        .push_raw_deltas(&to_accumulate)
        .map_err(|err| err.into_response_plugin_error())?;

    if let Some(err) = stream_err {
        return Err(err);
    }
    Ok(())
}

/// 解码 Open Responses 响应（流式 & 非流式），先在插件内补齐中转缺失字段再交给 SDK 解码器。
pub(crate) fn decode_open_responses(
    host: &GuestHost,
    fallback_model: &str,
    response: HttpResponse,
) -> Result<OperationOutput, PluginError> {
    stravia_vendor_common::ensure_native_platform();
    let status = response.status()?;
    let headers = response.headers()?;
    if !(200..300).contains(&status) {
        let body = read_http_body(&response, MAX_ERROR_BODY)?;
        return Err(common::upstream_error(status, &headers, &body));
    }

    let streaming = headers.iter().any(|field| {
        if !field.name.eq_ignore_ascii_case("content-type") {
            return false;
        }
        std::str::from_utf8(&field.bytes)
            .ok()
            .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"))
    });

    if !streaming {
        let body = read_http_body(&response, MAX_UNARY_BODY)?;
        let normalized_body = match serde_json::from_slice::<Value>(&body) {
            Ok(mut value) => {
                normalize_response_object(&mut value, fallback_model, None);
                serde_json::to_vec(&value).unwrap_or(body)
            }
            Err(_) => body,
        };
        let raw = decode_response_raw(OPEN_RESPONSES_PROTOCOL, &normalized_body, None)
            .map_err(|err| err.into_response_plugin_error())?;
        return Ok(OperationOutput::InferRaw(raw));
    }

    let mut decoder = open_stream_decoder(OPEN_RESPONSES_PROTOCOL, None)
        .map_err(|err| err.into_response_plugin_error())?;
    let mut accumulator = open_accumulator().map_err(|err| err.into_response_plugin_error())?;
    let mut normalizer = SseNormalizer::new(fallback_model);

    while let Some(chunk) = response.read_body()? {
        let normalized = normalizer.push_chunk(&chunk);
        if !normalized.is_empty() {
            let deltas = decoder
                .decode_chunk_raw(&normalized)
                .map_err(|err| err.into_response_plugin_error())?;
            emit_deltas_and_accumulate(host, &mut accumulator, deltas)?;
        }
    }

    let tail = normalizer.finish();
    if !tail.is_empty() {
        let deltas = decoder
            .decode_chunk_raw(&tail)
            .map_err(|err| err.into_response_plugin_error())?;
        emit_deltas_and_accumulate(host, &mut accumulator, deltas)?;
    }

    let finish_deltas = decoder
        .finish_raw()
        .map_err(|err| err.into_response_plugin_error())?;
    emit_deltas_and_accumulate(host, &mut accumulator, finish_deltas)?;

    let raw_complete = accumulator
        .finish_raw()
        .map_err(|err| err.into_response_plugin_error())?;
    host.emit_raw_completed(&raw_complete)?;
    Ok(OperationOutput::InferRaw(raw_complete))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_minimal_relay_response_missing_completed_at() {
        let raw = r#"{"type":"response.created","sequence_number":0,"response":{"id":"resp_1","object":"response","created_at":1700000000,"status":"in_progress","model":"deepseek-v4.1-flash-1017","output":[]}}"#;
        let frame = normalize_sse_frame(None, raw, "deepseek-v4.1-flash-1017").unwrap();
        assert!(frame.starts_with("event: response.created\ndata: "));
        let data_line = frame.lines().nth(1).unwrap().strip_prefix("data: ").unwrap();
        let val: Value = serde_json::from_str(data_line).unwrap();
        assert!(val.get("sequence_number").is_none());
        let resp = val.get("response").unwrap().as_object().unwrap();
        assert!(resp.contains_key("completed_at"));
        assert!(resp.contains_key("safety_identifier"));
        assert!(resp.contains_key("prompt_cache_key"));
        assert_eq!(resp.get("service_tier").unwrap(), "default");
    }

    #[test]
    fn skips_done_and_unknown_events() {
        assert!(normalize_sse_frame(None, "[DONE]", "m").is_none());
        assert!(
            normalize_sse_frame(Some("ping"), r#"{"type":"ping"}"#, "m").is_none()
        );
    }

    #[test]
    fn normalizes_usage_and_null_annotations() {
        let raw = r#"{"type":"response.completed","response":{"id":"resp_1","model":"m","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hi","annotations":null,"logprobs":null}]}],"usage":{"input_tokens":31,"output_tokens":105}}}"#;
        let frame = normalize_sse_frame(Some("response.completed"), raw, "m").unwrap();
        let data_line = frame.lines().nth(1).unwrap().strip_prefix("data: ").unwrap();
        let val: Value = serde_json::from_str(data_line).unwrap();
        let resp = &val["response"];
        assert_eq!(resp["usage"]["total_tokens"], 136);
        let block = &resp["output"][0]["content"][0];
        assert!(block.get("annotations").is_none());
        assert!(block.get("logprobs").is_none());
    }

    #[test]
    fn e2e_minimal_relay_sse_decodes_via_strict_sdk_codec() {
        stravia_vendor_common::ensure_native_platform();
        let sse = concat!(
            r#"data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_88vip","object":"response","created_at":1700000000,"status":"in_progress","model":"deepseek-v4.1-flash-1017","output":[]}}"#, "\n\n",
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","sequence_number":5,"output_index":0,"item":{"id":"msg_1","type":"message","role":"assistant","content":[]}}"#, "\n\n",
            r#"data: {"type":"response.content_part.added","item_id":"msg_1","output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":null}}"#, "\n\n",
            r#"data: {"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"Hello "}"#, "\n\n",
            r#"data: {"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"Stravia!"}"#, "\n\n",
            r#"data: {"type":"response.output_text.done","item_id":"msg_1","output_index":0,"content_index":0,"text":"Hello Stravia!"}"#, "\n\n",
            r#"data: {"type":"response.content_part.done","item_id":"msg_1","output_index":0,"content_index":0,"part":{"type":"output_text","text":"Hello Stravia!","annotations":null}}"#, "\n\n",
            r#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"Hello Stravia!","annotations":null}]}}"#, "\n\n",
            r#"data: {"type":"response.completed","response":{"id":"resp_88vip","object":"response","created_at":1700000000,"status":"completed","model":"deepseek-v4.1-flash-1017","output":[{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"Hello Stravia!"}]}],"usage":{"input_tokens":31,"output_tokens":105}}}"#, "\n\n",
            "data: [DONE]\n\n"
        );

        let mut normalizer = SseNormalizer::new("deepseek-v4.1-flash-1017");
        let mut normalized = normalizer.push_chunk(sse.as_bytes());
        normalized.extend_from_slice(&normalizer.finish());

        let mut decoder = open_stream_decoder(OPEN_RESPONSES_PROTOCOL, None).unwrap();
        let mut acc = open_accumulator().unwrap();
        let deltas = decoder.decode_chunk_raw(&normalized).unwrap();
        let raw_payloads: Vec<Vec<u8>> = deltas.into_iter().map(|d| d.payload).collect();
        acc.push_raw_deltas(&raw_payloads).unwrap();
        let finish_deltas = decoder.finish_raw().unwrap();
        let finish_payloads: Vec<Vec<u8>> = finish_deltas.into_iter().map(|d| d.payload).collect();
        acc.push_raw_deltas(&finish_payloads).unwrap();
        let response = acc.finish().unwrap();

        assert_eq!(response.usage.prompt_tokens, 31);
        assert_eq!(response.usage.completion_tokens, 105);
        assert_eq!(response.usage.total_tokens, 136);
        let serialized = serde_json::to_string(&response.items).unwrap();
        assert!(serialized.contains("Hello Stravia!"));
    }
}
