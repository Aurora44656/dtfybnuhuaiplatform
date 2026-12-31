//! 自定义客户端 User-Agent 与附加请求头供应商插件。
//!
//! 适用于仅允许主流 Coding CLI（如 Claude Code、Codex、OpenCode、Antigravity、Kiro、
//! Command Code、DeepSeek Harness、Pi 等）访问的 OpenAI / Anthropic 兼容中转站。
//! 支持自由切换协议、选择同步自 Stravia 官方插件的 UA 与伴随请求头预设、联网搜索穿透，
//! 并内置 Open Responses 中转兼容清洗层。

mod messages {
    include!(concat!(env!("OUT_DIR"), "/messages.rs"));
}

mod responses_normalizer;
mod web_search;

use std::collections::{BTreeMap, BTreeSet};

use semver::Version;
use serde_json::{Value, json};
use stravia_runtime_contract::protocol::ir::AiRequest;
use stravia_vendor_common::{common, connection_check};
#[cfg(target_arch = "wasm32")]
use stravia_vendor_sdk::VendorGuest;
use stravia_vendor_sdk::{
    CANONICAL_FORMAT_VERSION, Capability, ChannelDescriptor, ConfigField, ConfigFieldKind,
    ConfigGroup, ConnectionCheckResponse, ConnectionCheckVerification, DataCompatibility,
    DiscoverResponse, DiscoveredModel, EnumOption, ErrorKind, GuestHost, NetworkDeclaration,
    Operation, OperationInput, OperationOutput, PluginError, ProviderDescriptor, ProviderSnapshot,
    VendorDescriptor, VendorKind,
    net::{self, Fields, Request},
    read_http_body,
};

const VENDOR_ID: &str = "custom-ua";
const CHANNEL_ID: &str = "default";
const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const MAX_MODELS_BODY: usize = 4 * 1024 * 1024;

const OPENAI_CHAT_PROTOCOL: &str = "openai-compatible/chat-completions/v1";
pub(crate) const OPEN_RESPONSES_PROTOCOL: &str = "open-responses/responses/2026-04-24";
pub(crate) const ANTHROPIC_PROTOCOL: &str = "anthropic-messages/messages/2023-06-01";

// ── 官方插件同步常量（合并上游时须按 MODIFICATION_GUIDE.md 检查同步） ──────
// stravia-vendor-claudecode/src/request.rs
const CLAUDE_CODE_SDK_VERSION: &str = "0.128.0";
const CLAUDE_CODE_UA: &str = "claude-cli/2.1.346 (external, cli)";

// stravia-vendor-codex/src/lib.rs & codex.rs
const CODEX_ORIGINATOR: &str = "codex-tui";
const CODEX_CLIENT_VERSION: &str = "0.177.3";
const CODEX_UA: &str = "codex-tui/0.177.3 (Linux Unknown; x86_64) unknown (codex-tui; 0.177.3)";

// stravia-vendor-opencode-free/src/lib.rs & native_identity.rs
const OPENCODE_UA: &str = "opencode/latest/2.4.2/cli";

// stravia-vendor-antigravity/src/client.rs
const ANTIGRAVITY_UA: &str = "antigravity/cli/1.6.1 (aidev_client; os_type=linux; arch=amd64; cl=1048171266; auth_method=consumer; datacollection_opt_in=false; host_path=unknown/unknown)";

// stravia-vendor-kiro/src/transport.rs
const KIRO_UA: &str = "aws-sdk-js/1.0.0 lang/js m/N KiroCLI/3.13.0 KAS/0.66.179 os/linux md/appVersion-3.13.0 app/AmazonQ-For-CLI acp-client/kiro-cli";
const KIRO_X_AMZ_UA: &str = "aws-sdk-js/1.0.0 KiroCLI/3.13.0 KAS/0.66.179 os/linux md/appVersion-3.13.0 app/AmazonQ-For-CLI acp-client/kiro-cli";

// stravia-vendor-command-code/src/lib.rs
const COMMAND_CODE_VERSION: &str = "1.82.1";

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

pub(crate) fn setting<'a>(provider: &'a ProviderSnapshot, key: &str) -> Option<&'a str> {
    provider
        .credentials
        .get(key)
        .or_else(|| provider.options.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn resolved_protocol(provider: &ProviderSnapshot) -> &'static str {
    match setting(provider, "protocolMode").unwrap_or("openai-chat") {
        "openai-responses" => OPEN_RESPONSES_PROTOCOL,
        "anthropic-messages" => ANTHROPIC_PROTOCOL,
        _ => OPENAI_CHAT_PROTOCOL,
    }
}

