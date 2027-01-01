use super::*;

fn reject_removed_proxy_setting(key: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !matches!(
            key,
            "proxy_enabled"
                | "proxy_url"
                | "proxy_bypass"
                | "proxy_force_http1"
                | "update_use_proxy"
        ),
        "removed proxy setting; use outbound_proxy or update_proxy_mode instead"
    );
    Ok(())
}

fn reject_managed_or_reserved_setting(key: &str) -> anyhow::Result<()> {
    if key == "vendor_plugin_auto_update" {
        anyhow::bail!("removed setting; set auto_update on the plugin source instead");
    }
    if key == "vendor_plugin_auto_update_revision"
        || key.starts_with("vendor_plugin_auto_update_status:")
        || key.starts_with(crate::account_preferences::KEY_PREFIX)
        || key == "artifact_upload_signing_key"
        || key == stravia_worker::INSTANCE_ID_KEY
        || key == stravia_worker::WORKER_HUB_CREDENTIALS_KEY_SETTING
    {
        anyhow::bail!("reserved internal setting");
    }
    if key == stravia_worker::WORKER_HUB_CREDENTIALS_KEY {
        anyhow::bail!("worker_hub_credentials is managed through the worker hub credentials API");
    }
    if key == stravia_worker::WORKER_DOWNLOAD_SETTINGS_KEY {
        anyhow::bail!(
            "worker_download_settings is managed through the worker download settings API"
        );
    }
    if key == stravia_core::storage::CUSTOM_CURRENCY_SETTING_KEY {
        anyhow::bail!("custom_currency is managed through the currency API");
    }
    if key == stravia_core::platform_llm::SETTINGS_KEY {
        anyhow::bail!("platform_llm_config is managed through the platform LLM API");
    }
    if key == crate::updates::UPDATE_CHANNEL_KEY {
        anyhow::bail!("product_update_channel is managed through the updates API");
    }
    reject_removed_proxy_setting(key)?;
    if key == stravia_credential_protection::policy::DISABLED_RULES_KEY {
        anyhow::bail!("{key} is managed through the credential rules API");
    }
    if key == "history_recall_enabled" {
        anyhow::bail!("removed setting; configure history recall on the API key instead");
    }
    Ok(())
}

impl AdminService {
    // ── Settings ──

