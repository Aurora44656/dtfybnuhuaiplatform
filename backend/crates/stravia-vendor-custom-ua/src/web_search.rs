//! `custom-ua` 联网搜索穿透执行器。
//!
//! 适用于支持官方原生搜索工具的官 Key 中转渠道：
//! - `openai-responses`: `/responses` + `tools: [{"type": "web_search"}]`
//! - `deepseek-responses`: `/responses` + `tools: [{"type": "deepseek_web_search"}]`
//! - `anthropic-messages`: `/messages` + `tools: [{"type": "web_search_20250305", "name": "web_search"}]`

use std::collections::HashMap;

use serde_json::{Value, json};
use stravia_runtime_contract::protocol::ir::{ServerToolUsage, Usage};
use stravia_vendor_common::common;
use stravia_vendor_sdk::{
    ErrorKind, GuestHost, OperationOutput, PluginError, ProviderSnapshot, SearchRequest,
    SearchResponse, SearchSource,
    net::{Fields, Request},
    read_http_body,
};

use crate::{
    ANTHROPIC_PROTOCOL, OPEN_RESPONSES_PROTOCOL, apply_auth_and_identity, net_options_for_headers,
    set_header, setting,
};

const MAX_SEARCH_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 512 * 1024;
const DEFAULT_MAX_SOURCES: u32 = 20;

const SEARCH_INSTRUCTIONS: &str = "Perform speed-first Web Search. You MUST use the web search tool to search the web and cite live web sources before answering. Distinguish verified facts, inference, disagreement, and uncertainty. Follow the requested language; otherwise follow the query language; use English when ambiguous.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WebSearchMode {
    Disabled,
    OpenAiResponses,
    DeepSeekResponses,
    AnthropicMessages,
}

pub(crate) fn resolved_web_search_mode(provider: &ProviderSnapshot) -> WebSearchMode {
    match setting(provider, "webSearchMode").unwrap_or("disabled") {
        "openai-responses" => WebSearchMode::OpenAiResponses,
        "deepseek-responses" => WebSearchMode::DeepSeekResponses,
        "anthropic-messages" => WebSearchMode::AnthropicMessages,
        _ => WebSearchMode::Disabled,
    }
}

