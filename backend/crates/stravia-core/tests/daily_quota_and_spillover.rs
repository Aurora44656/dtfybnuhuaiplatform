use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use stravia_core::daily_token_quota::{
    DEFAULT_DAILY_TOKEN_LIMIT, DEFAULT_RESET_HOUR, DEFAULT_RESET_TZ_OFFSET_MINUTES,
    DEFAULT_SPILLOVER_THRESHOLD_PERCENT, DailyTokenCountMode, ProviderDailyTokenQuotaConfig,
    SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS, SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS,
    current_daily_window_bounds_ms, evaluate_provider_daily_token_quota,
    load_provider_daily_token_quotas, load_route_spillover_threshold,
};
use stravia_core::db::identity::{
    ProviderId, RouteKey, TargetDestination, TargetId, UpstreamModelId,
};
use stravia_core::db::models::{
    RouteSelectionStrategy, StatsOverview, StatsWindow, TargetConfig, TargetConfigMode,
};
use stravia_core::router::RoutePolicyState;
use stravia_core::router::selector::test_pick_tier_quota_spillover;
use stravia_core::config::GatewayConfig;
use stravia_core::gateway::Gateway;
use stravia_core::storage::{DynStorage, MemoryStorage};

fn make_target(provider_id: &str, priority: i32) -> TargetConfig {
    TargetConfig {
        id: TargetId::from(format!("tgt-{provider_id}")),
        model_id: RouteKey::from("route-spillover".to_owned()),
        destination: TargetDestination::Model {
            provider_id: ProviderId::from(provider_id.to_owned()),
            model_id: UpstreamModelId::from("model".to_owned()),
        },
        enabled: true,
        priority,
        first_token_timeout_ms: 30_000,
        target_retry_budget: 0,
        target_cooldown_ms: 10_000,
        max_queue_wait_ms: None,
        config_mode: TargetConfigMode::Custom,
        created_at: "2026-12-29T00:00:00Z".to_owned(),
        thinking_level_map: Vec::new(),
        model_name: None,
        purpose_mismatch: false,
        route_purposes: Vec::new(),
    }
}


async fn fresh_policy_state() -> (tempfile::TempDir, Gateway, RoutePolicyState) {
    let dir = tempfile::tempdir().unwrap();
    let gw = Gateway::from_storage(
        GatewayConfig {
            data_dir: dir.path().to_path_buf(),
            catalog_base_url: None,
            ..Default::default()
        },
        Arc::new(MemoryStorage::new(Vec::new(), Vec::new(), Vec::new())),
    )
    .await
    .unwrap();
    let state = gw.route_policy_state.clone();
    (dir, gw, state)
}