pub(crate) fn resolve_endpoint_url(base_url: &str, path: &str) -> Result<String, PluginError> {
    let trimmed = base_url.trim();
    if let Some(exact) = trimmed.strip_suffix('#') {
        let exact = exact.trim();
        if exact.is_empty() {
            return Err(common::plugin_error(
                ErrorKind::Invalid,
                "provider base URL is empty",
            ));
        }
        return Ok(exact.to_owned());
    }
    let normalized = trimmed.trim_end_matches('/');
    let suffix = path.trim_start_matches('/');
    let unversioned_suffix = suffix
        .strip_prefix("v1/")
        .unwrap_or(suffix);
    if !unversioned_suffix.is_empty()
        && normalized.ends_with(&format!("/{unversioned_suffix}"))
    {
        return Ok(normalized.to_owned());
    }
    common::endpoint_url(normalized, path)
}

pub(crate) fn resolve_discovery_url(base_url: &str) -> Result<String, PluginError> {
    let trimmed = base_url.trim();
    let stripped = trimmed.strip_suffix('#').map(str::trim).unwrap_or(trimmed);
    common::model_discovery_url(stripped)
}

pub(crate) fn set_header(headers: &mut Fields, name: &str, value: String) {
    let existing: Vec<String> = headers
        .iter()
        .filter(|f| f.name.eq_ignore_ascii_case(name))
        .map(|f| f.name.clone())
        .collect();
    for key in existing {
        headers.remove(&key);
    }
    headers.append(name, value.into_bytes());
}

pub(crate) fn apply_auth_and_identity(
    provider: &ProviderSnapshot,
    protocol: &str,
    headers: &mut Fields,
) {
    let token = setting(provider, "apiKey");
    if protocol == ANTHROPIC_PROTOCOL {
        if let Some(token) = token {
            set_header(headers, "x-api-key", token.to_owned());
        }
        set_header(headers, "anthropic-version", "2023-06-01".to_owned());
    } else if let Some(token) = token {
        set_header(headers, "authorization", format!("Bearer {token}"));
    }

    set_header(headers, "accept-encoding", "gzip, deflate, br, zstd".to_owned());

    let preset_name = setting(provider, "userAgentPreset").unwrap_or("claude-code");
    let preset = preset_identity(preset_name);

    if let Some(ref p) = preset {
        for &(k, v) in p.companion_headers {
            set_header(headers, k, v.to_owned());
        }
    }

    if let Some(custom_ua) = setting(provider, "customUserAgent") {
        set_header(headers, "user-agent", custom_ua.to_owned());
    } else if let Some(ref p) = preset {
        set_header(headers, "user-agent", p.user_agent.to_owned());
    }

    if let Some(extra) = setting(provider, "extraHeaders") {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(extra) {
            for (k, v) in map {
                let name = k.trim();
                let val = match v {
                    Value::String(s) => {
                        let t = s.trim();
                        if t.is_empty() { None } else { Some(t.to_owned()) }
                    }
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                };
                if !name.is_empty()
                    && let Some(val) = val
                {
                    set_header(headers, name, val);
                }
            }
        } else {
            for raw_line in extra.lines() {
                let line = raw_line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let name = k.trim();
                    let val = v.trim();
                    if !name.is_empty() && !val.is_empty() {
                        set_header(headers, name, val.to_owned());
                    }
                }
            }
        }
    }
}

pub(crate) fn net_options_for_headers(headers: &Fields) -> net::Options {
    let mut options = net::Options::new();
    let ae = headers
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case("accept-encoding"))
        .and_then(|f| std::str::from_utf8(&f.bytes).ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut codings = Vec::new();
    for (name, coding) in [
        ("gzip", net::Coding::Gzip),
        ("deflate", net::Coding::Deflate),
        ("br", net::Coding::Br),
        ("zstd", net::Coding::Zstd),
    ] {
        if ae.split(',').any(|p| p.split(';').next().unwrap_or("").trim() == name) {
            codings.push(coding);
        }
    }
    if !codings.is_empty() {
        let _ = options.response_decoding(&codings);
    }
    options
}

