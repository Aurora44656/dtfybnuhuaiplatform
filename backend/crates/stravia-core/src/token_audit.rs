use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::Utc;
use deepseek_recipe_core::conversation::{Conversation, ReasoningEffort, ResponseFormat};
use deepseek_recipe_core::messages::{InputMessage, ToolCall as DsToolCall};
use deepseek_recipe_core::prompt::Prompt;
use deepseek_recipe_core::tools::{ToolChoice as DsToolChoice, ToolDefinition as DsToolDefinition};
use deepseek_recipe_encoding::dsv41::DeepseekV41Encoding;
use deepseek_recipe_encoding::{PromptEncoding, PromptTokenizer, TokenizerEncoder};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stravia_runtime_contract::protocol::ir::{
    AiRequest, AiResponse, ContentBlock, MessageContent, ResponseFormat as IrResponseFormat, Role,
    ToolChoice as IrToolChoice,
};
use stravia_runtime_contract::thinking::ThinkingLevel;
use tokenizers::Tokenizer;

const DEEPSEEK_V41_TOKENIZER_JSON: &[u8] = include_bytes!("../assets/deepseek-v41-tokenizer.json");
const DEEPSEEK_CACHE_BLOCK_TOKENS: usize = 64;
const ESTIMATED_BYTES_PER_BLOCK_ENTRY: u64 = 64;
const ESTIMATED_BYTES_PER_RECORD: u64 = 640;

pub const TOKEN_AUDIT_CONFIG_KEY: &str = "token_audit_config";
pub const BG_CATALOG_REFRESH_KEY: &str = "bg_catalog_auto_refresh_enabled";
pub const BG_MARKETPLACE_REFRESH_KEY: &str = "bg_marketplace_auto_refresh_enabled";
pub const BG_PROVIDER_SYNC_KEY: &str = "bg_provider_auto_sync_enabled";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenAuditStorageMode {
    MemoryOnly,
    FlushOnExit,
    Persistent,
}