    /// Read a public instance setting, rejecting reserved keys.
    pub async fn get_setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        reject_managed_or_reserved_setting(key)?;
        if key == stravia_core::outbound_proxy::SETTINGS_KEY {
            let config = stravia_core::outbound_proxy::OutboundProxySettings::load(
                self.gw.storage.settings(),
            )
            .await?;
            return Ok(Some(serde_json::to_string(&config)?));
        }
        if key == stravia_core::outbound_proxy::UPDATE_PROXY_MODE_KEY {
            return Ok(Some(
                stravia_core::outbound_proxy::update_proxy_mode(self.gw.storage.settings())
                    .await?
                    .as_str()
                    .to_owned(),
            ));
        }
        let value = self.gw.storage.settings().get(key).await?;
        if key == stravia_core::Gateway::MODELS_LIST_AVAILABLE_ONLY_SETTING_KEY {
            let enabled = value.as_deref().map(str::trim) == Some("true");
            return Ok(Some(if enabled { "true" } else { "false" }.to_owned()));
        }
        if key == stravia_core::daily_token_quota::SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS {
            let map = stravia_core::daily_token_quota::parse_route_spillover_thresholds(
                value.as_deref(),
            );
            return Ok(Some(serde_json::to_string(&map)?));
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS {
            let ms = value
                .as_deref()
                .and_then(|raw| stravia_core::connect_timeout::parse_connect_timeout_ms(raw).ok())
                .unwrap_or(stravia_core::connect_timeout::DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS);
            return Ok(Some(ms.to_string()));
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS {
            let map = stravia_core::connect_timeout::parse_provider_connect_timeouts(
                value.as_deref(),
            );
            return Ok(Some(serde_json::to_string(&map)?));
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_UPSTREAM_CONNECT_RETRY_DELAY_MS {
            let ms = value
                .as_deref()
                .and_then(|raw| stravia_core::connect_timeout::parse_connect_retry_delay_ms(raw).ok())
                .unwrap_or(stravia_core::connect_timeout::DEFAULT_UPSTREAM_CONNECT_RETRY_DELAY_MS);
            return Ok(Some(ms.to_string()));
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS {
            let attempts = value
                .as_deref()
                .and_then(|raw| {
                    stravia_core::connect_timeout::parse_connect_retry_max_attempts(raw).ok()
                })
                .unwrap_or(
                    stravia_core::connect_timeout::DEFAULT_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS,
                );
            return Ok(Some(attempts.to_string()));
        }
        if key == stravia_core::Gateway::PLATFORM_TOOL_DISPLAY_SETTING_KEY {
            let display = value
                .as_deref()
                .map(str::trim)
                .and_then(stravia_runtime_contract::hook::PlatformToolDisplay::parse)
                .unwrap_or_default();
            return Ok(Some(display.as_str().to_owned()));
        }
        if key == stravia_core::rpm::SETTINGS_KEY {
            let config = stravia_core::rpm::RpmConfig::from_setting(value.as_deref())?;
            return Ok(Some(serde_json::to_string(&config)?));
        }
        if key == "artifact_settings" {
            return value
                .map(|value| {
                    let settings = stravia_core::Gateway::parse_artifact_settings(Some(&value))?;
                    Ok(serde_json::to_string(&settings)?)
                })
                .transpose();
        }
        Ok(value)
    }

    /// Validate and save a public instance setting, rejecting reserved keys.
    /// Clearing the artifact client address disables temporary uploads and client relay links.
    pub async fn set_setting(&self, key: &str, value: &str) -> anyhow::Result<()> {
        reject_managed_or_reserved_setting(key)?;
        if key == stravia_core::outbound_proxy::SETTINGS_KEY {
            let mut config =
                stravia_core::outbound_proxy::OutboundProxySettings::from_setting(Some(value))?;
            config.normalize();
            config.validate()?;

            let previous = stravia_core::outbound_proxy::OutboundProxySettings::load(
                self.gw.storage.settings(),
            )
            .await?;
            let next_ids: std::collections::HashSet<&str> = config
                .proxies
                .iter()
                .map(|entry| entry.id.as_str())
                .collect();
            let removed: Vec<&stravia_core::outbound_proxy::OutboundProxyEntry> = previous
                .proxies
                .iter()
                .filter(|entry| !next_ids.contains(entry.id.as_str()))
                .collect();
            if !removed.is_empty() {
                let providers = self.gw.storage.providers().list().await?;
                let web_providers = match self.gw.storage.web_providers() {
                    Some(store) => store.list().await?,
                    None => Vec::new(),
                };
                let web_access_settings = match self.gw.storage.web_providers() {
                    Some(store) => store.load_settings().await?,
                    None => Default::default(),
                };
                let update_mode =
                    stravia_core::outbound_proxy::update_proxy_mode(self.gw.storage.settings())
                        .await?;
                for entry in removed {
                    let mut consumers = Vec::new();
                    for provider in &providers {
                        if provider.proxy_mode == entry.id {
                            consumers.push(provider.name.clone());
                        }
                    }
                    for wp in &web_providers {
                        if wp.proxy_mode == entry.id {
                            consumers.push(wp.name.clone());
                        }
                    }
                    if web_access_settings.fetch_proxy_mode == entry.id {
                        consumers.push("Web Fetch".to_owned());
                    }
                    if update_mode.proxy_id() == Some(entry.id.as_str()) {
                        consumers.push("Product Updates".to_owned());
                    }
                    if !consumers.is_empty() {
                        anyhow::bail!(
                            "Cannot delete proxy \"{}\": currently used by {}",
                            entry.display_name(),
                            consumers.join(", ")
                        );
                    }
                }
            }

            return self
                .gw
                .storage
                .settings()
                .set(key, &serde_json::to_string(&config)?)
                .await;
        }
        if key == stravia_core::outbound_proxy::UPDATE_PROXY_MODE_KEY {
            let selection = stravia_core::outbound_proxy::ProxySelection::parse(value)?;
            if let Some(proxy_id) = selection.proxy_id() {
                let proxies = stravia_core::outbound_proxy::OutboundProxySettings::load(
                    self.gw.storage.settings(),
                )
                .await?;
                anyhow::ensure!(
                    proxies.find(proxy_id).is_some(),
                    "selected outbound proxy does not exist"
                );
            }
            return self
                .gw
                .storage
                .settings()
                .set(key, selection.as_str())
                .await;
        }
        if key == stravia_core::media_generation::config::SETTINGS_KEY {
            self.update_media_generation_config(serde_json::from_str(value)?)
                .await?;
            return Ok(());
        }
        if key == stravia_core::rpm::SETTINGS_KEY {
            let _save = stravia_core::rpm::CONFIG_WRITE.lock().await;
            let config = stravia_core::rpm::RpmConfig::from_setting(Some(value))?;
            self.gw
                .storage
                .settings()
                .set(key, &serde_json::to_string(&config)?)
                .await?;
            self.gw.rpm_admission.configure(config);
            stravia_core::storage::bump_config_epoch(self.gw.storage.settings()).await?;
            return Ok(());
        }
        if key == "artifact_settings" {
            // Serialize the persisted configuration and the live backend cutover together.
            static SAVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _save = SAVE.lock().await;
            let settings: stravia_core::agent::artifact::ArtifactSettings =
                serde_json::from_str(value)?;
            // 允许清空地址以停止临时上传。首次设置和依赖下载链接的生成请求仍须提供地址。
            settings.validate()?;
            let previous = self.gw.storage.settings().get(key).await?;
            let previous: stravia_core::agent::artifact::ArtifactSettings = previous
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?
                .unwrap_or_default();
            let store = self
                .gw
                .artifact_store()
                .ok_or_else(|| anyhow::anyhow!("artifact storage unavailable"))?;
            store.configure(&settings).await?;
            if let Err(error) = self
                .gw
                .storage
                .settings()
                .set(key, &serde_json::to_string(&settings)?)
                .await
            {
                store.configure(&previous).await?;
                return Err(error);
            }
            return Ok(());
        }
        if key == stravia_core::Gateway::PLATFORM_TOOL_DISPLAY_SETTING_KEY {
            let Some(display) =
                stravia_runtime_contract::hook::PlatformToolDisplay::parse(value.trim())
            else {
                anyhow::bail!("platform_tool_display must be auto or off");
            };
            return self.gw.storage.settings().set(key, display.as_str()).await;
        }
        if key == stravia_core::Gateway::MODELS_LIST_AVAILABLE_ONLY_SETTING_KEY {
            let trimmed = value.trim();
            if !matches!(trimmed, "true" | "false") {
                anyhow::bail!("models_list_available_only must be true or false");
            }
            return self.gw.storage.settings().set(key, trimmed).await;
        }
        if key == stravia_core::daily_token_quota::SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS {
            let map: std::collections::BTreeMap<String, u8> = serde_json::from_str(value)
                .map_err(|_| {
                    anyhow::anyhow!("route_spillover_thresholds must be a JSON object of route_id -> 1..=100")
                })?;
            for (route_id, pct) in &map {
                anyhow::ensure!(
                    !route_id.trim().is_empty(),
                    "route_spillover_thresholds contains an empty route_id"
                );
                anyhow::ensure!(
                    (1..=100).contains(pct),
                    "spillover threshold for route {route_id} must be between 1 and 100"
                );
            }
            return self
                .gw
                .storage
                .settings()
                .set(key, &serde_json::to_string(&map)?)
                .await;
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS {
            let ms = stravia_core::connect_timeout::parse_connect_timeout_ms(value)?;
            return self
                .gw
                .storage
                .settings()
                .set(key, &ms.to_string())
                .await;
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS {
            let map = stravia_core::connect_timeout::parse_provider_connect_timeouts_strict(value)?;
            return self
                .gw
                .storage
                .settings()
                .set(key, &serde_json::to_string(&map)?)
                .await;
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_UPSTREAM_CONNECT_RETRY_DELAY_MS {
            let ms = stravia_core::connect_timeout::parse_connect_retry_delay_ms(value)?;
            return self
                .gw
                .storage
                .settings()
                .set(key, &ms.to_string())
                .await;
        }
        if key == stravia_core::connect_timeout::SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS {
            let attempts = stravia_core::connect_timeout::parse_connect_retry_max_attempts(value)?;
            return self
                .gw
                .storage
                .settings()
                .set(key, &attempts.to_string())
                .await;
        }
        if key == "reversible_redaction_enabled" && !matches!(value, "true" | "false") {
            anyhow::bail!("reversible_redaction_enabled must be true or false");
        }
        let retention_days =
            if key == "log_retention_days" {
                Some(value.parse::<u32>().map_err(|_| {
                    anyhow::anyhow!("log_retention_days must be a positive integer")
                })?)
            } else {
                None
            };
        if let Some(days) = retention_days {
            anyhow::ensure!(
                days >= stravia_core::history_retention::MIN_RETENTION_DAYS,
                "log_retention_days must be at least {}",
                stravia_core::history_retention::MIN_RETENTION_DAYS
            );
        }
        self.gw.storage.settings().set(key, value).await?;
        if let Some(days) = retention_days {
            self.gw.retention().set_days(days);
            self.gw.observation.apply_retention_change().await?;
            self.gw.sweep_history().await?;
        }
        Ok(())
    }

    pub fn describe_system_proxy(&self) -> stravia_core::outbound_proxy::SystemProxySummary {
        stravia_core::outbound_proxy::describe_system_proxy(self.gw.config.system_proxy_source)
    }

    pub async fn probe_outbound_proxy(
        &self,
        request: stravia_core::outbound_proxy::ProxyIpProbeRequest,
    ) -> anyhow::Result<stravia_core::outbound_proxy::ProxyIpProbeResult> {
        let resolved = if let Some(url) = request
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            stravia_core::outbound_proxy::validate_proxy_url(url)?;
            stravia_core::outbound_proxy::ResolvedOutboundProxy::Explicit {
                url: url.to_owned(),
                force_http1: false,
            }
        } else {
            let mode = request
                .proxy_mode
                .as_deref()
                .unwrap_or(stravia_core::outbound_proxy::PROXY_MODE_SYSTEM);
            self.gw.vendor_proxy_snapshot(mode).await?
        };
        stravia_core::outbound_proxy::probe_proxy_ai_ips(&resolved).await
    }

    // ── Provider Daily Token Quotas ──

    pub async fn list_provider_daily_token_quotas(
        &self,
    ) -> anyhow::Result<
        std::collections::BTreeMap<
            String,
            stravia_core::daily_token_quota::ProviderDailyTokenQuotaStatus,
        >,
    > {
        let quotas =
            stravia_core::daily_token_quota::load_provider_daily_token_quotas(&self.gw.storage)
                .await?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut out = std::collections::BTreeMap::new();
        for (provider_id, cfg) in quotas {
            let status = stravia_core::daily_token_quota::evaluate_provider_daily_token_quota(
                &self.gw.storage,
                &provider_id,
                &cfg,
                now_ms,
            )
            .await?;
            out.insert(provider_id, status);
        }
        Ok(out)
    }

    pub async fn get_provider_daily_token_quota(
        &self,
        provider_id: &str,
    ) -> anyhow::Result<stravia_core::daily_token_quota::ProviderDailyTokenQuotaStatus> {
        let _ = self.get_provider(provider_id).await?;
        let quotas =
            stravia_core::daily_token_quota::load_provider_daily_token_quotas(&self.gw.storage)
                .await?;
        let cfg = quotas.get(provider_id).cloned().unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis();
        stravia_core::daily_token_quota::evaluate_provider_daily_token_quota(
            &self.gw.storage,
            provider_id,
            &cfg,
            now_ms,
        )
        .await
    }

    pub async fn set_provider_daily_token_quota(
        &self,
        provider_id: &str,
        config: stravia_core::daily_token_quota::ProviderDailyTokenQuotaConfig,
    ) -> anyhow::Result<stravia_core::daily_token_quota::ProviderDailyTokenQuotaStatus> {
        let _ = self.get_provider(provider_id).await?;
        config.validate()?;
        let mut quotas =
            stravia_core::daily_token_quota::load_provider_daily_token_quotas(&self.gw.storage)
                .await?;
        quotas.insert(provider_id.to_owned(), config.clone());
        self.gw
            .storage
            .settings()
            .set(
                stravia_core::daily_token_quota::SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS,
                &serde_json::to_string(&quotas)?,
            )
            .await?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        stravia_core::daily_token_quota::evaluate_provider_daily_token_quota(
            &self.gw.storage,
            provider_id,
            &config,
            now_ms,
        )
        .await
    }

    pub async fn delete_provider_daily_token_quota(
        &self,
        provider_id: &str,
    ) -> anyhow::Result<()> {
        let mut quotas =
            stravia_core::daily_token_quota::load_provider_daily_token_quotas(&self.gw.storage)
                .await?;
        if quotas.remove(provider_id).is_some() {
            self.gw
                .storage
                .settings()
                .set(
                    stravia_core::daily_token_quota::SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS,
                    &serde_json::to_string(&quotas)?,
                )
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::GatewayAdminExt;
    use stravia_core::config::GatewayConfig;
    use stravia_core::db::models::{
        CreateProvider, ProviderCredentialInput, ProviderSourceInput, UpdateProvider,
    };
    use stravia_core::gateway::Gateway;
    use stravia_core::outbound_proxy::{
        OutboundProxyEntry, OutboundProxySettings, PROXY_MODE_NONE, PROXY_MODE_SYSTEM,
        SETTINGS_KEY, UPDATE_PROXY_MODE_KEY,
    };
    use stravia_core::storage::MemoryStorage;

    #[tokio::test]
    async fn deleting_referenced_proxy_is_rejected_until_consumers_switch() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let gateway = Gateway::from_storage(
            GatewayConfig {
                data_dir: dir.path().to_path_buf(),
                catalog_base_url: None,
                ..Default::default()
            },
            Arc::new(MemoryStorage::new(vec![], vec![], vec![])),
        )
        .await?;
        let admin = gateway.admin();

        let two_proxies = serde_json::to_string(&OutboundProxySettings {
            proxies: vec![
                OutboundProxyEntry {
                    id: "us-1".into(),
                    name: "US Residential".into(),
                    url: "http://127.0.0.1:8080".into(),
                },
                OutboundProxyEntry {
                    id: "jp-1".into(),
                    name: "JP Node".into(),
                    url: "socks5h://127.0.0.1:1080".into(),
                },
            ],
        })?;
        admin.set_setting(SETTINGS_KEY, &two_proxies).await?;

        let provider = admin
            .create_provider(CreateProvider {
                name: Some("OpenAI Primary".into()),
                source: ProviderSourceInput::Custom {
                    vendor: "custom".into(),
                    channel: "default".into(),
                    protocol: Some("openai-compatible".into()),
                    base_url: "http://127.0.0.1:9".into(),
                    models_source: None,
                    static_models: None,
                },
                credential: ProviderCredentialInput::None,
                vendor_options: Default::default(),
                proxy_mode: "us-1".into(),
            })
            .await?;

        admin.set_setting(UPDATE_PROXY_MODE_KEY, "us-1").await?;
        assert!(admin.set_setting("update_use_proxy", "true").await.is_err());
        assert!(
            admin
                .set_setting(UPDATE_PROXY_MODE_KEY, "nonexistent")
                .await
                .is_err()
        );

        let only_jp = serde_json::to_string(&OutboundProxySettings {
            proxies: vec![OutboundProxyEntry {
                id: "jp-1".into(),
                name: "JP Node".into(),
                url: "socks5h://127.0.0.1:1080".into(),
            }],
        })?;
        let err = admin
            .set_setting(SETTINGS_KEY, &only_jp)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("US Residential"), "error was: {err}");
        assert!(err.contains("OpenAI Primary"), "error was: {err}");
        assert!(err.contains("Product Updates"), "error was: {err}");

        admin
            .update_provider(
                &provider.id,
                UpdateProvider {
                    proxy_mode: Some(PROXY_MODE_SYSTEM.into()),
                    ..Default::default()
                },
            )
            .await?;
        admin
            .set_setting(UPDATE_PROXY_MODE_KEY, PROXY_MODE_NONE)
            .await?;
        admin.set_setting(SETTINGS_KEY, &only_jp).await?;

        gateway.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn artifact_settings_drop_legacy_upload_switch_and_allow_clearing_address()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let gateway = Gateway::new(GatewayConfig {
            data_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .await?;
        let admin = gateway.admin();
        let legacy =
            r#"{"client_base_url":"https://client.example","upload_prompt_injection":true}"#;
        gateway
            .storage
            .settings()
            .set("artifact_settings", legacy)
            .await?;
        let current = async || -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::from_str(
                &admin.get_setting("artifact_settings").await?.unwrap(),
            )?)
        };
        let settings = current().await?;
        assert_eq!(settings["client_base_url"], "https://client.example");
        assert!(settings.get("upload_prompt_injection").is_none());
        admin
            .set_setting(
                "artifact_settings",
                r#"{"client_base_url":"","upload_prompt_injection":true}"#,
            )
            .await?;
        let cleared = current().await?;
        assert_eq!(cleared["client_base_url"], "");
        assert!(cleared.get("upload_prompt_injection").is_none());
        assert!(
            admin
                .set_setting(
                    "artifact_settings",
                    r#"{"client_base_url":"file:///local"}"#
                )
                .await
                .is_err()
        );
        gateway.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn admin_settings_api_blocks_reserved_and_managed_worker_keys() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = GatewayConfig {
            data_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        let gateway = Gateway::from_storage(
            config,
            Arc::new(MemoryStorage::new(Vec::new(), Vec::new(), Vec::new())),
        )
        .await?;
        let admin = gateway.admin();

        for key in [
            stravia_worker::INSTANCE_ID_KEY,
            stravia_worker::WORKER_HUB_CREDENTIALS_KEY,
            stravia_worker::WORKER_HUB_CREDENTIALS_KEY_SETTING,
            stravia_worker::WORKER_DOWNLOAD_SETTINGS_KEY,
        ] {
            assert!(
                admin.get_setting(key).await.is_err(),
                "get_setting({key}) must be rejected"
            );
            assert!(
                admin.set_setting(key, "override").await.is_err(),
                "set_setting({key}) must be rejected"
            );
        }

        gateway.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn quick_copy_preserves_enabled_and_daily_token_quota_and_validates_thresholds()
    -> anyhow::Result<()> {
        let make_provider = |id: &str, name: &str| stravia_core::db::models::Provider {
            id: id.to_owned(),
            name: name.to_owned(),
            vendor: Some("custom".to_owned()),
            protocol: "openai-compatible".to_owned(),
            base_url: "http://127.0.0.1:9".to_owned(),
            preset_key: None,
            channel: Some("default".to_owned()),
            models_source: None,
            static_models: None,
            api_key: "sk-orig-123".to_owned(),
            adapter_credentials: "{}".to_owned(),
            vendor_options: "{}".to_owned(),
            auth_mode: "api_key".to_owned(),
            proxy_mode: "system".to_owned(),
            cost_basis: Default::default(),
            last_test_success: None,
            last_test_at: None,
            is_enabled: true,
            credential_status: "ok".to_owned(),
            credential_invalid_at: None,
            revision: 1,
            created_at: "2026-12-29T00:00:00Z".to_owned(),
            updated_at: "2026-12-29T00:00:00Z".to_owned(),
        };

        let original = make_provider("prov-orig", "Relay Station A");
        let copied = make_provider("prov-copy", "Relay Station A (Copy)");

        let dir = tempfile::tempdir()?;
        let gateway = Gateway::from_storage(
            GatewayConfig {
                data_dir: dir.path().to_path_buf(),
                catalog_base_url: None,
                ..Default::default()
            },
            Arc::new(MemoryStorage::new(
                vec![original.clone(), copied.clone()],
                vec![],
                vec![],
            )),
        )
        .await?;
        let admin = gateway.admin();

        // Verify CopyProviderOptions defaults vs quick-copy options
        let default_opts = crate::CopyProviderOptions::default();
        assert!(!default_opts.append_targets);
        assert!(!default_opts.preserve_enabled);
        let quick_opts = crate::CopyProviderOptions {
            append_targets: true,
            preserve_enabled: true,
        };
        assert!(quick_opts.append_targets);
        assert!(quick_opts.preserve_enabled);

        // Configure 99.6M daily token quota (Beijing UTC+8 00:00, Total count mode)
        let quota_status = admin
            .set_provider_daily_token_quota(
                &original.id,
                stravia_core::daily_token_quota::ProviderDailyTokenQuotaConfig {
                    enabled: true,
                    daily_token_limit: 99_600_000,
                    count_mode: stravia_core::daily_token_quota::DailyTokenCountMode::Total,
                    reset_tz_offset_minutes: 480,
                    reset_hour: 0,
                },
            )
            .await?;
        assert!(quota_status.config.enabled);
        assert_eq!(quota_status.config.daily_token_limit, 99_600_000);
        assert_eq!(quota_status.remaining_tokens, 99_600_000);
        assert!(!quota_status.exhausted);

        // Verify daily token quota copy preserves all settings (100M+ safe i64)
        admin
            .copy_provider_daily_token_quota(&original.id, &copied.id)
            .await?;
        let copied_quota = admin.get_provider_daily_token_quota(&copied.id).await?;
        assert!(copied_quota.config.enabled);
        assert_eq!(copied_quota.config.daily_token_limit, 99_600_000);
        assert_eq!(
            copied_quota.config.count_mode,
            stravia_core::daily_token_quota::DailyTokenCountMode::Total
        );
        assert_eq!(copied_quota.config.reset_tz_offset_minutes, 480);
        assert_eq!(copied_quota.config.reset_hour, 0);

        let all_quotas = admin.list_provider_daily_token_quotas().await?;
        assert!(all_quotas.contains_key(&original.id));
        assert!(all_quotas.contains_key(&copied.id));

        // Update copied provider to 250M tokens, Net mode, UTC-5 04:00 reset
        let updated = admin
            .set_provider_daily_token_quota(
                &copied.id,
                stravia_core::daily_token_quota::ProviderDailyTokenQuotaConfig {
                    enabled: true,
                    daily_token_limit: 250_000_000,
                    count_mode: stravia_core::daily_token_quota::DailyTokenCountMode::Net,
                    reset_tz_offset_minutes: -300,
                    reset_hour: 4,
                },
            )
            .await?;
        assert_eq!(updated.config.daily_token_limit, 250_000_000);
        assert_eq!(
            updated.config.count_mode,
            stravia_core::daily_token_quota::DailyTokenCountMode::Net
        );

        // Delete restores disabled default
        admin.delete_provider_daily_token_quota(&copied.id).await?;
        let after_delete = admin.get_provider_daily_token_quota(&copied.id).await?;
        assert!(!after_delete.config.enabled);
        assert_eq!(after_delete.config.daily_token_limit, 99_600_000);

        // Invalid daily token quota rejected
        assert!(
            admin
                .set_provider_daily_token_quota(
                    &original.id,
                    stravia_core::daily_token_quota::ProviderDailyTokenQuotaConfig {
                        enabled: true,
                        daily_token_limit: 0,
                        ..Default::default()
                    },
                )
                .await
                .is_err()
        );

        // Spillover threshold setting validation (1..=100)
        let key = stravia_core::daily_token_quota::SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS;
        admin.set_setting(key, r#"{"route-1":50,"route-2":65}"#).await?;
        assert_eq!(
            admin.get_setting(key).await?.as_deref(),
            Some(r#"{"route-1":50,"route-2":65}"#)
        );
        assert!(admin.set_setting(key, r#"{"route-1":0}"#).await.is_err());
        assert!(admin.set_setting(key, r#"{"route-1":101}"#).await.is_err());

        // Bug #6: deleting a provider cleans up its daily token quota entry
        admin
            .set_provider_daily_token_quota(
                &copied.id,
                stravia_core::daily_token_quota::ProviderDailyTokenQuotaConfig {
                    enabled: true,
                    daily_token_limit: 120_000_000,
                    ..Default::default()
                },
            )
            .await?;
        assert!(
            admin
                .list_provider_daily_token_quotas()
                .await?
                .contains_key(&copied.id)
        );
        admin.delete_provider(&copied.id).await?;
        assert!(
            !admin
                .list_provider_daily_token_quotas()
                .await?
                .contains_key(&copied.id)
        );

        gateway.shutdown().await;
        Ok(())
    }
}
