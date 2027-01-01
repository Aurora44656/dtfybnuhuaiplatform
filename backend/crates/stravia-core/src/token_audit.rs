use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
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
use tiktoken_rs::CoreBPE;
use tokenizers::Tokenizer;

const DEEPSEEK_V41_TOKENIZER_JSON: &[u8] = include_bytes!("../assets/deepseek-v41-tokenizer.json");
const ESTIMATED_BYTES_PER_BLOCK_ENTRY: u64 = 64;
const ESTIMATED_BYTES_PER_RECORD: u64 = 768;

pub const TOKEN_AUDIT_CONFIG_KEY: &str = "token_audit_config";
const PERSISTENT_FLUSH_MIN_INTERVAL: Duration = Duration::from_secs(5);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenizerSelection {
    AutoBest,
    DeepseekV41,
    O200kBase,
    Cl100kBase,
    Disabled,
}

impl Default for TokenizerSelection {
    fn default() -> Self {
        Self::AutoBest
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConcreteTokenizer {
    DeepseekV41,
    O200kBase,
    Cl100kBase,
}

impl ConcreteTokenizer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeepseekV41 => "deepseek_v41",
            Self::O200kBase => "o200k_base",
            Self::Cl100kBase => "cl100k_base",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::DeepseekV41 => "DeepSeek V4.1",
            Self::O200kBase => "o200k_base",
            Self::Cl100kBase => "cl100k_base",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelAuditRule {
    pub pattern: String,
    pub tokenizer: TokenizerSelection,
    pub exact_mode: bool,
    pub prompt_tol_min_tokens: Option<i64>,
    pub prompt_tol_percent: Option<f64>,
    pub completion_tol_min_tokens: Option<i64>,
    pub completion_tol_percent: Option<f64>,
    pub cache_block_size: Option<u32>,
    pub cache_min_threshold: Option<u32>,
    pub cache_margin_min_tokens: Option<u32>,
    pub cache_margin_percent: Option<f64>,
    pub deduct_hidden_reasoning: Option<bool>,
}

impl Default for ModelAuditRule {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            tokenizer: TokenizerSelection::AutoBest,
            exact_mode: false,
            prompt_tol_min_tokens: None,
            prompt_tol_percent: None,
            completion_tol_min_tokens: None,
            completion_tol_percent: None,
            cache_block_size: None,
            cache_min_threshold: None,
            cache_margin_min_tokens: None,
            cache_margin_percent: None,
            deduct_hidden_reasoning: None,
        }
    }
}

pub fn default_model_rules() -> Vec<ModelAuditRule> {
    vec![
        ModelAuditRule {
            pattern: "deepseek-flash,v4.1-flash,v41-flash".into(),
            tokenizer: TokenizerSelection::DeepseekV41,
            exact_mode: true,
            prompt_tol_min_tokens: Some(10),
            prompt_tol_percent: Some(5.0),
            completion_tol_min_tokens: Some(8),
            completion_tol_percent: Some(5.0),
            cache_block_size: Some(64),
            cache_min_threshold: Some(128),
            cache_margin_min_tokens: Some(128),
            cache_margin_percent: Some(2.0),
            deduct_hidden_reasoning: Some(false),
        },
        ModelAuditRule {
            pattern: "gpt-6,gpt-6.2-sol,gpt-6.2-astra,gpt-6.1-terra,gpt-6-luna".into(),
            tokenizer: TokenizerSelection::AutoBest,
            exact_mode: false,
            prompt_tol_min_tokens: Some(32),
            prompt_tol_percent: Some(15.0),
            completion_tol_min_tokens: Some(24),
            completion_tol_percent: Some(15.0),
            cache_block_size: Some(128),
            cache_min_threshold: Some(1024),
            cache_margin_min_tokens: Some(256),
            cache_margin_percent: Some(5.0),
            deduct_hidden_reasoning: Some(true),
        },
        ModelAuditRule {
            pattern: "gpt-5,gpt-4o,gpt-4.1,o3,o4-mini".into(),
            tokenizer: TokenizerSelection::O200kBase,
            exact_mode: true,
            prompt_tol_min_tokens: Some(16),
            prompt_tol_percent: Some(5.0),
            completion_tol_min_tokens: Some(12),
            completion_tol_percent: Some(5.0),
            cache_block_size: Some(128),
            cache_min_threshold: Some(1024),
            cache_margin_min_tokens: Some(128),
            cache_margin_percent: Some(3.0),
            deduct_hidden_reasoning: Some(true),
        },
    ]
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenAuditConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub storage_mode: TokenAuditStorageMode,
    pub unlimited_memory: bool,
    pub max_memory_mb: u32,
    pub enable_ttl: bool,
    pub ttl_minutes: u64,
    pub unlimited_records: bool,
    pub max_records: usize,
    // Multi-model tokenizer & tolerance settings
    pub auto_audit_unknown_models: bool,
    pub default_tokenizer: TokenizerSelection,
    pub prompt_tol_min_tokens: i64,
    pub prompt_tol_percent: f64,
    pub completion_tol_min_tokens: i64,
    pub completion_tol_percent: f64,
    pub cache_block_size: u32,
    pub cache_min_threshold: u32,
    pub cache_margin_min_tokens: u32,
    pub cache_margin_percent: f64,
    pub deduct_hidden_reasoning_for_openai: bool,
    pub model_rules: Vec<ModelAuditRule>,
}

