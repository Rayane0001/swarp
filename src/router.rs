// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Quota-aware model choice: which configured models can take a call now, best first.

use crate::config::{Config, Provider};
use crate::quota::{QuotaView, Window, load_record_stats, older_than, resolved_model_for};
use std::collections::HashMap;
use std::path::Path;

/// Its CLI is installed and, for Codex, whose quota nobody can read, signed in.
pub fn provider_available(provider: Provider) -> bool {
    match provider {
        Provider::Fake => true,
        Provider::Claude => crate::host::on_path("claude"),
        Provider::Agy => crate::host::on_path("agy"),
        Provider::Codex => std::process::Command::new("codex")
            .args(["login", "status"])
            .output()
            .is_ok_and(|o| o.status.success()),
    }
}

/// The lowest known remaining fraction across a pool's live windows, or `None` if unknown.
fn headroom(ws: Option<&Vec<Window>>, now: i64) -> Option<f64> {
    ws?.iter()
        .filter(|w| !w.resets_at.is_some_and(|r| r <= now))
        .filter_map(|w| w.left.filter(|l| l.is_finite()))
        .min_by(f64::total_cmp)
}

/// The share of a pool that can be spent per day before its windows reset: quota left unspent at a reset is lost,
/// so the pool that can spare the most per day goes first. A window without a known reset counts as a week away.
fn spare_per_day(ws: Option<&Vec<Window>>, now: i64) -> Option<f64> {
    ws?.iter()
        .filter(|w| !w.resets_at.is_some_and(|r| r <= now))
        .filter_map(|w| {
            let days = w
                .resets_at
                .map_or(7.0, |r| ((r - now) as f64 / 86400.0).max(1.0 / 24.0));
            w.left.filter(|l| l.is_finite()).map(|l| l / days)
        })
        .min_by(f64::total_cmp)
}

/// Indexes of models that can take a call: pools with known quota first (the one that can spare the most per day
/// first), the host's own pool last, configuration order breaking ties. Pools under `min_left` (or `host_reserve` for the host's pool)
/// are excluded.
pub fn candidates(cfg: &Config, q: &QuotaView, host_pool: &str, now: i64) -> Vec<usize> {
    candidates_ranked(cfg, q, host_pool, now, None, None)
}

