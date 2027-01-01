use std::time::Duration;

use stravia_core::connect_timeout::{
    ConnectRetryPolicy, DEFAULT_UPSTREAM_CONNECT_RETRY_DELAY_MS,
    DEFAULT_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS, DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS,
    SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS, SETTING_KEY_UPSTREAM_CONNECT_RETRY_DELAY_MS,
    SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS, SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS,
    is_tcp_connect_diagnostic_message, load_connect_retry_policy,
    parse_provider_connect_timeouts, parse_provider_connect_timeouts_strict,
    resolve_effective_connect_timeout, validate_connect_retry_delay_ms,
    validate_connect_retry_max_attempts, validate_connect_timeout_ms,
};
use stravia_core::storage::{MemoryStorage, Storage};
use stravia_core::token_audit::{TokenAuditConfig, TokenAuditStore};
use stravia_runtime_contract::protocol::ir::{AiRequest, AiResponse};

#[test]
fn validates_bounds_and_zero_disable() {
    assert_eq!(validate_connect_timeout_ms(0).unwrap(), 0);
    assert_eq!(validate_connect_timeout_ms(500).unwrap(), 500);
    assert_eq!(validate_connect_timeout_ms(1_500).unwrap(), 1_500);
    assert_eq!(validate_connect_timeout_ms(60_000).unwrap(), 60_000);

    assert!(validate_connect_timeout_ms(1).is_err());
    assert!(validate_connect_timeout_ms(499).is_err());
    assert!(validate_connect_timeout_ms(60_001).is_err());
}

#[test]
fn validates_connect_retry_policy_bounds() {
    assert_eq!(validate_connect_retry_delay_ms(0).unwrap(), 0);
    assert_eq!(validate_connect_retry_delay_ms(300).unwrap(), 300);
    assert_eq!(validate_connect_retry_delay_ms(10_000).unwrap(), 10_000);
    assert!(validate_connect_retry_delay_ms(10_001).is_err());

    assert_eq!(validate_connect_retry_max_attempts(0).unwrap(), 0);
    assert_eq!(validate_connect_retry_max_attempts(5).unwrap(), 5);
    assert_eq!(validate_connect_retry_max_attempts(20).unwrap(), 20);
    assert!(validate_connect_retry_max_attempts(21).is_err());
}

#[test]
fn classifies_tcp_connect_diagnostic_messages_strictly() {
    // 严格匹配 TCP 建连超时 / 建连失败
    assert!(is_tcp_connect_diagnostic_message(
        "upstream transport failed: transport timed out"
    ));
    assert!(is_tcp_connect_diagnostic_message(
        "upstream transport failed: connection failed: connection refused"
    ));
    assert!(is_tcp_connect_diagnostic_message(
        "upstream WebSocket transport failed: transport timed out"
    ));
    assert!(is_tcp_connect_diagnostic_message(
        "upstream WebSocket transport failed: connection failed: dns error"
    ));

    // 严格排除非 TCP 建连错误
    assert!(!is_tcp_connect_diagnostic_message(
        "upstream transport failed: TLS failed: handshake eof"
    ));
    assert!(!is_tcp_connect_diagnostic_message(
        "upstream transport failed: proxy failed: 407"
    ));
    assert!(!is_tcp_connect_diagnostic_message(
        "upstream transport failed: protocol error: connection reset by peer"
    ));
    assert!(!is_tcp_connect_diagnostic_message(
        "Target did not produce a First Token before its timeout"
    ));
    assert!(!is_tcp_connect_diagnostic_message("rate limit exceeded"));
}