fn check_provider(channel: &str, provider: &ProviderSnapshot) -> Result<(), PluginError> {
    if provider.provider_id != VENDOR_ID {
        return Err(common::plugin_error(
            ErrorKind::Unsupported,
            format!(
                "dedicated vendor `{VENDOR_ID}` cannot handle provider `{}`",
                provider.provider_id
            ),
        ));
    }
    if channel != CHANNEL_ID {
        return Err(common::unsupported("channel", VENDOR_ID, channel));
    }
    if provider.channel != channel {
        return Err(common::plugin_error(
            ErrorKind::Invalid,
            "provider snapshot channel does not match dispatch channel",
        ));
    }
    Ok(())
}

fn execute_inference(
    host: &GuestHost,
    provider: &ProviderSnapshot,
    mut request: AiRequest,
) -> Result<OperationOutput, PluginError> {
    let model = provider
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| common::plugin_error(ErrorKind::Invalid, "inference requires a model"))?;
    request.model = model.to_owned();

    let protocol = resolved_protocol(provider);
    let encoded = common::encode_inference_request(protocol, request)?;

    let mut headers = common::header_pairs(&encoded.headers);
    set_header(&mut headers, "content-type", "application/json".to_owned());
    if !headers.iter().any(|f| f.name.eq_ignore_ascii_case("accept")) {
        let is_streaming_responses = protocol == OPEN_RESPONSES_PROTOCOL
            && encoded
                .body
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let default_accept: &[u8] = if is_streaming_responses {
            b"text/event-stream"
        } else {
            b"*/*"
        };
        headers.append("accept", default_accept.to_vec());
    }
    apply_auth_and_identity(provider, protocol, &mut headers);

    let url = resolve_endpoint_url(&provider.base_url, &encoded.path)?;
    let body = serde_json::to_vec(&encoded.body).map_err(|error| {
        common::plugin_error(
            ErrorKind::Invalid,
            format!("failed to serialize codec request: {error}"),
        )
    })?;

    host.emit_started()?;
    let net_options = net_options_for_headers(&headers);
    let response = host.http_start(
        Request {
            method: "POST".to_owned(),
            url,
            headers,
            body,
        },
        &net_options,
    )?;
    if protocol == OPEN_RESPONSES_PROTOCOL {
        responses_normalizer::decode_open_responses(host, model, response)
    } else {
        common::decode_inference(host, protocol, response)
    }
}

fn build_discovered_models(value: &Value, search_enabled: bool) -> Vec<DiscoveredModel> {
    value
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?.trim();
            if id.is_empty() {
                return None;
            }
            let display_name = entry
                .get("display_name")
                .or_else(|| entry.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let mut metadata = entry
                .as_object()
                .map(stravia_vendor_common::thinking::source_metadata)
                .unwrap_or_default();
            if let Some(modalities) = entry.get("modalities").filter(|v| v.is_object()) {
                metadata.insert("modalities".to_owned(), modalities.clone());
            } else if !metadata.contains_key("modalities") {
                metadata.insert(
                    "modalities".to_owned(),
                    json!({ "input": ["text"], "output": ["text"] }),
                );
            }
            let capabilities = if search_enabled {
                vec![
                    Capability::Infer.as_str().to_owned(),
                    Capability::Search.as_str().to_owned(),
                ]
            } else {
                Vec::new()
            };
            Some(DiscoveredModel {
                id: id.to_owned(),
                display_name: display_name.to_owned(),
                family: None,
                selector: None,
                capabilities,
                metadata,
            })
        })
        .collect()
}

fn discover(host: &GuestHost, provider: &ProviderSnapshot) -> Result<OperationOutput, PluginError> {
    let protocol = resolved_protocol(provider);
    let url = resolve_discovery_url(&provider.base_url)?;
    let mut headers = Fields::new();
    headers.append("accept", b"application/json".to_vec());
    apply_auth_and_identity(provider, protocol, &mut headers);

    let net_options = net_options_for_headers(&headers);
    let response = host.http_start(
        Request {
            method: "GET".to_owned(),
            url,
            headers,
            body: Vec::new(),
        },
        &net_options,
    )?;
    let status = response.status()?;
    let response_headers = response.headers()?;
    let body = read_http_body(&response, MAX_MODELS_BODY)?;
    if !(200..300).contains(&status) {
        return Err(common::upstream_error(status, &response_headers, &body));
    }
    let value: Value = serde_json::from_slice(&body)
        .map_err(|_| common::plugin_error(ErrorKind::Invalid, "model list is not valid JSON"))?;
    let search_enabled = web_search::resolved_web_search_mode(provider) != web_search::WebSearchMode::Disabled;
    let models = build_discovered_models(&value, search_enabled);
    Ok(OperationOutput::Discover(DiscoverResponse {
        models,
        next_cursor: None,
    }))
}

