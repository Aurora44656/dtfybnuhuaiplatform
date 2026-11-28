use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use chrono::Utc;
use deepseek_recipe_core::conversation::{Conversation, ReasoningEffort, ResponseFormat};
use deepseek_recipe_core::messages::{InputMessage, ToolCall as DsToolCall};
use deepseek_recipe_core::prompt::Prompt;
use deepseek_recipe_core::tools::{ToolChoice as DsToolChoice, ToolDefinition as DsToolDefinition};
use deepseek_recipe_encoding::dsv41::DeepseekV41Encoding;
use deepseek_recipe_encoding::{PromptEncoding, PromptTokenizer, TokenizerEncoder};
use parking_lot::Mutex;
use serde::Serialize;
use stravia_runtime_contract::protocol::ir::{
    AiRequest, AiResponse, ContentBlock, MessageContent, ResponseFormat as IrResponseFormat, Role,
    ToolChoice as IrToolChoice,
};
use stravia_runtime_contract::thinking::ThinkingLevel;
use tokenizers::Tokenizer;

const DEEPSEEK_V41_TOKENIZER_JSON: &[u8] = include_bytes!("../assets/deepseek-v41-tokenizer.json");
const DEEPSEEK_CACHE_BLOCK_TOKENS: usize = 64;
const MAX_RECENT_RECORDS: usize = 200;
const MAX_HISTORY_PER_MODEL: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TokenizerProfile {
    DeepseekV41Flash1017,
}

impl TokenizerProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeepseekV41Flash1017 => "deepseek-v4.1-flash-1017",
        }
    }
}