pub(crate) fn execute_search(
    host: &GuestHost,
    provider: &ProviderSnapshot,
    request: SearchRequest,
) -> Result<OperationOutput, PluginError> {
    let mode = resolved_web_search_mode(provider);
    if mode == WebSearchMode::Disabled {
        return Err(common::plugin_error(
            ErrorKind::Invalid,
            "当前自定义客户端中转供应商未开启联网搜索穿透，请在供应商设置中启用「联网搜索穿透模式」并重新同步模型。",
        ));
    }

    let model = provider
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| common::plugin_error(ErrorKind::Invalid, "web search requires a model"))?;

    let max_sources = request
        .max_sources
        .unwrap_or(DEFAULT_MAX_SOURCES)
        .clamp(1, DEFAULT_MAX_SOURCES);

    let (protocol, path, body) = match mode {
        WebSearchMode::OpenAiResponses => {
            let mut tool = json!({ "type": "web_search" });
            if !request.allowed_domains.is_empty() {
                tool["filters"] = json!({ "allowed_domains": request.allowed_domains });
            }
            let payload = json!({
                "model": model,
                "instructions": build_instructions(&request, max_sources),
                "input": request.query,
                "tools": [tool],
                "tool_choice": "auto",
                "include": ["web_search_call.action.sources"],
                "stream": false
            });
            (OPEN_RESPONSES_PROTOCOL, "/v1/responses", payload)
        }
        WebSearchMode::DeepSeekResponses => {
            let payload = json!({
                "model": model,
                "instructions": build_instructions(&request, max_sources),
                "input": request.query,
                "tools": [{ "type": "deepseek_web_search" }],
                "stream": false
            });
            (OPEN_RESPONSES_PROTOCOL, "/v1/responses", payload)
        }
        WebSearchMode::AnthropicMessages => {
            let mut tool = json!({
                "type": "web_search_20250305",
                "name": "web_search",
                "max_uses": 5
            });
            if !request.allowed_domains.is_empty() {
                tool["allowed_domains"] = json!(request.allowed_domains);
            }
            let payload = json!({
                "model": model,
                "max_tokens": 4096,
                "system": build_instructions(&request, max_sources),
                "messages": [{ "role": "user", "content": request.query }],
                "tools": [tool],
                "stream": false
            });
            (ANTHROPIC_PROTOCOL, "/v1/messages", payload)
        }
        WebSearchMode::Disabled => unreachable!(),
    };

    let url = crate::resolve_endpoint_url(&provider.base_url, path)?;
    let encoded_body = serde_json::to_vec(&body).map_err(|error| {
        common::plugin_error(
            ErrorKind::Invalid,
            format!("failed to encode web search request: {error}"),
        )
    })?;

    let mut headers = Fields::new();
    set_header(&mut headers, "content-type", "application/json".to_owned());
    set_header(&mut headers, "accept", "application/json, text/event-stream".to_owned());
    apply_auth_and_identity(provider, protocol, &mut headers);

    host.emit_started()?;
    let net_options = net_options_for_headers(&headers);
    let response = host.http_start(
        Request {
            method: "POST".to_owned(),
            url,
            headers,
            body: encoded_body,
        },
        &net_options,
    )?;

    let status = response.status()?;
    let response_headers = response.headers()?;
    if !(200..300).contains(&status) {
        let error_body = read_http_body(&response, MAX_ERROR_BYTES)?;
        return Err(common::upstream_error(status, &response_headers, &error_body));
    }

    let bytes = read_http_body(&response, MAX_SEARCH_RESPONSE_BYTES)?;
    let result = match mode {
        WebSearchMode::OpenAiResponses | WebSearchMode::DeepSeekResponses => {
            parse_responses_search_body(&bytes, max_sources)?
        }
        WebSearchMode::AnthropicMessages => parse_anthropic_search_body(&bytes, max_sources)?,
        WebSearchMode::Disabled => unreachable!(),
    };
    Ok(OperationOutput::Search(result))
}

fn build_instructions(request: &SearchRequest, max_sources: u32) -> String {
    let mut out = String::from(SEARCH_INSTRUCTIONS);
    if let Some(lang) = request
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("\nRequested language: ");
        out.push_str(lang);
    }
    if !request.allowed_domains.is_empty() {
        out.push_str("\nPrefer sources from domains: ");
        out.push_str(&request.allowed_domains.join(", "));
    }
    out.push_str(&format!("\nReturn at most {max_sources} distinct cited sources."));
    out
}