#[test]
fn parses_provider_overrides_strict_and_lenient() {
    let strict = parse_provider_connect_timeouts_strict(r#"{"schoolmy":1500,"relay":0}"#)
        .expect("valid map");
    assert_eq!(strict.get("schoolmy"), Some(&1_500));
    assert_eq!(strict.get("relay"), Some(&0));

    assert!(parse_provider_connect_timeouts_strict(r#"{"schoolmy":200}"#).is_err());
    assert!(parse_provider_connect_timeouts_strict(r#"{" ":1500}"#).is_err());

    let lenient = parse_provider_connect_timeouts(Some(
        r#"{"good":1500,"bad_low":100,"zero":0,"":2000}"#,
    ));
    assert_eq!(lenient.len(), 2);
    assert_eq!(lenient.get("good"), Some(&1_500));
    assert_eq!(lenient.get("zero"), Some(&0));
}

#[tokio::test]
async fn resolves_default_global_and_provider_override_precedence() {
    let storage = MemoryStorage::new(Vec::new(), Vec::new(), Vec::new());

    // 1. 未配置任何键时默认 10 秒
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("schoolmy")).await,
        Some(Duration::from_millis(DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS))
    );

    // 2. 配置全局 3 秒，未覆写的供应商继承 3 秒
    <dyn Storage>::settings(&storage)
        .set(SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS, "3000")
        .await
        .unwrap();
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("schoolmy")).await,
        Some(Duration::from_millis(3_000))
    );

    // 3. 单供应商覆写：schoolmy=1.5s，slow-upstream=0（显式禁用回退系统默认）
    <dyn Storage>::settings(&storage)
        .set(
            SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS,
            r#"{"schoolmy":1500,"slow-upstream":0}"#,
        )
        .await
        .unwrap();
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("schoolmy")).await,
        Some(Duration::from_millis(1_500))
    );
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("slow-upstream")).await,
        None
    );
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("other-provider")).await,
        Some(Duration::from_millis(3_000))
    );

    // 4. 全局设为 0（关闭），未覆写供应商返回 None，已覆写供应商仍生效
    <dyn Storage>::settings(&storage)
        .set(SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS, "0")
        .await
        .unwrap();
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("other-provider")).await,
        None
    );
    assert_eq!(
        resolve_effective_connect_timeout(&storage, Some("schoolmy")).await,
        Some(Duration::from_millis(1_500))
    );
}

#[tokio::test]
async fn loads_connect_retry_policy_defaults_and_overrides() {
    let storage = MemoryStorage::new(Vec::new(), Vec::new(), Vec::new());

    assert_eq!(
        load_connect_retry_policy(&storage).await,
        ConnectRetryPolicy {
            delay_ms: DEFAULT_UPSTREAM_CONNECT_RETRY_DELAY_MS,
            max_attempts: DEFAULT_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS,
        }
    );

    <dyn Storage>::settings(&storage)
        .set(SETTING_KEY_UPSTREAM_CONNECT_RETRY_DELAY_MS, "200")
        .await
        .unwrap();
    <dyn Storage>::settings(&storage)
        .set(SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS, "8")
        .await
        .unwrap();
    assert_eq!(
        load_connect_retry_policy(&storage).await,
        ConnectRetryPolicy {
            delay_ms: 200,
            max_attempts: 8,
        }
    );

    // 0 关闭快重试
    <dyn Storage>::settings(&storage)
        .set(SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS, "0")
        .await
        .unwrap();
    assert_eq!(load_connect_retry_policy(&storage).await.max_attempts, 0);
}

#[test]
fn token_audit_master_toggle_disables_cpu_work_and_preserves_backward_compat() {
    // 旧版 JSON 没有 enabled 字段时默认启用
    let legacy = TokenAuditConfig::from_setting(Some(r#"{"storage_mode":"memory_only"}"#));
    assert!(legacy.enabled);

    // 显式关闭后，audit_completed_turn 立即返回 None，不产生任何记录
    let engine = TokenAuditStore::new();
    let mut cfg = TokenAuditConfig::default();
    cfg.enabled = false;
    engine.update_config(cfg);

    let req = AiRequest::new("gpt-4o", Vec::new());
    let resp = AiResponse::new("resp-1", "gpt-4o");
    let rec = engine.audit_completed_turn("turn-1", "prov-1", "gpt-4o", "gpt-4o", &req, &resp);
    assert!(rec.is_none());
    assert_eq!(engine.stats().record_count, 0);
}