/// Match supported models to their local tokenizer profile.
/// Currently targets DeepSeek-V4.1-Flash-1017 (`deepseek-flash` / `deepseek-v4.1-flash-1017` / `deepseek-v4.1-flash`).
pub fn match_profile(model: &str) -> Option<TokenizerProfile> {
    let lower = model.trim().to_ascii_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or(&lower);
    let norm: String = tail
        .chars()
        .map(|c| if c == '_' || c.is_whitespace() { '-' } else { c })
        .collect();
    if norm == "deepseek-flash"
        || norm.contains("v4.1-flash")
        || norm.contains("v4.1flash")
        || norm.contains("v41-flash")
    {
        Some(TokenizerProfile::DeepseekV41Flash1017)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenAuditStatus {
    VerifiedOk,
    TamperSuspected,
    CacheAnomaly,
    UsageMissing,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenAuditRecord {
    pub timestamp: String,
    pub model_turn_id: String,
    pub logical_model: String,
    pub actual_model: String,
    pub tokenizer_profile: String,
    pub local_prompt_tokens: u32,
    pub local_completion_tokens: u32,
    pub local_visible_tokens: u32,
    pub local_reasoning_tokens: u32,
    pub local_tool_call_tokens: u32,
    pub local_cache_lcp_tokens: u32,
    pub upstream_prompt_tokens: u32,
    pub upstream_completion_tokens: u32,
    pub upstream_reasoning_tokens: Option<u32>,
    pub upstream_cache_read_tokens: Option<u32>,
    pub prompt_diff: i64,
    pub completion_diff: i64,
    pub cache_vs_lcp_diff: Option<i64>,
    pub status: TokenAuditStatus,
    pub anomalies: Vec<String>,
}

struct DeepseekV41Runtime {
    tokenizer: PromptTokenizer,
    encoding: DeepseekV41Encoding,
}

static DEEPSEEK_V41_RUNTIME: OnceLock<Result<DeepseekV41Runtime, String>> = OnceLock::new();

fn deepseek_v41_runtime() -> Result<&'static DeepseekV41Runtime, &'static str> {
    let res = DEEPSEEK_V41_RUNTIME.get_or_init(|| {
        let tokenizer = Tokenizer::from_bytes(DEEPSEEK_V41_TOKENIZER_JSON)
            .map_err(|e| format!("failed to load bundled DeepSeek V4.1 tokenizer: {e}"))?;
        let prompt_tok = PromptTokenizer::new(&tokenizer);
        let encoding = DeepseekV41Encoding::new().with_tokenizer(prompt_tok.clone());
        Ok(DeepseekV41Runtime {
            tokenizer: prompt_tok,
            encoding,
        })
    });
    res.as_ref().map_err(|s| s.as_str())
}

pub struct TokenAuditStore {
    records: Mutex<VecDeque<TokenAuditRecord>>,
    prompt_history: Mutex<HashMap<String, VecDeque<Vec<u32>>>>,
}

static GLOBAL_TOKEN_AUDIT: OnceLock<TokenAuditStore> = OnceLock::new();

pub fn global_token_audit() -> &'static TokenAuditStore {
    GLOBAL_TOKEN_AUDIT.get_or_init(TokenAuditStore::new)
}

impl TokenAuditStore {
    pub fn new() -> Self {
        Self {
            records: Mutex::new(VecDeque::with_capacity(MAX_RECENT_RECORDS)),
            prompt_history: Mutex::new(HashMap::new()),
        }
    }

    pub fn recent(&self, limit: usize) -> Vec<TokenAuditRecord> {
        let guard = self.records.lock();
        guard.iter().rev().take(limit).cloned().collect()
    }

    /// Perform real-time local tokenization and compare against upstream reported usage.
    pub fn audit_completed_turn(
        &self,
        model_turn_id: &str,
        provider_id: &str,
        logical_model: &str,
        actual_model: &str,
        request: &AiRequest,
        response: &AiResponse,
    ) -> Option<TokenAuditRecord> {
        let profile = match_profile(actual_model)
            .or_else(|| match_profile(&response.model))
            .or_else(|| match_profile(logical_model))?;

        let record = match profile {
            TokenizerProfile::DeepseekV41Flash1017 => self.audit_deepseek_v41(
                profile,
                model_turn_id,
                provider_id,
                logical_model,
                actual_model,
                request,
                response,
            ),
        };

        let record = match record {
            Ok(rec) => rec,
            Err(err) => {
                tracing::warn!(
                    model_turn_id = %model_turn_id,
                    actual_model = %actual_model,
                    error = %err,
                    "local token audit failed"
                );
                return None;
            }
        };

        if record.status == TokenAuditStatus::VerifiedOk {
            tracing::info!(
                target: "stravia_token_audit",
                model_turn_id = %record.model_turn_id,
                model = %record.actual_model,
                local_prompt = record.local_prompt_tokens,
                upstream_prompt = record.upstream_prompt_tokens,
                prompt_diff = record.prompt_diff,
                local_completion = record.local_completion_tokens,
                upstream_completion = record.upstream_completion_tokens,
                completion_diff = record.completion_diff,
                local_cache_lcp = record.local_cache_lcp_tokens,
                upstream_cache_read = ?record.upstream_cache_read_tokens,
                status = ?record.status,
                "token audit verified OK"
            );
        } else {
            tracing::warn!(
                target: "stravia_token_audit",
                model_turn_id = %record.model_turn_id,
                model = %record.actual_model,
                local_prompt = record.local_prompt_tokens,
                upstream_prompt = record.upstream_prompt_tokens,
                prompt_diff = record.prompt_diff,
                local_completion = record.local_completion_tokens,
                upstream_completion = record.upstream_completion_tokens,
                completion_diff = record.completion_diff,
                local_cache_lcp = record.local_cache_lcp_tokens,
                upstream_cache_read = ?record.upstream_cache_read_tokens,
                status = ?record.status,
                anomalies = ?record.anomalies,
                "token audit anomaly detected"
            );
        }

        let mut records = self.records.lock();
        if records.len() >= MAX_RECENT_RECORDS {
            records.pop_front();
        }
        records.push_back(record.clone());
        Some(record)
    }

    fn audit_deepseek_v41(
        &self,
        profile: TokenizerProfile,
        model_turn_id: &str,
        provider_id: &str,
        logical_model: &str,
        actual_model: &str,
        request: &AiRequest,
        response: &AiResponse,
    ) -> Result<TokenAuditRecord, String> {
        let rt = deepseek_v41_runtime().map_err(str::to_owned)?;
        let (visible_text, reasoning_text, tool_call_text) = extract_response_texts(response);
        let response_has_reasoning = !reasoning_text.is_empty()
            || response.usage.reasoning_tokens.unwrap_or(0) > 0;
        let conversation = convert_request_to_deepseek_v41(request, response_has_reasoning);
        let input_ids = rt
            .encoding
            .encode(&conversation)
            .map_err(|e| format!("deepseek v4.1 input encode error: {e}"))?;
        let local_prompt_tokens = input_ids.len() as u32;

        // Compute longest common prefix against recent requests for the same model, aligned to 64-token blocks.
        let history_key = format!("{}::{}", provider_id.to_ascii_lowercase(), actual_model.to_ascii_lowercase());
        let local_cache_lcp_tokens = {
            let mut hist_map = self.prompt_history.lock();
            let queue = hist_map.entry(history_key).or_default();
            let max_lcp = queue
                .iter()
                .map(|prev| common_prefix_len(prev, &input_ids))
                .max()
                .unwrap_or(0);
            if queue.len() >= MAX_HISTORY_PER_MODEL {
                queue.pop_front();
            }
            queue.push_back(input_ids);
            ((max_lcp / DEEPSEEK_CACHE_BLOCK_TOKENS) * DEEPSEEK_CACHE_BLOCK_TOKENS) as u32
        };

        // Tokenize assistant output (visible text + reasoning + tool calls).
        let local_visible_tokens = count_plain_tokens(&rt.tokenizer, &visible_text)?;
        let local_reasoning_tokens = count_plain_tokens(&rt.tokenizer, &reasoning_text)?;
        let local_tool_call_tokens = count_plain_tokens(&rt.tokenizer, &tool_call_text)?;
        let local_completion_tokens = local_visible_tokens
            .saturating_add(local_reasoning_tokens)
            .saturating_add(local_tool_call_tokens);

        let upstream_prompt_tokens = response.usage.prompt_tokens;
        let upstream_completion_tokens = response.usage.completion_tokens;
        let upstream_reasoning_tokens = response.usage.reasoning_tokens;
        let upstream_cache_read_tokens = response.usage.cache_read_tokens;

        let prompt_diff = upstream_prompt_tokens as i64 - local_prompt_tokens as i64;
        let completion_diff = upstream_completion_tokens as i64 - local_completion_tokens as i64;
        let cache_vs_lcp_diff =
            upstream_cache_read_tokens.map(|c| c as i64 - local_cache_lcp_tokens as i64);

        let mut anomalies = Vec::new();
        let mut tamper = false;
        let mut cache_anom = false;
        let usage_missing = upstream_prompt_tokens == 0 && upstream_completion_tokens == 0;

        if usage_missing {
            anomalies.push("UPSTREAM_USAGE_MISSING(upstream_prompt=0,upstream_completion=0)".into());
        } else {
            // Tolerance: max(10 tokens, 5% of local count) for prompt; max(8 tokens, 5% of local count) for completion.
            let prompt_tol = std::cmp::max(10_i64, ((local_prompt_tokens as f64) * 0.05).ceil() as i64);
            let completion_tol =
                std::cmp::max(8_i64, ((local_completion_tokens as f64) * 0.05).ceil() as i64);

            if prompt_diff.abs() > prompt_tol {
                tamper = true;
                anomalies.push(format!(
                    "PROMPT_COUNT_MISMATCH(local={local_prompt_tokens},upstream={upstream_prompt_tokens},diff={prompt_diff:+})"
                ));
            }

            if completion_diff.abs() > completion_tol {
                tamper = true;
                anomalies.push(format!(
                    "COMPLETION_COUNT_MISMATCH(local={local_completion_tokens},upstream={upstream_completion_tokens},diff={completion_diff:+})"
                ));
            }

            if let Some(cache_read) = upstream_cache_read_tokens {
                if cache_read > upstream_prompt_tokens {
                    tamper = true;
                    anomalies.push(format!(
                        "CACHE_EXCEEDS_PROMPT(cache_read={cache_read},upstream_prompt={upstream_prompt_tokens})"
                    ));
                } else if cache_read > local_cache_lcp_tokens.saturating_add(64) {
                    cache_anom = true;
                    anomalies.push(format!(
                        "CACHE_EXCEEDS_LOCAL_LCP(cache_read={cache_read},local_lcp={local_cache_lcp_tokens})"
                    ));
                } else if local_cache_lcp_tokens >= 64 && cache_read == 0 {
                    cache_anom = true;
                    anomalies.push(format!(
                        "CACHE_SUSPECTED_SWALLOWED(local_lcp={local_cache_lcp_tokens},upstream_cache_read=0)"
                    ));
                }
            }
        }

        let status = if usage_missing {
            TokenAuditStatus::UsageMissing
        } else if tamper {
            TokenAuditStatus::TamperSuspected
        } else if cache_anom {
            TokenAuditStatus::CacheAnomaly
        } else {
            TokenAuditStatus::VerifiedOk
        };

        Ok(TokenAuditRecord {
            timestamp: Utc::now().to_rfc3339(),
            model_turn_id: model_turn_id.to_owned(),
            logical_model: logical_model.to_owned(),
            actual_model: actual_model.to_owned(),
            tokenizer_profile: profile.as_str().to_owned(),
            local_prompt_tokens,
            local_completion_tokens,
            local_visible_tokens,
            local_reasoning_tokens,
            local_tool_call_tokens,
            local_cache_lcp_tokens,
            upstream_prompt_tokens,
            upstream_completion_tokens,
            upstream_reasoning_tokens,
            upstream_cache_read_tokens,
            prompt_diff,
            completion_diff,
            cache_vs_lcp_diff,
            status,
            anomalies,
        })
    }
}

fn count_plain_tokens(tokenizer: &PromptTokenizer, text: &str) -> Result<u32, String> {
    if text.is_empty() {
        return Ok(0);
    }
    let ids = tokenizer.encode_ids(text, &[])?;
    Ok(ids.len() as u32)
}

fn common_prefix_len(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

fn extract_response_texts(response: &AiResponse) -> (String, String, String) {
    let mut visible = String::new();
    let mut reasoning = String::new();
    let mut tool_calls_buf = String::new();

    for item in &response.items {
        let mut saw_tool_use_block = false;
        match &item.content {
            MessageContent::Text(s) => visible.push_str(s),
            MessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        ContentBlock::Text { text, .. } => visible.push_str(text),
                        ContentBlock::Thinking { thinking, .. } => reasoning.push_str(thinking),
                        ContentBlock::Reasoning {
                            summary, content, ..
                        } => {
                            for s in content {
                                reasoning.push_str(s);
                            }
                            if content.is_empty() {
                                for s in summary {
                                    reasoning.push_str(s);
                                }
                            }
                        }
                        ContentBlock::ToolUse { name, input, .. } => {
                            saw_tool_use_block = true;
                            tool_calls_buf.push_str(name);
                            tool_calls_buf.push_str(&input.to_string());
                        }
                        _ => {}
                    }
                }
            }
        }
        if !saw_tool_use_block {
            if let Some(calls) = &item.tool_calls {
                for c in calls {
                    tool_calls_buf.push_str(&c.name);
                    tool_calls_buf.push_str(&c.arguments);
                }
            }
        }
    }

    (visible, reasoning, tool_calls_buf)
}

