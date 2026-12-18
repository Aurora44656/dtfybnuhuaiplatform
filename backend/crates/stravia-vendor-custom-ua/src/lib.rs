//! 自定义客户端 User-Agent 与附加请求头供应商插件。
//!
//! 适用于仅允许主流 Coding CLI（如 Claude Code、Codex、OpenCode、DeepSeek Harness、Pi 等）
//! 访问的 OpenAI / Anthropic 兼容中转站，支持自由切换协议、选择 UA 预设或手动填写任意
//! `User-Agent` 及附加 HTTP 请求头，并全链路透传至对话推理、模型发现与连接检测。

mod messages {
    include!(concat!(env!("OUT_DIR"), "/messages.rs"));
}

mod responses_normalizer;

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
const OPEN_RESPONSES_PROTOCOL: &str = "open-responses/responses/2026-04-24";
const ANTHROPIC_PROTOCOL: &str = "anthropic-messages/messages/2023-06-01";

fn setting<'a>(provider: &'a ProviderSnapshot, key: &str) -> Option<&'a str> {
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

fn resolved_user_agent(provider: &ProviderSnapshot) -> Option<String> {
    if let Some(custom) = setting(provider, "customUserAgent") {
        return Some(custom.to_owned());
    }
    match setting(provider, "userAgentPreset").unwrap_or("claude-code") {
        "claude-code" => Some("claude-cli/2.1.323 (external, cli)".to_owned()),
        "codex" => Some("codex_cli_rs/0.172.0".to_owned()),
        "opencode" => Some("opencode/latest/2.4.2/cli".to_owned()),
        "deepseek-harness" => Some("deepseek-harness/1.0.0".to_owned()),
        "pi" => Some("pi-coding-agent/1.0.0".to_owned()),
        _ => None,
    }
}

fn set_header(headers: &mut Fields, name: &str, value: String) {
    headers.remove(name);
    headers.append(name, value.into_bytes());
}

fn apply_auth_and_identity(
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

    if let Some(ua) = resolved_user_agent(provider) {
        set_header(headers, "user-agent", ua);
    }

    if let Some(extra) = setting(provider, "extraHeaders") {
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

fn net_options_for_headers(headers: &Fields) -> net::Options {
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
        headers.append("accept", b"*/*".to_vec());
    }
    apply_auth_and_identity(provider, protocol, &mut headers);

    let url = common::endpoint_url(&provider.base_url, &encoded.path)?;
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

fn discover(host: &GuestHost, provider: &ProviderSnapshot) -> Result<OperationOutput, PluginError> {
    let protocol = resolved_protocol(provider);
    let url = common::model_discovery_url(&provider.base_url)?;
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
    let models = value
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
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let mut metadata = BTreeMap::new();
            if let Some(modalities) = entry.get("modalities").filter(|v| v.is_object()) {
                metadata.insert("modalities".to_owned(), modalities.clone());
            } else {
                metadata.insert(
                    "modalities".to_owned(),
                    json!({ "input": ["text"], "output": ["text"] }),
                );
            }
            Some(DiscoveredModel {
                id: id.to_owned(),
                display_name: display_name.to_owned(),
                family: None,
                selector: None,
                capabilities: Vec::new(),
                metadata,
            })
        })
        .collect();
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
    let url = common::model_discovery_url(&provider.base_url)?;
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
        other => Err(common::unsupported(
            other.operation().as_str(),
            VENDOR_ID,
            channel,
        )),
    }
}

pub fn descriptor() -> VendorDescriptor {
    let capabilities = BTreeSet::from([Capability::Infer, Capability::ModelDiscovery]);
    VendorDescriptor {
        egress_shapes: Vec::new(),
        vendor_id: VENDOR_ID.into(),
        version: Version::parse(env!("CARGO_PKG_VERSION"))
            .expect("package version must be valid semver"),
        display_name: "自定义客户端中转 (Custom UA)".into(),
        icon_svg: None,
        description: Some(
            "OpenAI / Anthropic 兼容中转插件，支持自定义 User-Agent 预设与附加 HTTP 请求头。"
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
                "支持自定义 User-Agent（内置 Claude Code / Codex / OpenCode / DeepSeek Harness / Pi 等预设）与附加请求头。"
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

    #[test]
    fn descriptor_is_valid() {
        let desc = descriptor();
        assert_eq!(desc.vendor_id, VENDOR_ID);
        assert_eq!(desc.providers.len(), 1);
        assert_eq!(desc.providers[0].channels.len(), 1);
        assert!(!desc.providers[0].config_fields.is_empty());
    }

    #[test]
    fn headers_always_match_response_decoding() {
        let provider = ProviderSnapshot {
            provider_id: VENDOR_ID.into(),
            channel: CHANNEL_ID.into(),
            base_url: "https://relay.example.com/v1".into(),
            protocol: "openai-compatible".into(),
            options: BTreeMap::from([
                ("protocolMode".into(), json!("openai-chat")),
                ("userAgentPreset".into(), json!("claude-code")),
                ("extraHeaders".into(), json!("x-app: cli")),
            ]),
            credentials: BTreeMap::from([("apiKey".into(), json!("sk-test"))]),
            model: Some("deepseek-v4.1-flash-1017".into()),
            model_metadata: None,
            client_headers: Vec::new(),
            operation_metadata: BTreeMap::new(),
        };
        let mut headers = Fields::new();
        apply_auth_and_identity(&provider, OPENAI_CHAT_PROTOCOL, &mut headers);
        assert!(headers.iter().any(|f| f.name.eq_ignore_ascii_case("accept-encoding")));
        assert!(headers.iter().any(|f| f.name.eq_ignore_ascii_case("user-agent") && f.bytes == b"claude-cli/2.1.323 (external, cli)"));
        assert!(headers.iter().any(|f| f.name.eq_ignore_ascii_case("x-app") && f.bytes == b"cli"));
        let opts = net_options_for_headers(&headers);
        assert!(opts.iter().any(|(k, v)| k == net::keys::RESPONSE_DECODING && v.contains("gzip")));
    }
}