fn push_source(
    sources: &mut Vec<SearchSource>,
    seen: &mut HashMap<String, usize>,
    url: &str,
    title: Option<&str>,
    snippet: Option<&str>,
    published_at: Option<&str>,
    max_sources: usize,
) {
    let url = url.trim();
    if url.is_empty() {
        return;
    }
    if let Some(&idx) = seen.get(url) {
        let existing = &mut sources[idx];
        if existing.title.is_none() {
            existing.title = title.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if existing.snippet.is_none() {
            existing.snippet = snippet.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if existing.published_at.is_none() {
            existing.published_at = published_at
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        return;
    }
    if sources.len() >= max_sources {
        return;
    }
    let id = format!("src_{}", sources.len() + 1);
    seen.insert(url.to_owned(), sources.len());
    sources.push(SearchSource {
        id,
        url: url.to_owned(),
        title: title.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        snippet: snippet.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        published_at: published_at
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    });
}

/// 兼容 JSON 与 SSE（某些中转即便请求 `stream: false` 也会返回 SSE）的 Responses 搜索响应解析。
pub(crate) fn parse_responses_search_body(
    bytes: &[u8],
    max_sources: u32,
) -> Result<SearchResponse, PluginError> {
    let max_sources = max_sources as usize;
    let mut answer = String::new();
    let mut sources = Vec::new();
    let mut seen = HashMap::new();
    let mut usage: Option<Usage> = None;
    let mut search_calls: u32 = 0;

    if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
        extract_from_responses_object(
            &value,
            &mut answer,
            &mut sources,
            &mut seen,
            &mut usage,
            &mut search_calls,
            max_sources,
        );
    } else {
        // SSE fallback
        let text = String::from_utf8_lossy(bytes);
        let mut saw_sse = false;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(event) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            saw_sse = true;
            match event.get("type").and_then(Value::as_str) {
                Some("response.output_text.delta") => {
                    if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                        answer.push_str(delta);
                    }
                }
                Some("response.output_item.done") => {
                    if let Some(item) = event.get("item") {
                        extract_from_responses_output_item(
                            item,
                            &mut answer,
                            &mut sources,
                            &mut seen,
                            &mut search_calls,
                            max_sources,
                            false,
                        );
                    }
                }
                Some("response.completed") => {
                    if let Some(resp) = event.get("response") {
                        let mut scratch = String::new();
                        let mut completed_calls: u32 = 0;
                        let target_answer = if answer.is_empty() { &mut answer } else { &mut scratch };
                        extract_from_responses_object(
                            resp,
                            target_answer,
                            &mut sources,
                            &mut seen,
                            &mut usage,
                            &mut completed_calls,
                            max_sources,
                        );
                        search_calls = search_calls.max(completed_calls);
                    }
                }
                _ => {}
            }
        }
        if !saw_sse {
            return Err(common::plugin_error(
                ErrorKind::Invalid,
                "responses search response is not valid JSON or SSE",
            ));
        }
    }

    if let Some(ref mut u) = usage
        && search_calls > 0
        && u.server_tool_use.is_none()
    {
        u.server_tool_use = Some(ServerToolUsage {
            web_search_requests: search_calls,
            web_fetch_requests: 0,
        });
    }

    Ok(SearchResponse {
        answer: answer.trim().to_owned(),
        sources,
        limitations: Vec::new(),
        usage,
    })
}

fn extract_from_responses_object(
    resp: &Value,
    answer: &mut String,
    sources: &mut Vec<SearchSource>,
    seen: &mut HashMap<String, usize>,
    usage: &mut Option<Usage>,
    search_calls: &mut u32,
    max_sources: usize,
) {
    if let Some(output) = resp.get("output").and_then(Value::as_array) {
        for item in output {
            extract_from_responses_output_item(
                item,
                answer,
                sources,
                seen,
                search_calls,
                max_sources,
                true,
            );
        }
    }
    if answer.is_empty()
        && let Some(output_text) = resp.get("output_text").and_then(Value::as_str)
    {
        answer.push_str(output_text);
    }
    if let Some(u) = resp.get("usage").and_then(Value::as_object) {
        let prompt = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
        let completion = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
        let total = u
            .get("total_tokens")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or(prompt.saturating_add(completion));
        *usage = Some(Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: total,
            required_components_known: true,
            ..Usage::default()
        });
    }
}