fn suspended(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn daily_token_quota_defaults_and_large_i64_validation() {
    assert_eq!(DEFAULT_DAILY_TOKEN_LIMIT, 99_600_000);
    assert_eq!(DEFAULT_RESET_TZ_OFFSET_MINUTES, 480);
    assert_eq!(DEFAULT_RESET_HOUR, 0);
    assert_eq!(DEFAULT_SPILLOVER_THRESHOLD_PERCENT, 50);

    let cfg = ProviderDailyTokenQuotaConfig::default();
    assert!(!cfg.enabled);
    assert_eq!(cfg.daily_token_limit, 99_600_000);
    assert_eq!(cfg.count_mode, DailyTokenCountMode::Total);
    assert_eq!(cfg.reset_tz_offset_minutes, 480);
    assert_eq!(cfg.reset_hour, 0);
    assert!(cfg.validate().is_ok());

    // 100M and 5B (exceeding i32::MAX) must be valid
    for limit in [100_000_000_i64, 5_000_000_000_i64] {
        let mut c = cfg.clone();
        c.daily_token_limit = limit;
        assert!(c.validate().is_ok());
    }

    // Invalid configs must be rejected
    let mut bad_limit = cfg.clone();
    bad_limit.daily_token_limit = 0;
    assert!(bad_limit.validate().is_err());

    let mut bad_tz = cfg.clone();
    bad_tz.reset_tz_offset_minutes = 10;
    assert!(bad_tz.validate().is_err());

    let mut bad_hour = cfg;
    bad_hour.reset_hour = 24;
    assert!(bad_hour.validate().is_err());
}

#[test]
fn daily_token_quota_beijing_and_custom_timezone_rollovers() {
    // 2026-12-29 23:30:00 UTC+8 == 2026-12-29 15:30:00 UTC
    let before = Utc
        .with_ymd_and_hms(2026, 12, 29, 15, 30, 0)
        .unwrap()
        .timestamp_millis();
    let (start, end) = current_daily_window_bounds_ms(before, 480, 0);
    assert_eq!(
        start,
        Utc.with_ymd_and_hms(2026, 12, 28, 16, 0, 0)
            .unwrap()
            .timestamp_millis()
    );
    assert_eq!(
        end,
        Utc.with_ymd_and_hms(2026, 12, 29, 16, 0, 0)
            .unwrap()
            .timestamp_millis()
    );
    assert_eq!(start % StatsWindow::BASE_BUCKET_MS, 0);
    assert_eq!(end % StatsWindow::BASE_BUCKET_MS, 0);

    // 2026-12-30 00:00:01 UTC+8 == 2026-12-29 16:00:01 UTC
    let after = Utc
        .with_ymd_and_hms(2026, 12, 29, 16, 0, 1)
        .unwrap()
        .timestamp_millis();
    let (start2, end2) = current_daily_window_bounds_ms(after, 480, 0);
    assert_eq!(start2, end);
    assert_eq!(end2, end + 86_400_000);

    // UTC-5 with 04:00 reset (= 09:00 UTC)
    let us_time = Utc
        .with_ymd_and_hms(2026, 12, 29, 8, 30, 0)
        .unwrap()
        .timestamp_millis();
    let (us_start, us_end) = current_daily_window_bounds_ms(us_time, -300, 4);
    assert_eq!(
        us_start,
        Utc.with_ymd_and_hms(2026, 12, 28, 9, 0, 0)
            .unwrap()
            .timestamp_millis()
    );
    assert_eq!(
        us_end,
        Utc.with_ymd_and_hms(2026, 12, 29, 9, 0, 0)
            .unwrap()
            .timestamp_millis()
    );
}

#[test]
fn daily_token_count_modes_include_cache_read_in_total_mode() {
    let overview = StatsOverview {
        total_requests: 500,
        total_input_tokens: Some(40_000_000),
        total_output_tokens: Some(9_600_000),
        total_cache_read_tokens: Some(50_000_000),
        total_cache_write_tokens: Some(2_000_000),
        total_reasoning_tokens: None,
        avg_duration_ms: None,
        avg_first_token_ms: None,
        avg_output_tps: None,
        terminal_request_count: 500,
        failed_request_count: 0,
        recovered_request_count: 0,
        recovery_known_request_count: 500,
        upstream_request_count: 500,
        upstream_error_count: 0,
        image_count: 0,
        input_characters: 0,
        audio_duration_ms: 0,
        audio_duration_known_count: 0,
        money: Default::default(),
        billing: Default::default(),
        actual_cost: Default::default(),
        subscription: None,
        currency: Default::default(),
    };

    assert_eq!(
        DailyTokenCountMode::Total.count_from_overview(&overview),
        99_600_000
    );
    assert_eq!(
        DailyTokenCountMode::Net.count_from_overview(&overview),
        49_600_000
    );
    assert_eq!(
        DailyTokenCountMode::InputOnly.count_from_overview(&overview),
        90_000_000
    );
    assert_eq!(
        DailyTokenCountMode::OutputOnly.count_from_overview(&overview),
        9_600_000
    );
}

#[tokio::test]
async fn daily_token_quota_storage_load_and_evaluate() -> anyhow::Result<()> {
    let mut quotas = BTreeMap::new();
    quotas.insert(
        "prov-1".to_owned(),
        ProviderDailyTokenQuotaConfig {
            enabled: true,
            daily_token_limit: 99_600_000,
            count_mode: DailyTokenCountMode::Total,
            reset_tz_offset_minutes: 480,
            reset_hour: 0,
        },
    );
    let mut thresholds = BTreeMap::new();
    thresholds.insert("route-a".to_owned(), 60_u8);

    let storage: DynStorage = Arc::new(MemoryStorage::new(
        Vec::new(),
        Vec::new(),
        vec![
            (
                SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS.to_owned(),
                serde_json::to_string(&quotas)?,
            ),
            (
                SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS.to_owned(),
                serde_json::to_string(&thresholds)?,
            ),
        ],
    ));

    let loaded_quotas = load_provider_daily_token_quotas(&storage).await?;
    assert_eq!(loaded_quotas["prov-1"].daily_token_limit, 99_600_000);
    assert_eq!(load_route_spillover_threshold(&storage, "route-a").await?, 60);
    assert_eq!(
        load_route_spillover_threshold(&storage, "route-default").await?,
        50
    );

    let now_ms = Utc
        .with_ymd_and_hms(2026, 12, 29, 12, 0, 0)
        .unwrap()
        .timestamp_millis();
    let status =
        evaluate_provider_daily_token_quota(&storage, "prov-1", &loaded_quotas["prov-1"], now_ms)
            .await?;
    assert_eq!(status.used_tokens, 0);
    assert_eq!(status.remaining_tokens, 99_600_000);
    assert!(!status.exhausted);
    Ok(())
}

#[test]
fn route_selection_strategy_parses_tier_quota_spillover() {
    assert_eq!(
        RouteSelectionStrategy::from_str("tier_quota_spillover").unwrap(),
        RouteSelectionStrategy::TierQuotaSpillover
    );
    assert_eq!(
        RouteSelectionStrategy::TierQuotaSpillover.as_str(),
        "tier_quota_spillover"
    );
}

#[tokio::test]
async fn tier_quota_spillover_below_50_percent_stays_on_tier1() {
    let (_dir, gw, state) = fresh_policy_state().await;
    let targets = vec![
        make_target("t1_1", 100),
        make_target("t1_2", 100),
        make_target("t1_3", 100),
        make_target("t1_4", 100),
        make_target("t1_5", 100),
        make_target("t2_1", 50),
        make_target("t2_2", 50),
    ];
    // 2 of 5 = 40% < 50% -> stays in Tier 1
    let (picked, priority) = test_pick_tier_quota_spillover(
        &targets,
        suspended(&["t1_1", "t1_2"]),
        None,
        None,
        None,
        state.clone(),
        1_000,
    )
    .expect("should select tier 1");
    assert_eq!(priority, 100);
    assert!(matches!(picked.as_str(), "t1_3" | "t1_4" | "t1_5"));
    gw.shutdown().await;
}

#[tokio::test]
async fn tier_quota_spillover_exact_50_percent_4_of_2_spills_to_tier2() {
    let (_dir, gw, state) = fresh_policy_state().await;
    let targets = vec![
        make_target("t1_1", 100),
        make_target("t1_2", 100),
        make_target("t1_3", 100),
        make_target("t1_4", 100),
        make_target("t2_1", 50),
    ];
    // 2 of 4 = 50% >= 50% -> Tier 2 activates
    let (picked, priority) = test_pick_tier_quota_spillover(
        &targets,
        suspended(&["t1_1", "t1_2"]),
        Some(50),
        None,
        None,
        state.clone(),
        1_000,
    )
    .expect("should spill to tier 2");
    assert_eq!(picked, "t2_1");
    assert_eq!(priority, 50);
    gw.shutdown().await;
}

#[tokio::test]
async fn tier_quota_spillover_5_of_3_spills_new_traffic_but_keeps_session_and_cache_affinity_on_tier1() {
    let (_dir, gw, state) = fresh_policy_state().await;
    let targets = vec![
        make_target("t1_1", 100),
        make_target("t1_2", 100),
        make_target("t1_3", 100),
        make_target("t1_4", 100),
        make_target("t1_5", 100),
        make_target("t2_1", 50),
        make_target("t2_2", 50),
    ];
    let susp = suspended(&["t1_1", "t1_2", "t1_3"]); // 3/5 = 60% >= 50%

    // 1. Two new concurrent requests load-balance across Tier 2
    let (first, p1) =
        test_pick_tier_quota_spillover(&targets, susp.clone(), None, None, None, state.clone(), 1_000)
            .unwrap();
    let (second, p2) =
        test_pick_tier_quota_spillover(&targets, susp.clone(), None, None, None, state.clone(), 1_001)
            .unwrap();
    assert_eq!(p1, 50);
    assert_eq!(p2, 50);
    assert_eq!(
        HashSet::from([first.as_str(), second.as_str()]),
        HashSet::from(["t2_1", "t2_2"])
    );

    // 2. Ongoing conversation affinity on healthy Tier 1 target stays on Tier 1
    let (conv_picked, conv_prio) = test_pick_tier_quota_spillover(
        &targets,
        susp.clone(),
        None,
        Some(("t1_4", "model")),
        None,
        state.clone(),
        1_002,
    )
    .unwrap();
    assert_eq!(conv_picked, "t1_4");
    assert_eq!(conv_prio, 100);

    // 3. Cache-hit branch on healthy Tier 1 target stays on Tier 1
    let (cache_picked, cache_prio) = test_pick_tier_quota_spillover(
        &targets,
        susp.clone(),
        None,
        None,
        Some(("t1_5", "model")),
        state.clone(),
        1_003,
    )
    .unwrap();
    assert_eq!(cache_picked, "t1_5");
    assert_eq!(cache_prio, 100);

    // 4. Exhausted Tier 1 affinity target moves cleanly to Tier 2
    let (_, moved_prio) = test_pick_tier_quota_spillover(
        &targets,
        susp,
        None,
        Some(("t1_1", "model")),
        None,
        state,
        1_004,
    )
    .unwrap();
    assert_eq!(moved_prio, 50);
    gw.shutdown().await;
}

#[tokio::test]
async fn tier_quota_spillover_cascades_across_3_tiers_and_falls_back_to_global_lb() {
    let (_dir, gw, state) = fresh_policy_state().await;
    let (_dir2, gw2, lb_state) = fresh_policy_state().await;
    // Part A: Tier 1 (2/4) & Tier 2 (2/4) both >= 50% -> Tier 1 + Tier 2 merge as Sticky, Tier 3 is Active
    let targets = vec![
        make_target("t1_1", 100),
        make_target("t1_2", 100),
        make_target("t1_3", 100),
        make_target("t1_4", 100),
        make_target("t2_1", 50),
        make_target("t2_2", 50),
        make_target("t2_3", 50),
        make_target("t2_4", 50),
        make_target("t3_1", 10),
        make_target("t3_2", 10),
    ];
    let susp = suspended(&["t1_1", "t1_2", "t2_1", "t2_2"]);

    let (_, new_prio) =
        test_pick_tier_quota_spillover(&targets, susp.clone(), None, None, None, state.clone(), 1_000)
            .unwrap();
    assert_eq!(new_prio, 10);

    let (t1_sticky, _) = test_pick_tier_quota_spillover(
        &targets,
        susp.clone(),
        None,
        None,
        Some(("t1_3", "model")),
        state.clone(),
        1_001,
    )
    .unwrap();
    assert_eq!(t1_sticky, "t1_3");

    let (t2_sticky, _) = test_pick_tier_quota_spillover(
        &targets,
        susp,
        None,
        None,
        Some(("t2_4", "model")),
        state,
        1_002,
    )
    .unwrap();
    assert_eq!(t2_sticky, "t2_4");

    // Part B: All tiers >= 50% -> global load-balance across remaining healthy targets of all tiers
    let all_spilled_targets = vec![
        make_target("t1_dead", 100),
        make_target("t1_alive", 100),
        make_target("t2_dead", 50),
        make_target("t2_alive", 50),
    ];
    let all_susp = suspended(&["t1_dead", "t2_dead"]);
    let (a, _) = test_pick_tier_quota_spillover(
        &all_spilled_targets,
        all_susp.clone(),
        None,
        None,
        None,
        lb_state.clone(),
        2_000,
    )
    .unwrap();
    let (b, _) = test_pick_tier_quota_spillover(
        &all_spilled_targets,
        all_susp,
        None,
        None,
        None,
        lb_state,
        2_001,
    )
    .unwrap();
    assert_eq!(
        HashSet::from([a.as_str(), b.as_str()]),
        HashSet::from(["t1_alive", "t2_alive"])
    );
    gw.shutdown().await;
    gw2.shutdown().await;
}

#[tokio::test]
async fn tier_quota_spillover_respects_custom_threshold_75_percent() {
    let (_dir, gw, state) = fresh_policy_state().await;
    let targets = vec![
        make_target("t1_1", 100),
        make_target("t1_2", 100),
        make_target("t1_3", 100),
        make_target("t1_4", 100),
        make_target("t2_1", 50),
    ];
    // 2/4 (50%) < 75% -> stays on Tier 1
    let (_, prio_50) = test_pick_tier_quota_spillover(
        &targets,
        suspended(&["t1_1", "t1_2"]),
        Some(75),
        None,
        None,
        state.clone(),
        1_000,
    )
    .unwrap();
    assert_eq!(prio_50, 100);

    // 3/4 (75%) >= 75% -> spills to Tier 2
    let (_, prio_75) = test_pick_tier_quota_spillover(
        &targets,
        suspended(&["t1_1", "t1_2", "t1_3"]),
        Some(75),
        None,
        None,
        state.clone(),
        1_001,
    )
    .unwrap();
    assert_eq!(prio_75, 50);
    gw.shutdown().await;
}

#[tokio::test]
async fn sqlite_route_contract_triggers_accept_tier_quota_spillover_and_reject_invalid()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("stravia_test.db");
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true);
    let pool = sqlx::SqlitePool::connect_with(opts).await?;

    stravia_core::migrations::migrate_sqlite(&pool, None).await?;

    // INSERT with tier_quota_spillover must succeed
    sqlx::query(
        "INSERT INTO models (id, model_id, balance, is_enabled, purpose) VALUES ('r-spill-1', 'gpt-spill', 'tier_quota_spillover', 1, 'inference')",
    )
    .execute(&pool)
    .await?;

    // UPDATE from traffic_equalization -> tier_quota_spillover must succeed
    sqlx::query(
        "INSERT INTO models (id, model_id, balance, is_enabled, purpose) VALUES ('r-spill-2', 'gpt-spill-2', 'traffic_equalization', 1, 'inference')",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE models SET balance = 'tier_quota_spillover' WHERE id = 'r-spill-2'")
        .execute(&pool)
        .await?;

    // Invalid balance must still be rejected by the contract trigger
    let err = sqlx::query("UPDATE models SET balance = 'bogus_strategy' WHERE id = 'r-spill-2'")
        .execute(&pool)
        .await
        .expect_err("invalid balance must be rejected");
    assert!(
        err.to_string().contains("invalid Route configuration"),
        "unexpected error: {err}"
    );

    pool.close().await;
    Ok(())
}