impl Default for TokenAuditStorageMode {
    fn default() -> Self {
        Self::FlushOnExit
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenAuditConfig {
    pub storage_mode: TokenAuditStorageMode,
    pub unlimited_memory: bool,
    pub max_memory_mb: u32,
    pub enable_ttl: bool,
    pub ttl_minutes: u64,
    pub unlimited_records: bool,
    pub max_records: usize,
}

impl Default for TokenAuditConfig {
    fn default() -> Self {
        Self {
            storage_mode: TokenAuditStorageMode::FlushOnExit,
            unlimited_memory: false,
            max_memory_mb: 2048,
            enable_ttl: true,
            ttl_minutes: 360,
            unlimited_records: false,
            max_records: 2000,
        }
    }
}

impl TokenAuditConfig {
    pub fn normalized(mut self) -> Self {
        if self.max_memory_mb < 16 {
            self.max_memory_mb = 16;
        }
        if self.ttl_minutes < 1 {
            self.ttl_minutes = 1;
        }
        if self.max_records < 10 {
            self.max_records = 10;
        }
        self
    }

    pub fn from_setting(raw: Option<&str>) -> Self {
        raw.and_then(|s| serde_json::from_str::<Self>(s).ok())
            .unwrap_or_default()
            .normalized()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenAuditStats {
    pub storage_mode: TokenAuditStorageMode,
    pub record_count: usize,
    pub block_count: usize,
    pub estimated_memory_bytes: u64,
    pub last_flushed_at: Option<String>,
    pub snapshot_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenAuditStatus {
    VerifiedOk,
    TamperSuspected,
    CacheAnomaly,
    UsageMissing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Serialize, Deserialize)]
struct PersistedSnapshot {
    version: u32,
    saved_at: String,
    records: Vec<TokenAuditRecord>,
    /// Keyed by `provider_id::actual_model` -> list of `(hex_u128, last_seen_unix_secs)`.
    block_hashes: HashMap<String, Vec<(String, i64)>>,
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

struct AuditInner {
    config: TokenAuditConfig,
    snapshot_path: Option<PathBuf>,
    last_flushed_at: Option<String>,
    records: VecDeque<TokenAuditRecord>,
    /// Keyed by `provider_id::actual_model` -> `HashMap<chained_128bit_block_hash, last_seen_unix_secs>`.
    block_hashes: HashMap<String, HashMap<u128, i64>>,
}

impl AuditInner {
    fn new() -> Self {
        Self {
            config: TokenAuditConfig::default(),
            snapshot_path: None,
            last_flushed_at: None,
            records: VecDeque::with_capacity(256),
            block_hashes: HashMap::new(),
        }
    }

    fn total_blocks(&self) -> usize {
        self.block_hashes.values().map(HashMap::len).sum()
    }

    fn estimated_memory_bytes(&self) -> u64 {
        (self.total_blocks() as u64)
            .saturating_mul(ESTIMATED_BYTES_PER_BLOCK_ENTRY)
            .saturating_add((self.records.len() as u64).saturating_mul(ESTIMATED_BYTES_PER_RECORD))
    }

    fn stats(&self) -> TokenAuditStats {
        let snapshot_exists = self
            .snapshot_path
            .as_ref()
            .is_some_and(|path| path.exists());
        TokenAuditStats {
            storage_mode: self.config.storage_mode,
            record_count: self.records.len(),
            block_count: self.total_blocks(),
            estimated_memory_bytes: self.estimated_memory_bytes(),
            last_flushed_at: self.last_flushed_at.clone(),
            snapshot_exists,
        }
    }

    fn enforce_limits(&mut self, now_secs: i64) {
        // 1. TTL expiry for cached block hashes
        if self.config.enable_ttl {
            let ttl_secs = (self.config.ttl_minutes.saturating_mul(60)) as i64;
            let cutoff = now_secs.saturating_sub(ttl_secs);
            for map in self.block_hashes.values_mut() {
                map.retain(|_, &mut ts| ts >= cutoff);
            }
            self.block_hashes.retain(|_, map| !map.is_empty());
        }

        // 2. Record count cap
        if !self.config.unlimited_records {
            let cap = self.config.max_records.max(1);
            while self.records.len() > cap {
                self.records.pop_front();
            }
        }

        // 3. Total memory cap (evict oldest block hashes first, then oldest records)
        if !self.config.unlimited_memory {
            let max_bytes = (self.config.max_memory_mb as u64).saturating_mul(1024 * 1024);
            if self.estimated_memory_bytes() > max_bytes {
                let over_bytes = self.estimated_memory_bytes().saturating_sub(max_bytes);
                let blocks_to_evict =
                    ((over_bytes / ESTIMATED_BYTES_PER_BLOCK_ENTRY) as usize).saturating_add(1024);
                let total_blocks = self.total_blocks();
                if blocks_to_evict >= total_blocks {
                    self.block_hashes.clear();
                } else if blocks_to_evict > 0 {
                    // Collect (ts, bucket_key_idx, hash) and evict oldest entries.
                    let keys: Vec<String> = self.block_hashes.keys().cloned().collect();
                    let mut all_entries: Vec<(i64, usize, u128)> =
                        Vec::with_capacity(total_blocks);
                    for (idx, k) in keys.iter().enumerate() {
                        if let Some(map) = self.block_hashes.get(k) {
                            for (&h, &ts) in map {
                                all_entries.push((ts, idx, h));
                            }
                        }
                    }
                    all_entries.select_nth_unstable_by_key(blocks_to_evict, |e| e.0);
                    for &(_, idx, h) in &all_entries[..blocks_to_evict] {
                        if let Some(map) = self.block_hashes.get_mut(&keys[idx]) {
                            map.remove(&h);
                        }
                    }
                    self.block_hashes.retain(|_, map| !map.is_empty());
                }

                while self.estimated_memory_bytes() > max_bytes && !self.records.is_empty() {
                    self.records.pop_front();
                }
            }
        }
    }

    fn build_snapshot(&self) -> Option<(PathBuf, PersistedSnapshot)> {
        let path = self.snapshot_path.clone()?;
        let saved_at = Utc::now().to_rfc3339();
        let mut block_hashes = HashMap::with_capacity(self.block_hashes.len());
        for (k, map) in &self.block_hashes {
            let entries = map
                .iter()
                .map(|(&h, &ts)| (format!("{h:032x}"), ts))
                .collect();
            block_hashes.insert(k.clone(), entries);
        }
        Some((
            path,
            PersistedSnapshot {
                version: 1,
                saved_at,
                records: self.records.iter().cloned().collect(),
                block_hashes,
            },
        ))
    }
}

pub struct TokenAuditStore {
    inner: Mutex<AuditInner>,
}

static GLOBAL_TOKEN_AUDIT: OnceLock<TokenAuditStore> = OnceLock::new();

pub fn global_token_audit() -> &'static TokenAuditStore {
    GLOBAL_TOKEN_AUDIT.get_or_init(TokenAuditStore::new)
}

impl TokenAuditStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(AuditInner::new()),
        }
    }

    /// Initialize persistence path and load any existing snapshot if storage mode is not `MemoryOnly`.
    pub fn init_storage(&self, data_dir: &Path, config: TokenAuditConfig) {
        let config = config.normalized();
        let snapshot_path = data_dir.join("state").join("token-audit-snapshot.json");
        let loaded = if config.storage_mode != TokenAuditStorageMode::MemoryOnly
            && snapshot_path.exists()
        {
            match fs::read(&snapshot_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<PersistedSnapshot>(&bytes).ok())
            {
                Some(snap) => Some(snap),
                None => {
                    tracing::warn!(
                        path = %snapshot_path.display(),
                        "failed to read token audit snapshot; starting fresh"
                    );
                    None
                }
            }
        } else {
            None
        };

        let mut inner = self.inner.lock();
        inner.config = config;
        inner.snapshot_path = Some(snapshot_path);
        if let Some(snap) = loaded {
            inner.last_flushed_at = Some(snap.saved_at);
            inner.records = VecDeque::from(snap.records);
            inner.block_hashes.clear();
            for (k, entries) in snap.block_hashes {
                let mut map = HashMap::with_capacity(entries.len());
                for (hex_h, ts) in entries {
                    if let Ok(h) = u128::from_str_radix(&hex_h, 16) {
                        map.insert(h, ts);
                    }
                }
                if !map.is_empty() {
                    inner.block_hashes.insert(k, map);
                }
            }
            inner.enforce_limits(Utc::now().timestamp());
        }
    }

    pub fn config(&self) -> TokenAuditConfig {
        self.inner.lock().config.clone()
    }

    pub fn update_config(&self, config: TokenAuditConfig) -> TokenAuditConfig {
        let normalized = config.normalized();
        let should_flush = normalized.storage_mode == TokenAuditStorageMode::Persistent;
        {
            let mut inner = self.inner.lock();
            inner.config = normalized.clone();
            inner.enforce_limits(Utc::now().timestamp());
        }
        if should_flush {
            let _ = self.flush_now();
        }
        normalized
    }

    pub fn stats(&self) -> TokenAuditStats {
        let mut inner = self.inner.lock();
        inner.enforce_limits(Utc::now().timestamp());
        inner.stats()
    }

    pub fn recent(&self, limit: usize) -> Vec<TokenAuditRecord> {
        let inner = self.inner.lock();
        inner.records.iter().rev().take(limit).cloned().collect()
    }

    pub fn flush_now(&self) -> Result<TokenAuditStats, String> {
        let Some((path, snapshot)) = ({
            let mut inner = self.inner.lock();
            inner.enforce_limits(Utc::now().timestamp());
            inner.build_snapshot()
        }) else {
            return Err("snapshot path is not initialized".into());
        };

        let saved_at = snapshot.saved_at.clone();
        write_snapshot_atomic(&path, &snapshot)?;

        let mut inner = self.inner.lock();
        inner.last_flushed_at = Some(saved_at);
        Ok(inner.stats())
    }

    pub fn flush_on_shutdown(&self) {
        let mode = self.inner.lock().config.storage_mode;
        if mode == TokenAuditStorageMode::MemoryOnly {
            return;
        }
        if let Err(err) = self.flush_now() {
            tracing::warn!(error = %err, "failed to flush token audit snapshot on shutdown");
        }
    }

    pub fn clear_all(&self) -> Result<TokenAuditStats, String> {
        let path_to_remove = {
            let mut inner = self.inner.lock();
            inner.records.clear();
            inner.block_hashes.clear();
            inner.last_flushed_at = None;
            inner.snapshot_path.clone()
        };
        if let Some(path) = path_to_remove {
            if path.exists() {
                fs::remove_file(&path)
                    .map_err(|e| format!("failed to remove token audit snapshot: {e}"))?;
            }
        }
        Ok(self.stats())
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

        let should_flush_now = {
            let mut inner = self.inner.lock();
            inner.records.push_back(record.clone());
            inner.enforce_limits(Utc::now().timestamp());
            inner.config.storage_mode == TokenAuditStorageMode::Persistent
        };
        if should_flush_now {
            let _ = self.flush_now();
        }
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
        let response_has_reasoning =
            !reasoning_text.is_empty() || response.usage.reasoning_tokens.unwrap_or(0) > 0;
        let conversation = convert_request_to_deepseek_v41(request, response_has_reasoning);
        let input_ids = rt
            .encoding
            .encode(&conversation)
            .map_err(|e| format!("deepseek v4.1 input encode error: {e}"))?;
        let local_prompt_tokens = input_ids.len() as u32;

        // Compute 64-token 128-bit chained prefix block hashes and look up matched blocks in O(blocks).
        let block_hashes = compute_chained_block_hashes(&input_ids);
        let history_key = format!(
            "{}::{}",
            provider_id.to_ascii_lowercase(),
            actual_model.to_ascii_lowercase()
        );
        let now_secs = Utc::now().timestamp();
        let local_cache_lcp_tokens = {
            let mut inner = self.inner.lock();
            let enable_ttl = inner.config.enable_ttl;
            let ttl_secs = (inner.config.ttl_minutes.saturating_mul(60)) as i64;
            let cutoff = now_secs.saturating_sub(ttl_secs);

            let bucket = inner.block_hashes.entry(history_key).or_default();
            let mut matched_blocks = 0usize;
            for &h in &block_hashes {
                let hit = bucket
                    .get(&h)
                    .is_some_and(|&ts| !enable_ttl || ts >= cutoff);
                if hit {
                    matched_blocks += 1;
                } else {
                    break;
                }
            }
            for h in block_hashes {
                bucket.insert(h, now_secs);
            }
            (matched_blocks * DEEPSEEK_CACHE_BLOCK_TOKENS) as u32
        };

        // Tokenize assistant output breakdown + exact DeepSeek V4.1 completion tokens (including DSML & special tokens).
        let local_visible_tokens = count_plain_tokens(&rt.tokenizer, &visible_text)?;
        let local_reasoning_tokens = count_plain_tokens(&rt.tokenizer, &reasoning_text)?;
        let local_tool_call_tokens = count_plain_tokens(&rt.tokenizer, &tool_call_text)?;
        let response_tool_calls = extract_response_ds_tool_calls(response);
        let local_completion_tokens = count_deepseek_v41_completion_tokens(
            &rt.encoding,
            conversation.thinking_mode,
            &visible_text,
            &reasoning_text,
            &response_tool_calls,
        )
        .unwrap_or_else(|_| {
            local_visible_tokens
                .saturating_add(local_reasoning_tokens)
                .saturating_add(local_tool_call_tokens)
        });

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
            let prompt_tol =
                std::cmp::max(10_i64, ((local_prompt_tokens as f64) * 0.05).ceil() as i64);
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
                let prompt_offset = prompt_diff.max(0) as u32;
                let cache_margin = std::cmp::max(
                    128_u32,
                    ((local_cache_lcp_tokens as f64) * 0.02).ceil() as u32,
                );
                let cache_upper_bound = local_cache_lcp_tokens
                    .saturating_add(prompt_offset)
                    .saturating_add(cache_margin);

                if cache_read > upstream_prompt_tokens {
                    tamper = true;
                    anomalies.push(format!(
                        "CACHE_EXCEEDS_PROMPT(cache_read={cache_read},upstream_prompt={upstream_prompt_tokens})"
                    ));
                } else if cache_read > cache_upper_bound {
                    cache_anom = true;
                    anomalies.push(format!(
                        "CACHE_EXCEEDS_LOCAL_LCP(cache_read={cache_read},local_lcp={local_cache_lcp_tokens},bound={cache_upper_bound})"
                    ));
                } else if local_cache_lcp_tokens >= 128 && cache_read == 0 {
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

fn write_snapshot_atomic(path: &Path, snapshot: &PersistedSnapshot) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create token audit state dir: {e}"))?;
    }
    let bytes = serde_json::to_vec(snapshot)
        .map_err(|e| format!("failed to serialize token audit snapshot: {e}"))?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, &bytes)
        .map_err(|e| format!("failed to write token audit temp snapshot: {e}"))?;
    fs::rename(&tmp_path, path)
        .map_err(|e| format!("failed to commit token audit snapshot: {e}"))?;
    Ok(())
}

fn compute_chained_block_hashes(ids: &[u32]) -> Vec<u128> {
    let blocks = ids.len() / DEEPSEEK_CACHE_BLOCK_TOKENS;
    let mut out = Vec::with_capacity(blocks);
    let mut prev: u128 = 0;
    for chunk in ids.chunks_exact(DEEPSEEK_CACHE_BLOCK_TOKENS) {
        let mut hasher = Sha256::new();
        hasher.update(prev.to_le_bytes());
        for &tok in chunk {
            hasher.update(tok.to_le_bytes());
        }
        let digest = hasher.finalize();
        let mut head = [0u8; 16];
        head.copy_from_slice(&digest[..16]);
        prev = u128::from_le_bytes(head);
        out.push(prev);
    }
    out
}

fn count_plain_tokens(tokenizer: &PromptTokenizer, text: &str) -> Result<u32, String> {
    if text.is_empty() {
        return Ok(0);
    }
    let ids = tokenizer.encode_ids(text, &[])?;
    Ok(ids.len() as u32)
}

fn extract_response_ds_tool_calls(response: &AiResponse) -> Vec<DsToolCall> {
    let mut out = Vec::new();
    for item in &response.items {
        let mut saw_tool_use_block = false;
        if let MessageContent::Blocks(blocks) = &item.content {
            for block in blocks {
                if let ContentBlock::ToolUse {
                    id, name, input, ..
                } = block
                {
                    saw_tool_use_block = true;
                    out.push(DsToolCall {
                        id: id.to_string(),
                        name: name.clone(),
                        arguments: input.to_string(),
                    });
                }
            }
        }
        if !saw_tool_use_block {
            if let Some(calls) = &item.tool_calls {
                for c in calls {
                    out.push(DsToolCall {
                        id: c.id.to_string(),
                        name: c.name.clone(),
                        arguments: c.arguments.clone(),
                    });
                }
            }
        }
    }
    out
}

fn count_deepseek_v41_completion_tokens(
    encoding: &DeepseekV41Encoding,
    thinking_mode: bool,
    visible_text: &str,
    reasoning_text: &str,
    tool_calls: &[DsToolCall],
) -> Result<u32, String> {
    if visible_text.is_empty() && reasoning_text.is_empty() && tool_calls.is_empty() {
        return Ok(0);
    }
    let effective_thinking = thinking_mode || !reasoning_text.is_empty();
    let mut user_prompt = Prompt::new();
    user_prompt.push_plain("x");

    let base_conv = Conversation {
        messages: vec![InputMessage::User {
            content: user_prompt.clone(),
            image_sources: Vec::new(),
        }],
        thinking_mode: effective_thinking,
        tools: Vec::new(),
        tool_choice: DsToolChoice::Auto,
        reasoning_effort: None,
        response_format: ResponseFormat::Text,
    };
    let with_resp_conv = Conversation {
        messages: vec![
            InputMessage::User {
                content: user_prompt,
                image_sources: Vec::new(),
            },
            InputMessage::Assistant {
                content: visible_text.to_owned(),
                reasoning_content: (!reasoning_text.is_empty()).then(|| reasoning_text.to_owned()),
                tool_calls: (!tool_calls.is_empty()).then(|| tool_calls.to_vec()),
                prefix: true,
            },
        ],
        thinking_mode: effective_thinking,
        tools: Vec::new(),
        tool_choice: DsToolChoice::Auto,
        reasoning_effort: None,
        response_format: ResponseFormat::Text,
    };

    let base_ids = encoding
        .encode(&base_conv)
        .map_err(|e| format!("completion base encode error: {e}"))?;
    let full_ids = encoding
        .encode(&with_resp_conv)
        .map_err(|e| format!("completion full encode error: {e}"))?;
    let raw_delta = full_ids.len().saturating_sub(base_ids.len());
    let extra_specials =
        1usize + usize::from(effective_thinking && visible_text.is_empty() && tool_calls.is_empty());
    Ok(raw_delta.saturating_add(extra_specials) as u32)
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

fn convert_request_to_deepseek_v41(
    request: &AiRequest,
    response_has_reasoning: bool,
) -> Conversation {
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