pub fn select_protocol(
    _operation: Operation,
    channel: &str,
    provider: &ProviderSnapshot,
    _request: &AiRequest,
) -> Result<String, PluginError> {
    check_provider(channel, provider)?;
    Ok(resolved_protocol(provider).to_owned())
}

pub fn check_connection(
    host: &GuestHost,
    channel: &str,
    provider: ProviderSnapshot,
) -> Result<ConnectionCheckResponse, PluginError> {
    check_provider(channel, &provider)?;
    let protocol = resolved_protocol(&provider);
    let url = resolve_discovery_url(&provider.base_url)?;
    let mut headers = Fields::new();
    headers.append("accept", b"application/json".to_vec());
    apply_auth_and_identity(&provider, protocol, &mut headers);

    let net_options = net_options_for_headers(&headers);
    let response = host.http_start(
        Request {
            method: "GET".to_owned(),
            url,
            headers,
            body: Vec::new(),
        },
        &net_options,
    )?;
    let value = connection_check::read_json(&response)?;
    if !value.get("data").is_some_and(Value::is_array) {
        return Err(connection_check::invalid_response(
            "model list has no data array",
        ));
    }
    let verified = if setting(&provider, "apiKey").is_some() {
        ConnectionCheckVerification::Credentials
    } else {
        ConnectionCheckVerification::Endpoint
    };
    Ok(ConnectionCheckResponse { verified })
}

pub fn execute(
    host: &GuestHost,
    operation: Operation,
    channel: &str,
    input: OperationInput,
) -> Result<OperationOutput, PluginError> {
    match input {
        OperationInput::Infer { provider, request } if operation == Operation::Infer => {
            check_provider(channel, &provider)?;
            execute_inference(host, &provider, request)
        }
        OperationInput::Discover { provider, .. } if operation == Operation::Discover => {
            check_provider(channel, &provider)?;
            discover(host, &provider)
        }
        OperationInput::Search { provider, request } if operation == Operation::Search => {
            check_provider(channel, &provider)?;
            web_search::execute_search(host, &provider, request)
        }
        other => Err(common::unsupported(
            other.operation().as_str(),
            VENDOR_ID,
            channel,
        )),
    }
}