#[tokio::test]
async fn spillover_threshold_loader_prefers_route_id_with_model_id_fallback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let gw = Gateway::new(GatewayConfig {
        data_dir: dir.path().to_path_buf(),
        ..Default::default()
    })
    .await?;

    gw.storage
        .settings()
        .set(
            SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS,
            r#"{"route-uuid-1":65,"legacy-model-only":40,"both-model":30,"both-uuid":75}"#,
        )
        .await?;

    assert_eq!(
        stravia_core::daily_token_quota::load_route_spillover_threshold_for_route(
            &gw.storage,
            "route-uuid-1",
            Some("some-model"),
        )
        .await?,
        65
    );
    assert_eq!(
        stravia_core::daily_token_quota::load_route_spillover_threshold_for_route(
            &gw.storage,
            "new-uuid",
            Some("legacy-model-only"),
        )
        .await?,
        40
    );
    assert_eq!(
        stravia_core::daily_token_quota::load_route_spillover_threshold_for_route(
            &gw.storage,
            "both-uuid",
            Some("both-model"),
        )
        .await?,
        75
    );
    assert_eq!(
        stravia_core::daily_token_quota::load_route_spillover_threshold_for_route(
            &gw.storage,
            "missing-uuid",
            Some("missing-model"),
        )
        .await?,
        50
    );

    gw.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn filter_available_routes_excludes_daily_token_quota_exhausted_provider() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let gw = Gateway::new(GatewayConfig {
        data_dir: dir.path().to_path_buf(),
        ..Default::default()
    })
    .await?;

    let db_path = dir.path().join("db").join("gateway.db");
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
    )
    .await?;
    sqlx::query(
        "INSERT INTO providers (id, name, protocol, base_url, api_key, is_enabled, credential_status)
         VALUES ('p-exhausted', 'exhausted', 'openai', 'https://api.example.com/v1', 'sk-1', 1, 'ok'),
                ('p-healthy', 'healthy', 'openai', 'https://api2.example.com/v1', 'sk-2', 1, 'ok')",
    )
    .execute(&pool)
    .await?;

    let mut quotas = BTreeMap::new();
    quotas.insert(
        "p-exhausted".to_owned(),
        ProviderDailyTokenQuotaConfig {
            enabled: true,
            daily_token_limit: 1_000,
            count_mode: DailyTokenCountMode::Total,
            reset_tz_offset_minutes: 480,
            reset_hour: 0,
        },
    );
    quotas.insert(
        "p-healthy".to_owned(),
        ProviderDailyTokenQuotaConfig {
            enabled: true,
            daily_token_limit: 100_000,
            count_mode: DailyTokenCountMode::Total,
            reset_tz_offset_minutes: 480,
            reset_hour: 0,
        },
    );
    gw.storage
        .settings()
        .set(
            SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS,
            &serde_json::to_string(&quotas)?,
        )
        .await?;

    let now_ms = Utc::now().timestamp_millis();
    let (win_start, _) = current_daily_window_bounds_ms(now_ms, 480, 0);
    let bucket_ts = win_start + 900_000;
    sqlx::query(
        "INSERT INTO stats_usage_buckets (scope, identity, entity_id, label, bucket_start, request_count, input_tokens_known, input_tokens_sum, output_tokens_known, output_tokens_sum, cache_read_tokens_known, cache_read_tokens_sum, last_used_at)
         VALUES ('provider', 'p-exhausted', 'p-exhausted', 'exhausted', ?, 1, 1, 800, 1, 300, 1, 200, ?)",
    )
    .bind(bucket_ts)
    .bind(bucket_ts)
    .execute(&pool)
    .await?;
    pool.close().await;

    let make_route = |model_id: &str, provider_id: &str| stravia_core::db::models::RouteConfig {
        id: RouteKey::from(format!("id-{model_id}")),
        model_id: stravia_core::db::identity::RouteId::from(model_id),
        display_name: None,
        purpose: Some(stravia_core::db::models::RoutePurpose::Inference),
        web_search_bound: false,
        default_thinking_level: None,
        billing: None,
        supported_thinking_levels: vec![],
        context_window: None,
        supports_image_input: false,
        supports_remote_compaction: false,
        balance: "traffic_equalization".into(),
        is_enabled: true,
        created_at: String::new(),
        targets: vec![make_target(provider_id, 10)],
    };

    let filtered = gw
        .filter_available_routes(vec![
            make_route("model-exhausted", "p-exhausted"),
            make_route("model-healthy", "p-healthy"),
        ])
        .await;
    let remaining: Vec<&str> = filtered.iter().map(|r| r.model_id.as_str()).collect();
    assert_eq!(remaining, vec!["model-healthy"]);

    gw.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn sqlite_trigger_sync_repairs_stale_update_trigger_even_if_insert_trigger_is_current()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("stravia_trigger_repair.db");
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true),
    )
    .await?;

    stravia_core::migrations::migrate_sqlite(&pool, None).await?;

    // Simulate a stale models_contract_update trigger while models_contract_insert is already updated.
    {
        let mut conn = pool.acquire().await?;
        sqlx::query("DROP TRIGGER IF EXISTS models_contract_update")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "CREATE TRIGGER models_contract_update BEFORE UPDATE ON models
WHEN NEW.balance NOT IN ('traffic_equalization', 'latency_preference')
BEGIN SELECT RAISE(ABORT, 'invalid Route configuration'); END",
        )
        .execute(&mut *conn)
        .await?;
    }

    // Re-running migrate_sqlite must detect stale update trigger and repair it.
    stravia_core::migrations::migrate_sqlite(&pool, None).await?;

    sqlx::query(
        "INSERT INTO models (id, model_id, balance, is_enabled, purpose) VALUES ('r-repair', 'gpt-repair', 'traffic_equalization', 1, 'inference')",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE models SET balance = 'tier_quota_spillover' WHERE id = 'r-repair'")
        .execute(&pool)
        .await?;

    pool.close().await;
    Ok(())
}


