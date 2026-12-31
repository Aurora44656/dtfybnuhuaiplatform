use std::time::Duration;

use stravia_core::connect_timeout::{
    DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS, SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS,
    SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS, parse_provider_connect_timeouts,
    parse_provider_connect_timeouts_strict, resolve_effective_connect_timeout,
    validate_connect_timeout_ms,
};
use stravia_core::storage::{MemoryStorage, Storage};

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