fn convert_request_to_deepseek_v41(request: &AiRequest, response_has_reasoning: bool) -> Conversation {
    let mut messages = Vec::new();

    if let Some(inst) = &request.instructions {
        if !inst.is_empty() {
            let mut prompt = Prompt::new();
            prompt.push_plain(inst.as_str());
            messages.push(InputMessage::System {
                content: prompt,
                image_sources: Vec::new(),
                tools: None,
            });
        }
    }

    for item in &request.items {
        match item.role {
            Role::System | Role::Developer => {
                let text = flatten_item_text(&item.content);
                let mut prompt = Prompt::new();
                prompt.push_plain(text);
                messages.push(InputMessage::System {
                    content: prompt,
                    image_sources: Vec::new(),
                    tools: None,
                });
            }
            Role::User => match &item.content {
                MessageContent::Text(s) => {
                    let mut prompt = Prompt::new();
                    prompt.push_plain(s.as_str());
                    messages.push(InputMessage::User {
                        content: prompt,
                        image_sources: Vec::new(),
                    });
                }
                MessageContent::Blocks(blocks) => {
                    let mut user_text = String::new();
                    let mut emitted_any = false;
                    for block in blocks {
                        match block {
                            ContentBlock::Text { text, .. } => user_text.push_str(text),
                            ContentBlock::ToolResult {
                                tool_use_id,
                                content,
                                ..
                            }
                            | ContentBlock::ServerToolResult {
                                tool_use_id,
                                content,
                                ..
                            } => {
                                if !user_text.is_empty() {
                                    let mut prompt = Prompt::new();
                                    prompt.push_plain(std::mem::take(&mut user_text));
                                    messages.push(InputMessage::User {
                                        content: prompt,
                                        image_sources: Vec::new(),
                                    });
                                }
                                let tool_text = extract_tool_result_value_text(content);
                                let mut prompt = Prompt::new();
                                prompt.push_plain(tool_text);
                                messages.push(InputMessage::Tool {
                                    content: prompt,
                                    image_sources: Vec::new(),
                                    tool_call_id: Some(tool_use_id.to_string()),
                                });
                                emitted_any = true;
                            }
                            _ => {}
                        }
                    }
                    if !user_text.is_empty() || !emitted_any {
                        let mut prompt = Prompt::new();
                        prompt.push_plain(user_text);
                        messages.push(InputMessage::User {
                            content: prompt,
                            image_sources: Vec::new(),
                        });
                    }
                }
            },
            Role::Assistant => {
                let mut content = String::new();
                let mut reasoning = String::new();
                let mut ds_tool_calls: Vec<DsToolCall> = Vec::new();

                match &item.content {
                    MessageContent::Text(s) => content.push_str(s),
                    MessageContent::Blocks(blocks) => {
                        for block in blocks {
                            match block {
                                ContentBlock::Text { text, .. } => content.push_str(text),
                                ContentBlock::Thinking { thinking, .. } => {
                                    reasoning.push_str(thinking);
                                }
                                ContentBlock::Reasoning {
                                    summary,
                                    content: rc,
                                    ..
                                } => {
                                    for s in rc {
                                        reasoning.push_str(s);
                                    }
                                    if rc.is_empty() {
                                        for s in summary {
                                            reasoning.push_str(s);
                                        }
                                    }
                                }
                                ContentBlock::ToolUse {
                                    id, name, input, ..
                                } => {
                                    ds_tool_calls.push(DsToolCall {
                                        id: id.to_string(),
                                        name: name.clone(),
                                        arguments: input.to_string(),
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if ds_tool_calls.is_empty() {
                    if let Some(calls) = &item.tool_calls {
                        for c in calls {
                            ds_tool_calls.push(DsToolCall {
                                id: c.id.to_string(),
                                name: c.name.clone(),
                                arguments: c.arguments.clone(),
                            });
                        }
                    }
                }

                messages.push(InputMessage::Assistant {
                    content,
                    reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
                    tool_calls: (!ds_tool_calls.is_empty()).then_some(ds_tool_calls),
                    prefix: false,
                });
            }
            Role::Tool => {
                let text = flatten_tool_result_text(&item.content);
                let mut prompt = Prompt::new();
                prompt.push_plain(text);
                messages.push(InputMessage::Tool {
                    content: prompt,
                    image_sources: Vec::new(),
                    tool_call_id: item.tool_call_id.as_ref().map(|id| id.to_string()),
                });
            }
        }
    }

    let tools = request
        .tools
        .as_ref()
        .map(|list| {
            list.iter()
                .map(|t| DsToolDefinition {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters.clone(),
                    strict: t.strict,
                    defer_loading: t.defer_loading.unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();

    let tool_choice = match request.tool_choice.as_ref() {
        Some(IrToolChoice::None) => DsToolChoice::None,
        Some(IrToolChoice::Required | IrToolChoice::Named { .. }) => DsToolChoice::Required,
        _ => DsToolChoice::Auto,
    };

    let (thinking_mode, reasoning_effort) = match request.reasoning.level {
        Some(ThinkingLevel::Off) => (false, None),
        Some(ThinkingLevel::Minimal | ThinkingLevel::Low) => (true, Some(ReasoningEffort::Low)),
        Some(ThinkingLevel::Medium | ThinkingLevel::High) => (true, Some(ReasoningEffort::High)),
        Some(ThinkingLevel::Xhigh) => (true, Some(ReasoningEffort::Xhigh)),
        Some(ThinkingLevel::Max) => (true, Some(ReasoningEffort::Max)),
        None => (response_has_reasoning, None),
    };

    let response_format = match request.response_format.as_ref() {
        Some(IrResponseFormat::JsonObject) => ResponseFormat::JsonObject,
        Some(IrResponseFormat::JsonSchema { schema, .. }) => {
            ResponseFormat::JsonSchema(schema.clone())
        }
        _ => ResponseFormat::Text,
    };

    Conversation {
        messages,
        thinking_mode,
        tools,
        tool_choice,
        reasoning_effort,
        response_format,
    }
}

fn extract_tool_result_value_text(content: &serde_json::Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = content.as_array() {
        let mut combined = String::new();
        let mut found_text = false;
        for elem in arr {
            if let Some(text) = elem.get("text").and_then(|v| v.as_str()) {
                combined.push_str(text);
                found_text = true;
            }
        }
        if found_text {
            return combined;
        }
    }
    content.to_string()
}

fn flatten_item_text(content: &MessageContent) -> String {
    match content {
        MessageContent::Text(s) => s.as_str().to_owned(),
        MessageContent::Blocks(blocks) => {
            let mut out = String::new();
            for block in blocks {
                if let ContentBlock::Text { text, .. } = block {
                    out.push_str(text);
                }
            }
            out
        }
    }
}

fn flatten_tool_result_text(content: &MessageContent) -> String {
    match content {
        MessageContent::Text(s) => s.as_str().to_owned(),
        MessageContent::Blocks(blocks) => {
            let mut out = String::new();
            for block in blocks {
                match block {
                    ContentBlock::Text { text, .. } => out.push_str(text),
                    ContentBlock::ToolResult { content, .. }
                    | ContentBlock::ServerToolResult { content, .. } => {
                        out.push_str(&extract_tool_result_value_text(content));
                    }
                    _ => {}
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use super::*;
    use stravia_runtime_contract::protocol::ir::{AiItem, Usage};

    #[test]
    fn matches_deepseek_v41_flash_variants() {
        assert_eq!(
            match_profile("deepseek-flash"),
            Some(TokenizerProfile::DeepseekV41Flash1017)
        );
        assert_eq!(
            match_profile("deepseek-v4.1-flash-1017"),
            Some(TokenizerProfile::DeepseekV41Flash1017)
        );
        assert_eq!(
            match_profile("deepseek/deepseek-v4.1-flash-1017"),
            Some(TokenizerProfile::DeepseekV41Flash1017)
        );
        assert_eq!(match_profile("gpt-4o"), None);
    }

    #[test]
    fn detects_verified_ok_vs_tampered_usage() {
        let store = TokenAuditStore::new();
        let mut req = AiRequest::default();
        req.model = "deepseek-v4.1-flash-1017".into();
        req.items.push(AiItem {
            role: Role::User,
            content: MessageContent::Text(Arc::new(
                "Hello DeepSeek V4.1 Flash 1017, please verify my token count.".into(),
            )),
            tool_calls: None,
            tool_call_id: None,
            meta: None,
        });

        let mut resp_ok = AiResponse::new("resp-1", "deepseek-v4.1-flash-1017");
        resp_ok.items.push(AiItem {
            role: Role::Assistant,
            content: MessageContent::Text(Arc::new(
                "This is a fixed mock response from the local test provider.".into(),
            )),
            tool_calls: None,
            tool_call_id: None,
            meta: None,
        });

        // First call with tampered usage (10x inflated)
        resp_ok.usage = Usage {
            prompt_tokens: 500,
            completion_tokens: 200,
            total_tokens: 700,
            ..Usage::default()
        };
        let tampered = store
            .audit_completed_turn("turn-1", "prov-a", "deepseek-v4.1-flash-1017", "deepseek-v4.1-flash-1017", &req, &resp_ok)
            .expect("should audit deepseek v4.1");
        assert_eq!(tampered.status, TokenAuditStatus::TamperSuspected);
        assert!(tampered.anomalies.iter().any(|a| a.contains("PROMPT_COUNT_MISMATCH")));
        assert!(tampered.anomalies.iter().any(|a| a.contains("COMPLETION_COUNT_MISMATCH")));

        // Second call with exact matching usage
        resp_ok.usage = Usage {
            prompt_tokens: tampered.local_prompt_tokens,
            completion_tokens: tampered.local_completion_tokens,
            total_tokens: tampered.local_prompt_tokens + tampered.local_completion_tokens,
            ..Usage::default()
        };
        let ok = store
            .audit_completed_turn("turn-2", "prov-a", "deepseek-v4.1-flash-1017", "deepseek-v4.1-flash-1017", &req, &resp_ok)
            .expect("should audit deepseek v4.1");
        assert_eq!(ok.status, TokenAuditStatus::VerifiedOk);
        assert_eq!(ok.prompt_diff, 0);
        assert_eq!(ok.completion_diff, 0);
    }

    #[test]
    fn counts_anthropic_user_tool_result_and_handles_missing_usage_and_provider_isolation() {
        let store = TokenAuditStore::new();
        let mut req = AiRequest::default();
        req.model = "deepseek-flash".into();
        let long_tool_output = "tool output line with enough tokens to matter ".repeat(20);
        req.items.push(AiItem {
            role: Role::User,
            content: MessageContent::Blocks(vec![
                ContentBlock::ToolResult {
                    tool_use_id: "call_1".into(),
                    content: serde_json::Value::String(long_tool_output),
                    content_kind: None,
                    is_error: false,
                    cache_control: None,
                },
                ContentBlock::Text {
                    text: std::sync::Arc::new("Summarize the tool result.".into()),
                    cache_control: None,
                },
            ]),
            tool_calls: None,
            tool_call_id: None,
            meta: None,
        });

        let mut resp = AiResponse::new("resp-missing", "deepseek-flash");
        resp.items.push(AiItem {
            role: Role::Assistant,
            content: MessageContent::Text(std::sync::Arc::new("Done.".into())),
            tool_calls: None,
            tool_call_id: None,
            meta: None,
        });
        // Zero usage -> UsageMissing, NOT TamperSuspected
        resp.usage = Usage::default();
        let rec_a = store
            .audit_completed_turn("t1", "prov-a", "deepseek-flash", "deepseek-flash", &req, &resp)
            .expect("should audit");
        assert_eq!(rec_a.status, TokenAuditStatus::UsageMissing);
        assert!(rec_a.local_prompt_tokens > 100, "ToolResult must be counted");

        // Same prompt on prov-b should have local_cache_lcp_tokens == 0 (isolated from prov-a)
        resp.usage = Usage {
            prompt_tokens: rec_a.local_prompt_tokens,
            completion_tokens: rec_a.local_completion_tokens,
            cache_read_tokens: Some(0),
            ..Usage::default()
        };
        let rec_b = store
            .audit_completed_turn("t2", "prov-b", "deepseek-flash", "deepseek-flash", &req, &resp)
            .expect("should audit");
        assert_eq!(rec_b.local_cache_lcp_tokens, 0);
        assert_eq!(rec_b.status, TokenAuditStatus::VerifiedOk);
    }
}