pub fn descriptor() -> VendorDescriptor {
    let capabilities = BTreeSet::from([
        Capability::Infer,
        Capability::ModelDiscovery,
        Capability::Search,
    ]);
    VendorDescriptor {
        egress_shapes: Vec::new(),
        vendor_id: VENDOR_ID.into(),
        version: Version::parse(env!("CARGO_PKG_VERSION"))
            .expect("package version must be valid semver"),
        display_name: "自定义客户端中转 (Custom UA)".into(),
        icon_svg: None,
        description: Some(
            "OpenAI / Anthropic 兼容中转插件，支持同步自官方插件的 User-Agent 与伴随请求头、Open Responses 中转兼容清洗及联网搜索穿透。"
                .into(),
        ),
        authors: vec!["Stravia Custom".into()],
        canonical_format_version: CANONICAL_FORMAT_VERSION,
        kind: VendorKind::Dedicated,
        supports_tool_feedback: false,
        forwards_responses_image_generation: None,
        providers: vec![ProviderDescriptor {
            provider_id: VENDOR_ID.into(),
            catalog_id: None,
            icon_svg: None,
            display_name: "自定义客户端中转 (Custom UA)".into(),
            description: Some(
                "支持自定义 User-Agent（内置 Claude Code / Codex / OpenCode / Antigravity / Kiro / Command Code 等最新预设）、附加请求头与官 Key 渠道联网搜索穿透。"
                    .into(),
            ),
            channels: vec![ChannelDescriptor {
                id: CHANNEL_ID.into(),
                catalog_id: None,
                name: messages::default_channel(),
                description: None,
                auth: None,
                protocol: Some("openai-compatible".into()),
                protocols: Vec::new(),
                static_protocol: None,
                default_base_url: Some(DEFAULT_BASE_URL.into()),
                default_models_source: None,
                consumes_catalog_models: false,
                capabilities: capabilities.clone(),
                client_header_names: BTreeSet::new(),
                model_capabilities: BTreeSet::new(),
            }],
            capabilities,
            image_reference_limits: BTreeMap::new(),
            default_image_reference_limit: None,
            supports_transparent_image_background: false,
            website: None,
            implementation: None,
            config_groups: vec![
                ConfigGroup {
                    id: "credentials".into(),
                    label: messages::credentials_group(),
                    generator: None,
                },
                ConfigGroup {
                    id: "client".into(),
                    label: messages::client_group(),
                    generator: None,
                },
            ],
            config_fields: vec![
                ConfigField {
                    key: "apiKey".into(),
                    label: messages::api_key(),
                    description: Some(messages::api_key_description()),
                    kind: ConfigFieldKind::String { multiline: false },
                    required: false,
                    default_json: None,
                    group: Some("credentials".into()),
                    secret: true,
                    min: None,
                    max: None,
                    max_length: Some(16_384),
                    pattern: None,
                    visible_when: None,
                },
                ConfigField {
                    key: "protocolMode".into(),
                    label: messages::protocol_mode(),
                    description: Some(messages::protocol_mode_description()),
                    kind: ConfigFieldKind::Enum {
                        options: vec![
                            EnumOption {
                                value: "openai-chat".into(),
                                label: messages::protocol_openai_chat(),
                            },
                            EnumOption {
                                value: "openai-responses".into(),
                                label: messages::protocol_openai_responses(),
                            },
                            EnumOption {
                                value: "anthropic-messages".into(),
                                label: messages::protocol_anthropic(),
                            },
                        ],
                    },
                    required: true,
                    default_json: Some(json!("openai-chat")),
                    group: Some("client".into()),
                    secret: false,
                    min: None,
                    max: None,
                    max_length: None,
                    pattern: None,
                    visible_when: None,
                },
                ConfigField {
                    key: "userAgentPreset".into(),
                    label: messages::ua_preset(),
                    description: Some(messages::ua_preset_description()),
                    kind: ConfigFieldKind::Enum {
                        options: vec![
                            EnumOption {
                                value: "claude-code".into(),
                                label: messages::ua_preset_claude_code(),
                            },
                            EnumOption {
                                value: "codex".into(),
                                label: messages::ua_preset_codex(),
                            },
                            EnumOption {
                                value: "opencode".into(),
                                label: messages::ua_preset_opencode(),
                            },
                            EnumOption {
                                value: "antigravity".into(),
                                label: messages::ua_preset_antigravity(),
                            },
                            EnumOption {
                                value: "kiro".into(),
                                label: messages::ua_preset_kiro(),
                            },
                            EnumOption {
                                value: "command-code".into(),
                                label: messages::ua_preset_command_code(),
                            },
                            EnumOption {
                                value: "deepseek-harness".into(),
                                label: messages::ua_preset_deepseek_harness(),
                            },
                            EnumOption {
                                value: "pi".into(),
                                label: messages::ua_preset_pi(),
                            },
                            EnumOption {
                                value: "custom".into(),
                                label: messages::ua_preset_custom(),
                            },
                        ],
                    },
                    required: true,
                    default_json: Some(json!("claude-code")),
                    group: Some("client".into()),
                    secret: false,
                    min: None,
                    max: None,
                    max_length: None,
                    pattern: None,
                    visible_when: None,
                },
                ConfigField {
                    key: "customUserAgent".into(),
                    label: messages::custom_ua(),
                    description: Some(messages::custom_ua_description()),
                    kind: ConfigFieldKind::String { multiline: false },
                    required: false,
                    default_json: None,
                    group: Some("client".into()),
                    secret: false,
                    min: None,
                    max: None,
                    max_length: Some(1024),
                    pattern: None,
                    visible_when: None,
                },
                ConfigField {
                    key: "extraHeaders".into(),
                    label: messages::extra_headers(),
                    description: Some(messages::extra_headers_description()),
                    kind: ConfigFieldKind::String { multiline: true },
                    required: false,
                    default_json: None,
                    group: Some("client".into()),
                    secret: false,
                    min: None,
                    max: None,
                    max_length: Some(8192),
                    pattern: None,
                    visible_when: None,
                },
                ConfigField {
                    key: "webSearchMode".into(),
                    label: messages::web_search_mode(),
                    description: Some(messages::web_search_mode_description()),
                    kind: ConfigFieldKind::Enum {
                        options: vec![
                            EnumOption {
                                value: "disabled".into(),
                                label: messages::web_search_disabled(),
                            },
                            EnumOption {
                                value: "openai-responses".into(),
                                label: messages::web_search_openai_responses(),
                            },
                            EnumOption {
                                value: "deepseek-responses".into(),
                                label: messages::web_search_deepseek_responses(),
                            },
                            EnumOption {
                                value: "anthropic-messages".into(),
                                label: messages::web_search_anthropic_messages(),
                            },
                        ],
                    },
                    required: true,
                    default_json: Some(json!("disabled")),
                    group: Some("client".into()),
                    secret: false,
                    min: None,
                    max: None,
                    max_length: None,
                    pattern: None,
                    visible_when: None,
                },
            ],
            network: NetworkDeclaration::default(),
            data_compat: DataCompatibility::default(),
        }],
    }
}