/// Like [`candidates`], also deprioritizing flagged older model versions and models with poor observed pass rates,
/// and preferring faster passing models within the same pool when `cache_dir` is provided.
pub fn candidates_ranked(
    cfg: &Config,
    q: &QuotaView,
    host_pool: &str,
    now: i64,
    cache_dir: Option<&Path>,
    home: Option<&Path>,
) -> Vec<usize> {
    let seen: HashMap<String, String> = cache_dir
        .and_then(|d| std::fs::read_to_string(d.join("resolved-models.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let stats = cache_dir.map(load_record_stats).unwrap_or_default();
    let resolved: Vec<(String, Option<String>)> = cfg
        .models
        .iter()
        .map(|m| (m.id.clone(), resolved_model_for(m, &seen, home)))
        .collect();
    struct Candidate {
        idx: usize,
        host: bool,
        flaky: bool,
        older: bool,
        spare: Option<f64>,
        fast_med: Option<u64>,
    }
    let mut ok: Vec<Candidate> = cfg
        .models
        .iter()
        .enumerate()
        .filter(|(_, m)| provider_available(m.provider))
        .filter_map(|(idx, m)| {
            let host = m.pool == host_pool;
            let left = headroom(q.get(&m.pool), now);
            let floor = if host { cfg.host_reserve } else { cfg.min_left };
            if left.is_some_and(|l| l < floor) {
                return None;
            }
            let res = resolved[idx].1.as_deref();
            let older = res.is_some_and(|r| older_than(r, &resolved).is_some());
            let key = res.unwrap_or(&m.id);
            let (flaky, fast_med) = match stats.get(key) {
                Some(&(n, passed, _)) if (n >= 1 && passed == 0) || (n >= 2 && passed * 2 < n) => {
                    (true, None)
                }
                Some(&(n, passed, med)) if passed * 4 >= n * 3 => (false, Some(med)),
                _ => (false, None),
            };
            Some(Candidate {
                idx,
                host,
                flaky,
                older,
                spare: spare_per_day(q.get(&m.pool), now),
                fast_med,
            })
        })
        .collect();
    ok.sort_by(|a, b| {
        a.host
            .cmp(&b.host) // non-host pools first
            .then(a.flaky.cmp(&b.flaky)) // reliable before flaky
            .then(a.older.cmp(&b.older)) // current versions before older versions
            .then(a.spare.is_none().cmp(&b.spare.is_none())) // known quota before unknown
            .then(b.spare.unwrap_or(0.0).total_cmp(&a.spare.unwrap_or(0.0))) // more spare/day first
            .then(a.fast_med.is_none().cmp(&b.fast_med.is_none())) // observed fast passing models first
            .then(
                a.fast_med
                    .unwrap_or(u64::MAX)
                    .cmp(&b.fast_med.unwrap_or(u64::MAX)),
            ) // faster median first
            .then(a.idx.cmp(&b.idx)) // config order tiebreak
    });
    ok.into_iter().map(|c| c.idx).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pool_that_resets_soonest_goes_first_and_empty_pools_are_skipped() {
        let mut cfg: Config = toml::from_str(crate::config::DEFAULTS).unwrap();
        let m = |id: &str| crate::config::ModelCfg {
            id: id.into(),
            provider: Provider::Fake,
            model: id.into(),
            pool: id.into(),
        };
        cfg.models = vec![m("week"), m("soon"), m("empty"), m("unknown"), m("claude")];
        let w = |left: f64, days: i64| Window {
            name: "w".into(),
            left: Some(left),
            resets_at: Some(days * 86400),
        };
        let q = QuotaView::from([
            ("week".into(), vec![w(0.9, 7)]),
            ("soon".into(), vec![w(0.5, 1), w(0.9, 7)]),
            ("empty".into(), vec![w(0.05, 1)]),
            ("claude".into(), vec![w(1.0, 1)]),
        ]);
        assert_eq!(candidates(&cfg, &q, "claude", 0), [0, 1, 3, 4]);
        let q = QuotaView::from([
            ("week".into(), vec![w(0.9, 7)]),
            ("soon".into(), vec![w(0.5, 1)]),
        ]);
        assert_eq!(candidates(&cfg, &q, "claude", 0), [1, 0, 2, 3, 4]);
    }

    #[test]
    fn ranked_candidates_deprioritize_flaky_and_older_versions_and_prefer_faster_passing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut cfg: Config = toml::from_str(crate::config::DEFAULTS).unwrap();
        let m = |id: &str, model: &str, pool: &str| crate::config::ModelCfg {
            id: id.into(),
            provider: Provider::Fake,
            model: model.into(),
            pool: pool.into(),
        };
        cfg.models = vec![
            m("flaky", "flaky", "ext"),
            m("fam-1-0", "fam-1-0", "ext"),
            m("slow", "slow", "ext"),
            m("fast", "fast", "ext"),
            m("fam-2-0", "fam-2-0", "host"),
        ];
        // Record one-shot failure (0/1), slow (2/2, 200s), fast (2/2, 40s)
        crate::quota::record_run(dir, "flaky", false, 30.0);
        crate::quota::record_run(dir, "slow", true, 200.0);
        crate::quota::record_run(dir, "slow", true, 200.0);
        crate::quota::record_run(dir, "fast", true, 40.0);
        crate::quota::record_run(dir, "fast", true, 40.0);
        let w = |left: f64| Window {
            name: "w".into(),
            left: Some(left),
            resets_at: Some(86400),
        };
        let q = QuotaView::from([("ext".into(), vec![w(0.9)]), ("host".into(), vec![w(0.9)])]);
        // Expected order: fast (3), slow (2), fam-1-0 (1, older than fam-2-0), flaky (0), host (4)
        assert_eq!(
            candidates_ranked(&cfg, &q, "host", 0, Some(dir), None),
            [3, 2, 1, 0, 4]
        );
    }
}
