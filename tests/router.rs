mod common;
use relay::config::{Config, ModelCfg, Provider};
use relay::plan::{Difficulty, Task};
use relay::quota::{PoolQuota, QuotaView, Source, Window};
use relay::router::{self, Request, Role};

const NOW: i64 = 1_800_000_000;

fn cfg(models: &[(&str, u8, &str, &str)]) -> Config {
    let mut c: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    c.models = models
        .iter()
        .map(|(id, tier, family, pool)| ModelCfg {
            id: id.to_string(),
            provider: Provider::Fake,
            model: "m".into(),
            tier: *tier,
            family: family.to_string(),
            pool: pool.to_string(),
        })
        .collect();
    c
}

fn q(pools: &[(&str, Option<f64>)]) -> QuotaView {
    pools
        .iter()
        .map(|(p, left)| {
            let windows = left
                .map(|l| vec![Window { name: "5h".into(), left: Some(l), resets_at: Some(NOW + 3600) }])
                .unwrap_or_default();
            let source = if left.is_some() { Source::Vendor } else { Source::Unknown };
            (p.to_string(), PoolQuota { windows, source, paused_until: None })
        })
        .collect()
}

fn req(tier: u8, avoid: Option<&str>) -> Request<'_> {
    Request { tier, avoid_family: avoid, host_pool: "host", now: NOW }
}

fn picked(c: &Config, qv: &QuotaView, r: &Request) -> Option<String> {
    router::pick(c, qv, r).map(|p| c.models[p.model].id.clone())
}

#[test]
fn prefers_tier() {
    let c = cfg(&[("t1", 1, "a", "p1"), ("t2", 2, "b", "p2")]);
    let qv = q(&[("p1", Some(0.9)), ("p2", Some(0.9))]);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("t2"));
    assert_eq!(picked(&c, &qv, &req(1, None)).as_deref(), Some("t1"));
}

#[test]
fn falls_back_other_tier() {
    let c = cfg(&[("t1", 1, "a", "p1"), ("t2", 2, "b", "p2"), ("t2b", 2, "b", "p3")]);
    let qv = q(&[("p1", Some(0.9)), ("p2", Some(0.05)), ("p3", Some(0.05))]);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("t1"));
}

#[test]
fn host_pool_last() {
    let c = cfg(&[("h", 2, "a", "host"), ("x", 2, "a", "agy")]);
    let qv = q(&[("host", Some(0.8)), ("agy", Some(0.8))]);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("x"));
    let qv = q(&[("host", Some(0.9)), ("agy", Some(0.2))]);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("x"));
}

#[test]
fn host_reserve() {
    let c = cfg(&[("h", 2, "a", "host")]);
    assert_eq!(picked(&c, &q(&[("host", Some(0.25))]), &req(2, None)), None);
    assert_eq!(picked(&c, &q(&[("host", Some(0.35))]), &req(2, None)).as_deref(), Some("h"));
}

#[test]
fn paused_excluded() {
    let c = cfg(&[("a", 2, "a", "p1"), ("b", 2, "a", "p2")]);
    let mut qv = q(&[("p1", Some(0.9)), ("p2", Some(0.5))]);
    qv.get_mut("p1").unwrap().paused_until = Some(NOW + 10);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("b"));
    qv.get_mut("p1").unwrap().paused_until = Some(NOW - 10);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("a"));
}

#[test]
fn unknown_after_known() {
    let c = cfg(&[("u", 2, "a", "pu"), ("k", 2, "a", "pk")]);
    let qv = q(&[("pu", None), ("pk", Some(0.5))]);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("k"));
    // a pool missing from the view is unknown too, and still eligible
    let c = cfg(&[("u", 2, "a", "missing")]);
    assert_eq!(picked(&c, &QuotaView::new(), &req(2, None)).as_deref(), Some("u"));
}

#[test]
fn most_headroom_then_config_order() {
    let c = cfg(&[("a", 2, "f", "p1"), ("b", 2, "f", "p2"), ("c", 2, "f", "p3")]);
    let qv = q(&[("p1", Some(0.5)), ("p2", Some(0.9)), ("p3", Some(0.9))]);
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("b"));
}

