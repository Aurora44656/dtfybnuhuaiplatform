//! 多 CLI 配置读写与无损深度合并引擎（阶段 1：Claude Code + Codex）。

pub mod claude;
pub mod codex;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CliAppId {
    ClaudeCode,
    Codex,
}

impl CliAppId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claude_code" => Some(Self::ClaudeCode),
            "codex" | "codex-cli" | "codex_cli" => Some(Self::Codex),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDiffPreview {
    pub path: String,
    pub existed: bool,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStatusSummary {
    pub app: CliAppId,
    pub display_name: String,
    pub config_paths: Vec<String>,
    pub detected: bool,
    pub pointing_to_stravia: bool,
    pub current_base_url: Option<String>,
    pub current_model: Option<String>,
    pub current_web_search: Option<String>,
    pub claude_options: Option<claude::ClaudeCodeOptions>,
    pub codex_options: Option<codex::CodexOptions>,
}

pub fn user_home_dir() -> anyhow::Result<PathBuf> {
    dirs::home_dir().ok_or_else(|| anyhow::anyhow!("unable to determine user home directory"))
}