impl Default for TokenAuditConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            storage_mode: TokenAuditStorageMode::FlushOnExit,
            unlimited_memory: false,
            max_memory_mb: 2048,
            enable_ttl: true,
            ttl_minutes: 360,
            unlimited_records: false,
            max_records: 2000,
            auto_audit_unknown_models: true,
            default_tokenizer: TokenizerSelection::AutoBest,
            prompt_tol_min_tokens: 16,
            prompt_tol_percent: 5.0,
            completion_tol_min_tokens: 12,
            completion_tol_percent: 5.0,
            cache_block_size: 64,
            cache_min_threshold: 128,
            cache_margin_min_tokens: 128,
            cache_margin_percent: 2.0,
            deduct_hidden_reasoning_for_openai: true,
            model_rules: default_model_rules(),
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
        if self.prompt_tol_min_tokens < 0 {
            self.prompt_tol_min_tokens = 0;
        }
        if !self.prompt_tol_percent.is_finite() || self.prompt_tol_percent < 0.0 {
            self.prompt_tol_percent = 5.0;
        }
        if self.completion_tol_min_tokens < 0 {
            self.completion_tol_min_tokens = 0;
        }
        if !self.completion_tol_percent.is_finite() || self.completion_tol_percent < 0.0 {
            self.completion_tol_percent = 5.0;
        }
        if self.cache_block_size < 16 {
            self.cache_block_size = 64;
        }
        if !self.cache_margin_percent.is_finite() || self.cache_margin_percent < 0.0 {
            self.cache_margin_percent = 2.0;
        }
        self.model_rules
            .retain(|r| !r.pattern.trim().is_empty());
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
#[serde(rename_all = "snake_case")]
pub enum TokenAuditStatus {
    VerifiedOk,
    TamperSuspected,
    CacheAnomaly,
    UsageMissing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenizerCandidateSummary {
    pub tokenizer: String,
    pub local_prompt_tokens: u32,
    pub local_completion_tokens: u32,
    pub total_abs_diff: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenAuditRecord {
    pub timestamp: String,
    pub model_turn_id: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub provider_name: String,
    pub logical_model: String,
    pub actual_model: String,
    pub tokenizer_profile: String,
    #[serde(default)]
    pub tokenizer_auto_selected: bool,
    #[serde(default)]
    pub tokenizer_exact: bool,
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
    #[serde(default)]
    pub candidate_comparisons: Vec<TokenizerCandidateSummary>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TokenAuditQuery {
    pub start_at: Option<i64>,
    pub end_at: Option<i64>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub status: Option<String>,
    pub tokenizer: Option<String>,
    pub only_anomalies: Option<bool>,
    pub min_abs_diff: Option<i64>,
    pub page: Option<usize>,
    pub page_size: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenAuditPageSummary {
    pub total_count: usize,
    pub verified_ok_count: usize,
    pub tamper_suspected_count: usize,
    pub cache_anomaly_count: usize,
    pub usage_missing_count: usize,
    pub suspected_swallowed_cache_tokens: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenAuditPage {
    pub items: Vec<TokenAuditRecord>,
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub summary: TokenAuditPageSummary,
    pub available_models: Vec<String>,
    pub available_providers: Vec<String>,
    pub available_tokenizers: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedSnapshot {
    version: u32,
    saved_at: String,
    records: Vec<TokenAuditRecord>,
    block_hashes: HashMap<String, Vec<(String, i64)>>,
}

struct DeepseekV41Runtime {
    tokenizer: PromptTokenizer,
    encoding: DeepseekV41Encoding,
}

static DEEPSEEK_V41_RUNTIME: OnceLock<Result<DeepseekV41Runtime, String>> = OnceLock::new();
static O200K_BPE: OnceLock<Result<CoreBPE, String>> = OnceLock::new();
static CL100K_BPE: OnceLock<Result<CoreBPE, String>> = OnceLock::new();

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

fn o200k_bpe() -> Result<&'static CoreBPE, &'static str> {
    let res = O200K_BPE.get_or_init(|| {
        tiktoken_rs::o200k_base().map_err(|e| format!("failed to load o200k_base: {e}"))
    });
    res.as_ref().map_err(|s| s.as_str())
}

fn cl100k_bpe() -> Result<&'static CoreBPE, &'static str> {
    let res = CL100K_BPE.get_or_init(|| {
        tiktoken_rs::cl100k_base().map_err(|e| format!("failed to load cl100k_base: {e}"))
    });
    res.as_ref().map_err(|s| s.as_str())
}

struct EffectiveRule {
    tokenizer: TokenizerSelection,
    exact_mode: bool,
    prompt_tol_min_tokens: i64,
    prompt_tol_percent: f64,
    completion_tol_min_tokens: i64,
    completion_tol_percent: f64,
    cache_block_size: usize,
    cache_min_threshold: u32,
    cache_margin_min_tokens: u32,
    cache_margin_percent: f64,
    deduct_hidden_reasoning: bool,
}

fn normalize_model_name(model: &str) -> String {
    let lower = model.trim().to_ascii_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or(&lower);
    tail.chars()
        .map(|c| if c == '_' || c.is_whitespace() { '-' } else { c })
        .collect()
}

fn pattern_matches(pattern: &str, candidates: &[String]) -> bool {
    for part in pattern.split([',', ';', '|']) {
        let p = normalize_model_name(part);
        if p.is_empty() {
            continue;
        }
        if p == "*" {
            return true;
        }
        for c in candidates {
            if c == &p || c.contains(&p) {
                return true;
            }
        }
    }
    false
}

fn resolve_rule(
    config: &TokenAuditConfig,
    actual_model: &str,
    response_model: &str,
    logical_model: &str,
) -> Option<EffectiveRule> {
    if !config.enabled {
        return None;
    }
    let candidates = [
        normalize_model_name(actual_model),
        normalize_model_name(response_model),
        normalize_model_name(logical_model),
    ];

    for rule in &config.model_rules {
        if pattern_matches(&rule.pattern, &candidates) {
            if rule.tokenizer == TokenizerSelection::Disabled {
                return None;
            }
            return Some(EffectiveRule {
                tokenizer: rule.tokenizer,
                exact_mode: rule.exact_mode,
                prompt_tol_min_tokens: rule
                    .prompt_tol_min_tokens
                    .unwrap_or(config.prompt_tol_min_tokens),
                prompt_tol_percent: rule
                    .prompt_tol_percent
                    .unwrap_or(config.prompt_tol_percent),
                completion_tol_min_tokens: rule
                    .completion_tol_min_tokens
                    .unwrap_or(config.completion_tol_min_tokens),
                completion_tol_percent: rule
                    .completion_tol_percent
                    .unwrap_or(config.completion_tol_percent),
                cache_block_size: rule
                    .cache_block_size
                    .unwrap_or(config.cache_block_size)
                    .max(16) as usize,
                cache_min_threshold: rule
                    .cache_min_threshold
                    .unwrap_or(config.cache_min_threshold),
                cache_margin_min_tokens: rule
                    .cache_margin_min_tokens
                    .unwrap_or(config.cache_margin_min_tokens),
                cache_margin_percent: rule
                    .cache_margin_percent
                    .unwrap_or(config.cache_margin_percent),
                deduct_hidden_reasoning: rule
                    .deduct_hidden_reasoning
                    .unwrap_or(config.deduct_hidden_reasoning_for_openai),
            });
        }
    }

    if !config.auto_audit_unknown_models || config.default_tokenizer == TokenizerSelection::Disabled
    {
        return None;
    }

    Some(EffectiveRule {
        tokenizer: config.default_tokenizer,
        exact_mode: false,
        prompt_tol_min_tokens: config.prompt_tol_min_tokens,
        prompt_tol_percent: config.prompt_tol_percent,
        completion_tol_min_tokens: config.completion_tol_min_tokens,
        completion_tol_percent: config.completion_tol_percent,
        cache_block_size: config.cache_block_size.max(16) as usize,
        cache_min_threshold: config.cache_min_threshold,
        cache_margin_min_tokens: config.cache_margin_min_tokens,
        cache_margin_percent: config.cache_margin_percent,
        deduct_hidden_reasoning: config.deduct_hidden_reasoning_for_openai,
    })
}

struct EncodedCandidate {
    tokenizer: ConcreteTokenizer,
    input_ids: Vec<u32>,
    local_prompt_tokens: u32,
    local_completion_tokens: u32,
    local_visible_tokens: u32,
    local_reasoning_tokens: u32,
    local_tool_call_tokens: u32,
}

struct AuditInner {
    config: TokenAuditConfig,
    snapshot_path: Option<PathBuf>,
    last_flushed_at: Option<String>,
    last_persistent_flush_at: Option<Instant>,
    records: VecDeque<TokenAuditRecord>,
    block_hashes: HashMap<String, HashMap<u128, i64>>,
}

impl AuditInner {
    fn new() -> Self {
        Self {
            config: TokenAuditConfig::default(),
            snapshot_path: None,
            last_flushed_at: None,
            last_persistent_flush_at: None,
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
        if self.config.enable_ttl {
            let ttl_secs = (self.config.ttl_minutes.saturating_mul(60)) as i64;
            let cutoff = now_secs.saturating_sub(ttl_secs);
            for map in self.block_hashes.values_mut() {
                map.retain(|_, &mut ts| ts >= cutoff);
            }
            self.block_hashes.retain(|_, map| !map.is_empty());
        }

        if !self.config.unlimited_records {
            let cap = self.config.max_records.max(1);
            while self.records.len() > cap {
                self.records.pop_front();
            }
        }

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
                version: 2,
                saved_at,
                records: self.records.iter().cloned().collect(),
                block_hashes,
            },
        ))
    }
}

pub struct TokenAuditStore {
    inner: Mutex<AuditInner>,
    enabled_flag: AtomicBool,
}

static GLOBAL_TOKEN_AUDIT: OnceLock<TokenAuditStore> = OnceLock::new();

pub fn global_token_audit() -> &'static TokenAuditStore {
    GLOBAL_TOKEN_AUDIT.get_or_init(TokenAuditStore::new)
}

impl TokenAuditStore {
    pub fn new() -> Self {
        let default_enabled = TokenAuditConfig::default().enabled;
        Self {
            inner: Mutex::new(AuditInner::new()),
            enabled_flag: AtomicBool::new(default_enabled),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled_flag.load(Ordering::Relaxed)
    }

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

        self.enabled_flag.store(config.enabled, Ordering::Relaxed);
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
        self.enabled_flag.store(normalized.enabled, Ordering::Relaxed);
        let should_flush = normalized.storage_mode == TokenAuditStorageMode::Persistent;
        {
            let mut inner = self.inner.lock();
            inner.config = normalized.clone();
            inner.enforce_limits(Utc::now().timestamp());
            if !normalized.enabled {
                inner.records.shrink_to_fit();
                for map in inner.block_hashes.values_mut() {
                    map.shrink_to_fit();
                }
                inner.block_hashes.shrink_to_fit();
            }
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

    pub fn query_page(
        &self,
        query: &TokenAuditQuery,
        provider_names: &HashMap<String, String>,
    ) -> TokenAuditPage {
        let inner = self.inner.lock();
        let mut models_set = BTreeSet::new();
        let mut providers_set = BTreeSet::new();
        let mut tokenizers_set = BTreeSet::new();

        let model_filter = query
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let provider_filter = query
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let status_filter = query
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_ascii_lowercase);
        let tok_filter = query
            .tokenizer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_ascii_lowercase);
        let only_anomalies = query.only_anomalies.unwrap_or(false);
        let min_abs_diff = query.min_abs_diff.unwrap_or(0).max(0);

        let mut filtered: Vec<TokenAuditRecord> = Vec::new();
        let mut summary = TokenAuditPageSummary {
            total_count: 0,
            verified_ok_count: 0,
            tamper_suspected_count: 0,
            cache_anomaly_count: 0,
            usage_missing_count: 0,
            suspected_swallowed_cache_tokens: 0,
        };

        for raw_rec in inner.records.iter().rev() {
            let mut rec = raw_rec.clone();
            if rec.provider_name.is_empty() {
                if let Some(name) = provider_names.get(&rec.provider_id) {
                    rec.provider_name = name.clone();
                } else if !rec.provider_id.is_empty() {
                    rec.provider_name = rec.provider_id.clone();
                }
            }
            if !rec.actual_model.is_empty() {
                models_set.insert(rec.actual_model.clone());
            }
            if !rec.provider_name.is_empty() {
                providers_set.insert(rec.provider_name.clone());
            }
            if !rec.tokenizer_profile.is_empty() {
                tokenizers_set.insert(rec.tokenizer_profile.clone());
            }

            // Time range filter (ms since epoch)
            if query.start_at.is_some() || query.end_at.is_some() {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&rec.timestamp) {
                    let ms = dt.timestamp_millis();
                    if let Some(start) = query.start_at {
                        if ms < start {
                            continue;
                        }
                    }
                    if let Some(end) = query.end_at {
                        if ms > end {
                            continue;
                        }
                    }
                }
            }

            if let Some(ref mf) = model_filter {
                if !rec.actual_model.to_ascii_lowercase().contains(mf)
                    && !rec.logical_model.to_ascii_lowercase().contains(mf)
                {
                    continue;
                }
            }
            if let Some(ref pf) = provider_filter {
                if !rec.provider_name.to_ascii_lowercase().contains(pf)
                    && !rec.provider_id.to_ascii_lowercase().contains(pf)
                {
                    continue;
                }
            }
            if let Some(ref sf) = status_filter {
                let st_str = match rec.status {
                    TokenAuditStatus::VerifiedOk => "verified_ok",
                    TokenAuditStatus::TamperSuspected => "tamper_suspected",
                    TokenAuditStatus::CacheAnomaly => "cache_anomaly",
                    TokenAuditStatus::UsageMissing => "usage_missing",
                };
                if st_str != sf {
                    continue;
                }
            }
            if let Some(ref tf) = tok_filter {
                if !rec.tokenizer_profile.to_ascii_lowercase().contains(tf) {
                    continue;
                }
            }
            if only_anomalies && rec.status == TokenAuditStatus::VerifiedOk {
                continue;
            }
            if min_abs_diff > 0 {
                let max_d = rec
                    .prompt_diff
                    .abs()
                    .max(rec.completion_diff.abs())
                    .max(rec.cache_vs_lcp_diff.map(i64::abs).unwrap_or(0));
                if max_d < min_abs_diff {
                    continue;
                }
            }

            summary.total_count += 1;
            match rec.status {
                TokenAuditStatus::VerifiedOk => summary.verified_ok_count += 1,
                TokenAuditStatus::TamperSuspected => summary.tamper_suspected_count += 1,
                TokenAuditStatus::CacheAnomaly => {
                    summary.cache_anomaly_count += 1;
                    if rec
                        .anomalies
                        .iter()
                        .any(|a| a.starts_with("CACHE_SUSPECTED_SWALLOWED"))
                    {
                        summary.suspected_swallowed_cache_tokens = summary
                            .suspected_swallowed_cache_tokens
                            .saturating_add(rec.local_cache_lcp_tokens as u64);
                    }
                }
                TokenAuditStatus::UsageMissing => summary.usage_missing_count += 1,
            }

            filtered.push(rec);
        }

        let total = filtered.len();
        let page_size = query.page_size.unwrap_or(50).clamp(10, 500);
        let page = query.page.unwrap_or(1).max(1);
        let start = (page - 1).saturating_mul(page_size);
        let items = if start < total {
            filtered[start..(start + page_size).min(total)].to_vec()
        } else {
            Vec::new()
        };

        TokenAuditPage {
            items,
            total,
            page,
            page_size,
            summary,
            available_models: models_set.into_iter().collect(),
            available_providers: providers_set.into_iter().collect(),
            available_tokenizers: tokenizers_set.into_iter().collect(),
        }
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
        inner.last_persistent_flush_at = Some(Instant::now());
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
            inner.records.shrink_to_fit();
            inner.block_hashes.clear();
            inner.block_hashes.shrink_to_fit();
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

    pub fn audit_completed_turn(
        &self,
        model_turn_id: &str,
        provider_id: &str,
        logical_model: &str,
        actual_model: &str,
        request: &AiRequest,
        response: &AiResponse,
    ) -> Option<TokenAuditRecord> {
        let config_snapshot = {
            let inner = self.inner.lock();
            if !inner.config.enabled {
                return None;
            }
            inner.config.clone()
        };
        let rule = resolve_rule(&config_snapshot, actual_model, &response.model, logical_model)?;

        let record = self.audit_with_rule(
            &rule,
            model_turn_id,
            provider_id,
            logical_model,
            actual_model,
            request,
            response,
        );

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
            tracing::debug!(
                target: "stravia_token_audit",
                model_turn_id = %record.model_turn_id,
                provider_id = %record.provider_id,
                model = %record.actual_model,
                tokenizer = %record.tokenizer_profile,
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
                provider_id = %record.provider_id,
                model = %record.actual_model,
                tokenizer = %record.tokenizer_profile,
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
            let due = inner.config.storage_mode == TokenAuditStorageMode::Persistent
                && inner
                    .last_persistent_flush_at
                    .is_none_or(|ts| ts.elapsed() >= PERSISTENT_FLUSH_MIN_INTERVAL);
            if due {
                // 预置时间戳，防止并发请求在同一时间窗重复触发全量落盘
                inner.last_persistent_flush_at = Some(Instant::now());
            }
            due
        };
        if should_flush_now {
            let _ = self.flush_now();
        }
        Some(record)
    }

    fn audit_with_rule(
        &self,
        rule: &EffectiveRule,
        model_turn_id: &str,
        provider_id: &str,
        logical_model: &str,
        actual_model: &str,
        request: &AiRequest,
        response: &AiResponse,
    ) -> Result<TokenAuditRecord, String> {
        let upstream_prompt_tokens = response.usage.prompt_tokens;
        let upstream_completion_tokens = response.usage.completion_tokens;
        let upstream_reasoning_tokens = response.usage.reasoning_tokens;
        let upstream_cache_read_tokens = response.usage.cache_read_tokens;
        let usage_missing = upstream_prompt_tokens == 0 && upstream_completion_tokens == 0;

        let (chosen, auto_selected, candidate_comparisons) = match rule.tokenizer {
            TokenizerSelection::DeepseekV41 => (
                encode_with_tokenizer(ConcreteTokenizer::DeepseekV41, request, response)?,
                false,
                Vec::new(),
            ),
            TokenizerSelection::O200kBase => (
                encode_with_tokenizer(ConcreteTokenizer::O200kBase, request, response)?,
                false,
                Vec::new(),
            ),
            TokenizerSelection::Cl100kBase => (
                encode_with_tokenizer(ConcreteTokenizer::Cl100kBase, request, response)?,
                false,
                Vec::new(),
            ),
            TokenizerSelection::AutoBest => {
                let mut candidates = Vec::new();
                for tok in [
                    ConcreteTokenizer::DeepseekV41,
                    ConcreteTokenizer::O200kBase,
                    ConcreteTokenizer::Cl100kBase,
                ] {
                    if let Ok(enc) = encode_with_tokenizer(tok, request, response) {
                        candidates.push(enc);
                    }
                }
                if candidates.is_empty() {
                    return Err("all local tokenizers failed".into());
                }
                let mut summaries = Vec::with_capacity(candidates.len());
                let mut best_idx = 0usize;
                let mut best_err = i64::MAX;
                for (i, c) in candidates.iter().enumerate() {
                    let eff_up_comp = effective_upstream_completion(
                        c.tokenizer,
                        rule.deduct_hidden_reasoning,
                        upstream_completion_tokens,
                        upstream_reasoning_tokens,
                        c.local_reasoning_tokens,
                    );
                    let total_err = (upstream_prompt_tokens as i64 - c.local_prompt_tokens as i64)
                        .abs()
                        + (eff_up_comp as i64 - c.local_completion_tokens as i64).abs();
                    summaries.push(TokenizerCandidateSummary {
                        tokenizer: c.tokenizer.as_str().to_owned(),
                        local_prompt_tokens: c.local_prompt_tokens,
                        local_completion_tokens: c.local_completion_tokens,
                        total_abs_diff: total_err,
                    });
                    if !usage_missing && total_err < best_err {
                        best_err = total_err;
                        best_idx = i;
                    }
                }
                if usage_missing {
                    // Fallback preference when upstream returned 0 usage
                    let norm = normalize_model_name(actual_model);
                    let pref = if norm.contains("deepseek") {
                        ConcreteTokenizer::DeepseekV41
                    } else {
                        ConcreteTokenizer::O200kBase
                    };
                    if let Some(pos) = candidates.iter().position(|c| c.tokenizer == pref) {
                        best_idx = pos;
                    }
                }
                let best = candidates.swap_remove(best_idx);
                (best, true, summaries)
            }
            TokenizerSelection::Disabled => return Err("disabled".into()),
        };

        let block_size = rule.cache_block_size;
        let block_hashes = compute_chained_block_hashes(&chosen.input_ids, block_size);
        let history_key = format!(
            "{}::{}::{}::b{}",
            provider_id.to_ascii_lowercase(),
            actual_model.to_ascii_lowercase(),
            chosen.tokenizer.as_str(),
            block_size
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
            (matched_blocks * block_size) as u32
        };

        let effective_up_comp = effective_upstream_completion(
            chosen.tokenizer,
            rule.deduct_hidden_reasoning,
            upstream_completion_tokens,
            upstream_reasoning_tokens,
            chosen.local_reasoning_tokens,
        );

        let prompt_diff = upstream_prompt_tokens as i64 - chosen.local_prompt_tokens as i64;
        let completion_diff = effective_up_comp as i64 - chosen.local_completion_tokens as i64;
        let cache_vs_lcp_diff =
            upstream_cache_read_tokens.map(|c| c as i64 - local_cache_lcp_tokens as i64);

        let mut anomalies = Vec::new();
        let mut tamper = false;
        let mut cache_anom = false;

        if usage_missing {
            anomalies.push("UPSTREAM_USAGE_MISSING(upstream_prompt=0,upstream_completion=0)".into());
        } else {
            let prompt_tol = std::cmp::max(
                rule.prompt_tol_min_tokens,
                ((chosen.local_prompt_tokens as f64) * (rule.prompt_tol_percent / 100.0)).ceil()
                    as i64,
            );
            let completion_tol = std::cmp::max(
                rule.completion_tol_min_tokens,
                ((chosen.local_completion_tokens as f64) * (rule.completion_tol_percent / 100.0))
                    .ceil() as i64,
            );

            if prompt_diff.abs() > prompt_tol {
                tamper = true;
                anomalies.push(format!(
                    "PROMPT_COUNT_MISMATCH(local={},upstream={upstream_prompt_tokens},diff={prompt_diff:+},tol={prompt_tol})",
                    chosen.local_prompt_tokens
                ));
            }

            if completion_diff.abs() > completion_tol {
                tamper = true;
                anomalies.push(format!(
                    "COMPLETION_COUNT_MISMATCH(local={},upstream_eff={effective_up_comp},diff={completion_diff:+},tol={completion_tol})",
                    chosen.local_completion_tokens
                ));
            }

            if let Some(cache_read) = upstream_cache_read_tokens {
                let prompt_offset = prompt_diff.max(0) as u32;
                let cache_margin = std::cmp::max(
                    rule.cache_margin_min_tokens,
                    ((local_cache_lcp_tokens as f64) * (rule.cache_margin_percent / 100.0)).ceil()
                        as u32,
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
                } else if local_cache_lcp_tokens >= rule.cache_min_threshold && cache_read == 0 {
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
            provider_id: provider_id.to_owned(),
            provider_name: String::new(),
            logical_model: logical_model.to_owned(),
            actual_model: actual_model.to_owned(),
            tokenizer_profile: chosen.tokenizer.as_str().to_owned(),
            tokenizer_auto_selected: auto_selected,
            tokenizer_exact: rule.exact_mode && !auto_selected,
            local_prompt_tokens: chosen.local_prompt_tokens,
            local_completion_tokens: chosen.local_completion_tokens,
            local_visible_tokens: chosen.local_visible_tokens,
            local_reasoning_tokens: chosen.local_reasoning_tokens,
            local_tool_call_tokens: chosen.local_tool_call_tokens,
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
            candidate_comparisons,
        })
    }
}

fn effective_upstream_completion(
    tokenizer: ConcreteTokenizer,
    deduct_hidden_reasoning: bool,
    upstream_completion_tokens: u32,
    upstream_reasoning_tokens: Option<u32>,
    local_reasoning_tokens: u32,
) -> u32 {
    if deduct_hidden_reasoning
        && tokenizer != ConcreteTokenizer::DeepseekV41
        && local_reasoning_tokens == 0
    {
        if let Some(r) = upstream_reasoning_tokens {
            return upstream_completion_tokens.saturating_sub(r);
        }
    }
    upstream_completion_tokens
}

fn encode_with_tokenizer(
    tokenizer: ConcreteTokenizer,
    request: &AiRequest,
    response: &AiResponse,
) -> Result<EncodedCandidate, String> {
    match tokenizer {
        ConcreteTokenizer::DeepseekV41 => encode_deepseek_v41(request, response),
        ConcreteTokenizer::O200kBase => {
            let bpe = o200k_bpe().map_err(str::to_owned)?;
            Ok(encode_tiktoken(ConcreteTokenizer::O200kBase, bpe, request, response))
        }
        ConcreteTokenizer::Cl100kBase => {
            let bpe = cl100k_bpe().map_err(str::to_owned)?;
            Ok(encode_tiktoken(ConcreteTokenizer::Cl100kBase, bpe, request, response))
        }
    }
}

fn encode_deepseek_v41(
    request: &AiRequest,
    response: &AiResponse,
) -> Result<EncodedCandidate, String> {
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

    Ok(EncodedCandidate {
        tokenizer: ConcreteTokenizer::DeepseekV41,
        input_ids,
        local_prompt_tokens,
        local_completion_tokens,
        local_visible_tokens,
        local_reasoning_tokens,
        local_tool_call_tokens,
    })
}

fn encode_tiktoken(
    kind: ConcreteTokenizer,
    bpe: &CoreBPE,
    request: &AiRequest,
    response: &AiResponse,
) -> EncodedCandidate {
    // Build canonical OpenAI chat/responses token sequence with standard per-message framing (~3 tokens/msg + 3 reply primer).
    let mut input_ids: Vec<u32> = Vec::with_capacity(1024);

    if let Some(inst) = &request.instructions {
        if !inst.is_empty() {
            push_tiktoken_message(&mut input_ids, bpe, "developer", inst);
        }
    }

    if let Some(tools) = &request.tools {
        if !tools.is_empty() {
            let mut buf = String::new();
            for t in tools {
                buf.push_str(&t.name);
                buf.push('\n');
                if let Some(desc) = &t.description {
                    buf.push_str(desc);
                    buf.push('\n');
                }
                if !t.parameters.is_null() {
                    buf.push_str(&t.parameters.to_string());
                    buf.push('\n');
                }
            }
            push_tiktoken_message(&mut input_ids, bpe, "tools", &buf);
        }
    }

    for item in &request.items {
        let role_str = match item.role {
            Role::System => "system",
            Role::Developer => "developer",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let mut text = String::new();
        match &item.content {
            MessageContent::Text(s) => text.push_str(s),
            MessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        ContentBlock::Text { text: t, .. } => text.push_str(t),
                        ContentBlock::ToolResult { content, .. }
                        | ContentBlock::ServerToolResult { content, .. } => {
                            text.push_str(&extract_tool_result_value_text(content));
                        }
                        ContentBlock::ToolUse { name, input, .. } => {
                            text.push_str(name);
                            text.push_str(&input.to_string());
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(calls) = &item.tool_calls {
            for c in calls {
                text.push_str(&c.name);
                text.push_str(&c.arguments);
            }
        }
        push_tiktoken_message(&mut input_ids, bpe, role_str, &text);
    }

    // Standard OpenAI assistant reply primer (3 tokens)
    input_ids.extend_from_slice(&[200000, 200001, 200002]);
    let local_prompt_tokens = input_ids.len() as u32;

    let (visible_text, reasoning_text, tool_call_text) = extract_response_texts(response);
    let local_visible_tokens = bpe.encode_ordinary(&visible_text).len() as u32;
    let local_reasoning_tokens = bpe.encode_ordinary(&reasoning_text).len() as u32;
    let local_tool_call_tokens = bpe.encode_ordinary(&tool_call_text).len() as u32;
    let local_completion_tokens = local_visible_tokens
        .saturating_add(local_reasoning_tokens)
        .saturating_add(local_tool_call_tokens);

    EncodedCandidate {
        tokenizer: kind,
        input_ids,
        local_prompt_tokens,
        local_completion_tokens,
        local_visible_tokens,
        local_reasoning_tokens,
        local_tool_call_tokens,
    }
}

fn push_tiktoken_message(out: &mut Vec<u32>, bpe: &CoreBPE, role: &str, content: &str) {
    // 3 structural tokens (<|start|>, role_sep, <|end|>) + role + content
    out.push(200010);
    out.extend(bpe.encode_ordinary(role));
    out.push(200011);
    out.extend(bpe.encode_ordinary(content));
    out.push(200012);
}

fn write_snapshot_atomic(path: &Path, snapshot: &PersistedSnapshot) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create token audit state dir: {e}"))?;
    }
    let bytes = serde_json::to_vec(snapshot)
        .map_err(|e| format!("failed to serialize token audit snapshot: {e}"))?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("token-audit-snapshot.json");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp_path, &bytes)
        .map_err(|e| format!("failed to write token audit temp snapshot: {e}"))?;
    if let Err(err) = fs::rename(&tmp_path, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(err2) = fs::rename(&tmp_path, path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("failed to commit token audit snapshot: {err2}"));
            }
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("failed to commit token audit snapshot: {err}"));
        }
    }
    Ok(())
}

fn compute_chained_block_hashes(ids: &[u32], block_size: usize) -> Vec<u128> {
    if block_size == 0 {
        return Vec::new();
    }
    let blocks = ids.len() / block_size;
    let mut out = Vec::with_capacity(blocks);
    let mut prev: u128 = 0;
    for chunk in ids.chunks_exact(block_size) {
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