fn extract_from_responses_output_item(
    item: &Value,
    answer: &mut String,
    sources: &mut Vec<SearchSource>,
    seen: &mut HashMap<String, usize>,
    search_calls: &mut u32,
    max_sources: usize,
    collect_text: bool,
) {
    match item.get("type").and_then(Value::as_str) {
        Some(t) if t.contains("web_search") => {
            *search_calls = search_calls.saturating_add(1);
            if let Some(arr) = item
                .get("action")
                .and_then(|a| a.get("sources"))
                .and_then(Value::as_array)
            {
                for src in arr {
                    if let Some(url) = src.get("url").and_then(Value::as_str) {
                        push_source(
                            sources,
                            seen,
                            url,
                            src.get("title").and_then(Value::as_str),
                            src.get("snippet").and_then(Value::as_str),
                            src.get("published_at").and_then(Value::as_str),
                            max_sources,
                        );
                    }
                }
            }
        }
        Some("message") => {
            if let Some(content) = item.get("content").and_then(Value::as_array) {
                for block in content {
                    if collect_text
                        && let Some(text) = block.get("text").and_then(Value::as_str)
                    {
                        if !answer.is_empty() {
                            answer.push('\n');
                        }
                        answer.push_str(text);
                    }
                    if let Some(annos) = block.get("annotations").and_then(Value::as_array) {
                        for anno in annos {
                            if let Some(url) = anno.get("url").and_then(Value::as_str) {
                                push_source(
                                    sources,
                                    seen,
                                    url,
                                    anno.get("title").and_then(Value::as_str),
                                    None,
                                    None,
                                    max_sources,
                                );
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_anthropic_search_body(
    bytes: &[u8],
    max_sources: u32,
) -> Result<SearchResponse, PluginError> {
    let max_sources = max_sources as usize;
    let mut answer = String::new();
    let mut sources = Vec::new();
    let mut seen = HashMap::new();

    let value: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(_) => {
            // 兼容部分中转站即便收到 stream=false 仍强制返回 Anthropic SSE
            let text = String::from_utf8_lossy(bytes);
            let mut saw_sse = false;
            for raw_line in text.lines() {
                let Some(data) = raw_line.trim().strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                saw_sse = true;
                match ev.get("type").and_then(Value::as_str) {
                    Some("content_block_delta") => {
                        if let Some(t) = ev.pointer("/delta/text").and_then(Value::as_str) {
                            answer.push_str(t);
                        }
                        if let Some(c) = ev.pointer("/delta/citation")
                            && let Some(url) = c.get("url").and_then(Value::as_str)
                        {
                            push_source(
                                &mut sources,
                                &mut seen,
                                url,
                                c.get("title").and_then(Value::as_str),
                                c.get("cited_text").and_then(Value::as_str),
                                None,
                                max_sources,
                            );
                        }
                    }
                    Some("content_block_start") => {
                        if let Some(block) = ev.get("content_block")
                            && block.get("type").and_then(Value::as_str)
                                == Some("web_search_tool_result")
                            && let Some(results) = block.get("content").and_then(Value::as_array)
                        {
                            for r in results {
                                if let Some(url) = r.get("url").and_then(Value::as_str) {
                                    push_source(
                                        &mut sources,
                                        &mut seen,
                                        url,
                                        r.get("title").and_then(Value::as_str),
                                        None,
                                        r.get("page_age").and_then(Value::as_str),
                                        max_sources,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !saw_sse {
                return Err(common::plugin_error(
                    ErrorKind::Invalid,
                    "anthropic search response is not valid JSON",
                ));
            }
            return Ok(SearchResponse {
                answer: answer.trim().to_owned(),
                sources,
                limitations: Vec::new(),
                usage: None,
            });
        }
    };

    if let Some(content) = value.get("content").and_then(Value::as_array) {
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        answer.push_str(text);
                    }
                    if let Some(cites) = block.get("citations").and_then(Value::as_array) {
                        for c in cites {
                            if let Some(url) = c.get("url").and_then(Value::as_str) {
                                push_source(
                                    &mut sources,
                                    &mut seen,
                                    url,
                                    c.get("title").and_then(Value::as_str),
                                    c.get("cited_text").and_then(Value::as_str),
                                    None,
                                    max_sources,
                                );
                            }
                        }
                    }
                }
                Some("web_search_tool_result") => {
                    if let Some(results) = block.get("content").and_then(Value::as_array) {
                        for r in results {
                            if let Some(url) = r.get("url").and_then(Value::as_str) {
                                push_source(
                                    &mut sources,
                                    &mut seen,
                                    url,
                                    r.get("title").and_then(Value::as_str),
                                    None,
                                    r.get("page_age").and_then(Value::as_str),
                                    max_sources,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let usage = value.get("usage").and_then(Value::as_object).map(|u| {
        let prompt = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
        let completion = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
        let web_reqs = u
            .get("server_tool_use")
            .and_then(|s| s.get("web_search_requests"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt.saturating_add(completion),
            server_tool_use: (web_reqs > 0).then_some(ServerToolUsage {
                web_search_requests: web_reqs,
                web_fetch_requests: 0,
            }),
            required_components_known: true,
            ..Usage::default()
        }
    });

    Ok(SearchResponse {
        answer: answer.trim().to_owned(),
        sources,
        limitations: Vec::new(),
        usage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_responses_search_json() {
        let body = json!({
            "id": "resp_search_1",
            "output": [
                {
                    "type": "web_search_call",
                    "action": {
                        "sources": [
                            { "url": "https://example.com/a", "title": "Example A", "snippet": "Snippet A" }
                        ]
                    }
                },
                {
                    "type": "message",
                    "content": [
                        {
                            "type": "output_text",
                            "text": "The answer is 42.",
                            "annotations": [
                                { "type": "url_citation", "url": "https://example.com/b", "title": "Example B" }
                            ]
                        }
                    ]
                }
            ],
            "usage": { "input_tokens": 50, "output_tokens": 20, "total_tokens": 70 }
        });
        let res = parse_responses_search_body(&serde_json::to_vec(&body).unwrap(), 10).unwrap();
        assert_eq!(res.answer, "The answer is 42.");
        assert_eq!(res.sources.len(), 2);
        assert_eq!(res.sources[0].url, "https://example.com/a");
        assert_eq!(res.sources[1].url, "https://example.com/b");
        assert_eq!(res.usage.as_ref().unwrap().total_tokens, 70);
    }

    #[test]
    fn parses_anthropic_search_json() {
        let body = json!({
            "content": [
                {
                    "type": "web_search_tool_result",
                    "content": [
                        { "type": "web_search_result", "url": "https://docs.example.com", "title": "Docs" }
                    ]
                },
                {
                    "type": "text",
                    "text": "Found it.",
                    "citations": [
                        { "url": "https://docs.example.com", "title": "Docs", "cited_text": "Exact quote" }
                    ]
                }
            ],
            "usage": {
                "input_tokens": 100,
                "output_tokens": 30,
                "server_tool_use": { "web_search_requests": 1 }
            }
        });
        let res = parse_anthropic_search_body(&serde_json::to_vec(&body).unwrap(), 10).unwrap();
        assert_eq!(res.answer, "Found it.");
        assert_eq!(res.sources.len(), 1);
        assert_eq!(res.sources[0].snippet.as_deref(), Some("Exact quote"));
        assert_eq!(
            res.usage
                .as_ref()
                .unwrap()
                .server_tool_use
                .as_ref()
                .unwrap()
                .web_search_requests,
            1
        );
    }

    #[test]
    fn parses_responses_search_sse_without_double_counting_and_rejects_html() {
        let sse = concat!(
            r#"data: {"type":"response.output_item.done","item":{"type":"web_search_call","action":{"sources":[{"url":"https://rust-lang.org","title":"Rust"}]}}}"#, "\n",
            r#"data: {"type":"response.output_text.delta","delta":"Rust 1.x"}"#, "\n",
            r#"data: {"type":"response.completed","response":{"output":[{"type":"web_search_call","action":{"sources":[{"url":"https://rust-lang.org","title":"Rust"}]}}],"usage":{"input_tokens":10,"output_tokens":5}}}"#, "\n",
            "data: [DONE]\n"
        );
        let res = parse_responses_search_body(sse.as_bytes(), 10).unwrap();
        assert_eq!(res.answer, "Rust 1.x");
        assert_eq!(res.sources.len(), 1);
        assert_eq!(
            res.usage
                .as_ref()
                .unwrap()
                .server_tool_use
                .as_ref()
                .unwrap()
                .web_search_requests,
            1
        );
        assert!(parse_responses_search_body(b"<html>502 Bad Gateway</html>", 10).is_err());
    }
}
