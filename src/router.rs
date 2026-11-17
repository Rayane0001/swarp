//! Quota-aware model choice: which configured models can take a call now, best first.

use crate::config::{Config, Provider};
use crate::quota::{PoolQuota, QuotaView};

fn provider_available(provider: Provider) -> bool {
    match provider {
        Provider::Fake => true,
        Provider::Claude => crate::host::on_path("claude"),
        Provider::Agy => crate::host::on_path("agy"),
    }
}

/// The lowest known remaining fraction across a pool's live windows, or `None` if unknown.
fn headroom(pq: Option<&PoolQuota>, now: i64) -> Option<f64> {
    pq?.windows
        .iter()
        .filter(|w| !w.resets_at.is_some_and(|r| r <= now))
        .filter_map(|w| w.left.filter(|l| l.is_finite()))
        .min_by(f64::total_cmp)
}

/// Indexes of models that can take a call: pools with known headroom first (most left first), the host's own
/// pool last, configuration order breaking ties. Pools under `min_left` (or `host_reserve` for the host's pool)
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
            (!left.is_some_and(|l| l < floor)).then_some((i, host, left))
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