#[cfg(target_arch = "wasm32")]
struct CustomUaVendor;

#[cfg(target_arch = "wasm32")]
impl VendorGuest for CustomUaVendor {
    fn descriptor() -> VendorDescriptor {
        descriptor()
    }

    fn check_connection(
        host: &GuestHost,
        channel: &str,
        provider: ProviderSnapshot,
    ) -> Result<ConnectionCheckResponse, PluginError> {
        check_connection(host, channel, provider)
    }

    fn select_protocol(
        operation: Operation,
        channel: &str,
        provider: &ProviderSnapshot,
        request: &AiRequest,
    ) -> Result<String, PluginError> {
        select_protocol(operation, channel, provider, request)
    }

    fn execute(
        host: &GuestHost,
        operation: Operation,
        channel: &str,
        input: OperationInput,
    ) -> Result<OperationOutput, PluginError> {
        execute(host, operation, channel, input)
    }
}

#[cfg(target_arch = "wasm32")]
stravia_vendor_sdk::export_vendor!(CustomUaVendor);

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(options: BTreeMap<String, Value>) -> ProviderSnapshot {
        ProviderSnapshot {
            provider_id: VENDOR_ID.into(),
            channel: CHANNEL_ID.into(),
            base_url: "https://relay.example.com/v1".into(),
            protocol: "openai-compatible".into(),
            options,
            credentials: BTreeMap::from([("apiKey".into(), json!("sk-test"))]),
            model: Some("test-model".into()),
            operation_metadata: BTreeMap::new(),
            client_headers: Vec::new(),
            model_metadata: None,
        }
    }

    fn header_val<'a>(headers: &'a Fields, name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
            .and_then(|f| std::str::from_utf8(&f.bytes).ok())
    }

    #[test]
    fn descriptor_is_valid() {
        let desc = descriptor();
        assert_eq!(desc.vendor_id, VENDOR_ID);
        assert_eq!(desc.providers.len(), 1);
        assert_eq!(desc.providers[0].channels.len(), 1);
        assert!(desc.providers[0].capabilities.contains(&Capability::Search));
        assert!(
            desc.providers[0]
                .config_fields
                .iter()
                .any(|f| f.key == "webSearchMode")
        );
    }

    #[test]
    fn claude_code_and_codex_presets_include_official_ua_and_companion_headers() {
        let cc = snapshot(BTreeMap::from([
            ("protocolMode".into(), json!("anthropic-messages")),
            ("userAgentPreset".into(), json!("claude-code")),
        ]));
        let mut cc_headers = Fields::new();
        apply_auth_and_identity(&cc, ANTHROPIC_PROTOCOL, &mut cc_headers);
        assert_eq!(header_val(&cc_headers, "user-agent"), Some(CLAUDE_CODE_UA));
        assert!(CLAUDE_CODE_UA.contains("2.1.346"));
        assert_eq!(header_val(&cc_headers, "x-app"), Some("cli"));
        assert_eq!(
            header_val(&cc_headers, "x-stainless-package-version"),
            Some(CLAUDE_CODE_SDK_VERSION)
        );

        let codex = snapshot(BTreeMap::from([
            ("protocolMode".into(), json!("openai-responses")),
            ("userAgentPreset".into(), json!("codex")),
        ]));
        let mut codex_headers = Fields::new();
        apply_auth_and_identity(&codex, OPEN_RESPONSES_PROTOCOL, &mut codex_headers);
        assert_eq!(header_val(&codex_headers, "user-agent"), Some(CODEX_UA));
        assert_eq!(header_val(&codex_headers, "originator"), Some(CODEX_ORIGINATOR));
        assert_eq!(header_val(&codex_headers, "version"), Some(CODEX_CLIENT_VERSION));
    }

    #[test]
    fn extra_headers_override_preset_headers_case_insensitively() {
        let mut opts = BTreeMap::new();
        opts.insert("userAgentPreset".into(), Value::String("codex".into()));
        opts.insert(
            "extraHeaders".into(),
            Value::String(r#"{"User-Agent":"override-ua/2.0","Originator":"custom-orig"}"#.into()),
        );
        let provider = snapshot(opts);
        let mut headers = Fields::new();
        apply_auth_and_identity(&provider, OPENAI_CHAT_PROTOCOL, &mut headers);
        let ua_count = headers
            .iter()
            .filter(|f| f.name.eq_ignore_ascii_case("user-agent"))
            .count();
        assert_eq!(ua_count, 1);
        assert_eq!(header_val(&headers, "user-agent"), Some("override-ua/2.0"));
        assert_eq!(header_val(&headers, "originator"), Some("custom-orig"));
    }

    #[test]
    fn custom_ua_and_extra_headers_override_presets() {
        let p = snapshot(BTreeMap::from([
            ("userAgentPreset".into(), json!("codex")),
            ("customUserAgent".into(), json!("my-custom-agent/9.9")),
            ("extraHeaders".into(), json!("version: 9.9.9\nx-trace: abc")),
        ]));
        let mut headers = Fields::new();
        apply_auth_and_identity(&p, OPEN_RESPONSES_PROTOCOL, &mut headers);
        assert_eq!(header_val(&headers, "user-agent"), Some("my-custom-agent/9.9"));
        assert_eq!(header_val(&headers, "version"), Some("9.9.9"));
        assert_eq!(header_val(&headers, "originator"), Some(CODEX_ORIGINATOR));
        assert_eq!(header_val(&headers, "x-trace"), Some("abc"));

        let json_p = snapshot(BTreeMap::from([
            ("userAgentPreset".into(), json!("codex")),
            (
                "extraHeaders".into(),
                json!(r#"{"x-relay-tag": "vip-1", "version": "8.8.8", "x-tier": 2, "x-flag": true}"#),
            ),
        ]));
        let mut json_headers = Fields::new();
        apply_auth_and_identity(&json_p, OPEN_RESPONSES_PROTOCOL, &mut json_headers);
        assert_eq!(header_val(&json_headers, "x-relay-tag"), Some("vip-1"));
        assert_eq!(header_val(&json_headers, "version"), Some("8.8.8"));
        assert_eq!(header_val(&json_headers, "x-tier"), Some("2"));
        assert_eq!(header_val(&json_headers, "x-flag"), Some("true"));
    }

    #[test]
    fn resolve_endpoint_url_honors_hash_disable_and_exact_suffix() {
        assert_eq!(
            resolve_endpoint_url("https://relay.example.com/custom/chat#", "/v1/chat/completions").unwrap(),
            "https://relay.example.com/custom/chat"
        );
        assert_eq!(
            resolve_endpoint_url("https://relay.example.com/v1/responses", "/v1/responses").unwrap(),
            "https://relay.example.com/v1/responses"
        );
        assert_eq!(
            resolve_endpoint_url("https://relay.example.com/v4/", "/v1/chat/completions").unwrap(),
            "https://relay.example.com/v4/chat/completions"
        );
        assert_eq!(
            resolve_discovery_url("https://relay.example.com/v1#").unwrap(),
            "https://relay.example.com/v1/models"
        );
    }

    #[test]
    fn discovery_adds_search_capability_only_when_web_search_enabled() {
        let payload = json!({ "data": [{ "id": "deepseek-v4.1-flash-1214" }] });
        let disabled = build_discovered_models(&payload, false);
        assert!(disabled[0].capabilities.is_empty());
        assert_eq!(
            disabled[0].metadata.get("modalities"),
            Some(&json!({ "input": ["text"], "output": ["text"] }))
        );

        let enabled = build_discovered_models(&payload, true);
        assert_eq!(enabled[0].capabilities, vec!["infer", "search"]);
    }
}