#[test]
fn headroom_is_min_known_window() {
    let c = cfg(&[("a", 2, "f", "p1"), ("b", 2, "f", "p2")]);
    let mut qv = q(&[("p1", Some(0.9)), ("p2", Some(0.6))]);
    qv.get_mut("p1").unwrap().windows.push(Window { name: "weekly".into(), left: Some(0.3), resets_at: None });
    qv.get_mut("p1").unwrap().windows.push(Window { name: "x".into(), left: None, resets_at: None });
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("b"));
}

#[test]
fn avoid_family() {
    let c = cfg(&[("g", 2, "gemini", "p1"), ("c", 2, "claude", "p2")]);
    let qv = q(&[("p1", Some(0.9)), ("p2", Some(0.5))]);
    let p = router::pick(&c, &qv, &req(2, Some("gemini"))).unwrap();
    assert_eq!(c.models[p.model].id, "c");
    assert!(!p.degraded);
}

#[test]
fn avoid_family_beats_tier() {
    let c = cfg(&[("g2", 2, "gemini", "p1"), ("c1", 1, "claude", "p2")]);
    let qv = q(&[("p1", Some(0.9)), ("p2", Some(0.9))]);
    assert_eq!(picked(&c, &qv, &req(2, Some("gemini"))).as_deref(), Some("c1"));
}

#[test]
fn degraded_when_single_family() {
    let c = cfg(&[("a", 2, "claude", "p1"), ("b", 1, "claude", "p2")]);
    let qv = q(&[("p1", Some(0.9)), ("p2", Some(0.9))]);
    let p = router::pick(&c, &qv, &req(2, Some("claude"))).unwrap();
    assert!(p.degraded);
    assert_eq!(c.models[p.model].id, "a");
}

#[test]
fn none_when_all_exhausted() {
    let c = cfg(&[("a", 1, "f", "p1"), ("b", 2, "f", "p2")]);
    let qv = q(&[("p1", Some(0.09)), ("p2", Some(0.0))]);
    assert!(router::pick(&c, &qv, &req(2, None)).is_none());
}

#[test]
fn tier_for_table() {
    let mut t: Task = serde_json::from_value(common::task_json("T1", &[])).unwrap();
    t.difficulty = Difficulty::Normal;
    assert_eq!(router::tier_for(Role::Arbiter, &t), 1);
    assert_eq!(router::tier_for(Role::TestAuthor, &t), 2);
    assert_eq!(router::tier_for(Role::Implementer, &t), 2);
    assert_eq!(router::tier_for(Role::Reviewer, &t), 2);
    t.rt.attempts = 1;
    assert_eq!(router::tier_for(Role::Implementer, &t), 2);
    t.rt.attempts = 2;
    assert_eq!(router::tier_for(Role::Implementer, &t), 1);
    assert_eq!(router::tier_for(Role::TestAuthor, &t), 2);
    t.rt.attempts = 0;
    t.difficulty = Difficulty::Hard;
    assert_eq!(router::tier_for(Role::Implementer, &t), 1);
    assert_eq!(router::tier_for(Role::Reviewer, &t), 1);
    assert_eq!(router::tier_for(Role::TestAuthor, &t), 2);
}

#[test]
fn expired_window_ignored_for_headroom() {
    let c = cfg(&[("a", 2, "f", "p1")]);
    let mut qv = QuotaView::new();
    qv.insert(
        "p1".into(),
        PoolQuota {
            windows: vec![
                Window { name: "5h".into(), left: Some(0.0), resets_at: Some(NOW - 1) },
                Window { name: "7d".into(), left: Some(0.8), resets_at: Some(NOW + 3600) },
            ],
            source: Source::Vendor,
            paused_until: None,
        },
    );
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("a"));

    // All windows expired -> headroom is unknown, still eligible.
    qv.get_mut("p1").unwrap().windows.pop();
    assert_eq!(picked(&c, &qv, &req(2, None)).as_deref(), Some("a"));

    // Known host pool beats unknown non-host pool.
    let c2 = cfg(&[("h", 2, "a", "host"), ("u", 2, "a", "other")]);
    let qv2 = q(&[("host", Some(0.8)), ("other", None)]);
    assert_eq!(picked(&c2, &qv2, &req(2, None)).as_deref(), Some("h"));
}