#[test]
fn merge_daily_quota_synthesizes_and_merges_allowance_suspension_e2e() {
    use stravia_core::daily_token_quota::{
        ProviderDailyTokenQuotaStatus, merge_daily_quota_into_allowance_suspension,
    };
    use stravia_core::db::models::AllowanceSuspension;

    let exhausted = ProviderDailyTokenQuotaStatus {
        provider_id: "p1".to_owned(),
        config: ProviderDailyTokenQuotaConfig {
            enabled: true,
            daily_token_limit: 1000,
            count_mode: DailyTokenCountMode::Total,
            reset_tz_offset_minutes: 480,
            reset_hour: 0,
        },
        used_tokens: 1500,
        remaining_tokens: 0,
        exhausted: true,
        window_start_ms: 1_000,
        reset_at_ms: 2_000,
    };

    let synthesized = merge_daily_quota_into_allowance_suspension(None, &exhausted, 1_500).expect("synthesized");
    assert_eq!(synthesized.triggered_keys, vec!["daily_token_quota".to_owned()]);
    assert_eq!(synthesized.earliest_reset_at, Some(2_000));

    let existing = AllowanceSuspension {
        suspended_at: "2026-12-30T00:00:00Z".to_owned(),
        triggered_keys: vec!["upstream_quota".to_owned()],
        earliest_reset_at: Some(5_000),
    };
    let merged = merge_daily_quota_into_allowance_suspension(Some(existing), &exhausted, 1_500).expect("merged");
    assert_eq!(
        merged.triggered_keys,
        vec!["upstream_quota".to_owned(), "daily_token_quota".to_owned()]
    );
    assert_eq!(merged.earliest_reset_at, Some(2_000));
}

