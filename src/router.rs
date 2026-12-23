// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Quota-aware model choice: which configured models can take a call now, best first.

use crate::config::{Config, Provider};
use crate::quota::{QuotaView, Window};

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
    let mut ok: Vec<(usize, bool, Option<f64>)> = cfg
        .models
        .iter()
        .enumerate()
        .filter(|(_, m)| provider_available(m.provider))
        .filter_map(|(i, m)| {
            let host = m.pool == host_pool;
            let left = headroom(q.get(&m.pool), now);
            let floor = if host { cfg.host_reserve } else { cfg.min_left };
            (!left.is_some_and(|l| l < floor)).then_some((
                i,
                host,
                spare_per_day(q.get(&m.pool), now),
            ))
        })
        .collect();
    ok.sort_by(|(i1, h1, l1), (i2, h2, l2)| {
        h1.cmp(h2)
            .then(l1.is_none().cmp(&l2.is_none()))
            .then(l2.unwrap_or(0.0).total_cmp(&l1.unwrap_or(0.0)))
            .then(i1.cmp(i2))
    });
    ok.into_iter().map(|(i, _, _)| i).collect()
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
}