#[tokio::test]
async fn filter_available_routes_excludes_model_allowance_suspended_targets() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let gateway = Gateway::new(GatewayConfig {
        data_dir: dir.path().to_path_buf(),
        catalog_base_url: None,
        ..Default::default()
    })
    .await?;

    let provider = gateway
        .storage
        .providers()
        .create(stravia_core::db::models::CreateProviderRecord {
            name: "Model Suspension Provider".into(),
            vendor: Some("custom".into()),
            protocol: "openai-compatible".into(),
            base_url: "http://127.0.0.1:9/v1".into(),
            preset_key: None,
            channel: Some("default".into()),
            models_source: None,
            static_models: None,
            api_key: "sk-test".into(),
            adapter_credentials: "{}".into(),
            vendor_options: "{}".into(),
            auth_mode: "apikey".into(),
            proxy_mode: "none".into(),
        })
        .await?;

    for model_id in ["blocked-model", "healthy-model"] {
        gateway
            .storage
            .provider_models()
            .create(
                stravia_core::provider_models::NewProviderModelRecord {
                    provider_id: provider.id.clone(),
                    model_id: model_id.into(),
                    source_kind: stravia_core::provider_models::ProviderModelSourceKind::Manual,
                    snapshot_state: stravia_core::provider_models::SnapshotState::Unregistered,
                    source_metadata: None,
                    metadata_source_provider_id: None,
                    presence: stravia_core::provider_models::ProviderModelPresence::Present,
                    selection_policy: stravia_core::provider_models::ProviderModelSelectionPolicy::Auto,
                    metadata: stravia_core::provider_models::ProviderModelMetadata::bare(model_id),
                },
                None,
            )
            .await?;
    }

    let now = Utc::now();
    let until_ms = (now + chrono::Duration::hours(1)).timestamp_millis();
    gateway
        .storage
        .providers()
        .record_model_allowance_suspension(
            &provider.id,
            "blocked-model",
            now.timestamp_micros(),
            until_ms,
        )
        .await?;

    let make_route = |id: &str, target_model: &str| stravia_core::db::models::RouteConfig {
        id: RouteKey::from(id.to_owned()),
        model_id: stravia_core::db::identity::RouteId::from(id.to_owned()),
        display_name: None,
        purpose: Some(stravia_core::db::models::RoutePurpose::Inference),
        web_search_bound: false,
        default_thinking_level: None,
        billing: None,
        balance: "traffic_equalization".into(),
        is_enabled: true,
        created_at: now.to_rfc3339(),
        supported_thinking_levels: Vec::new(),
        context_window: None,
        supports_image_input: false,
        supports_remote_compaction: false,
        targets: vec![TargetConfig {
            id: TargetId::from(format!("tgt-{id}")),
            model_id: RouteKey::from(id.to_owned()),
            destination: TargetDestination::Model {
                provider_id: ProviderId::from(provider.id.clone()),
                model_id: UpstreamModelId::from(target_model.to_owned()),
            },
            enabled: true,
            priority: 100,
            first_token_timeout_ms: 30_000,
            target_retry_budget: 0,
            target_cooldown_ms: 10_000,
            max_queue_wait_ms: None,
            config_mode: TargetConfigMode::Custom,
            created_at: now.to_rfc3339(),
            thinking_level_map: Vec::new(),
            model_name: None,
            purpose_mismatch: false,
            route_purposes: Vec::new(),
        }],
    };

    let routes = vec![
        make_route("route-blocked", "blocked-model"),
        make_route("route-healthy", "healthy-model"),
    ];
    let filtered = gateway.filter_available_routes(routes).await;
    let remaining_ids: Vec<&str> = filtered.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(remaining_ids, vec!["route-healthy"]);

    gateway.shutdown().await;
    Ok(())
}
