//! Pure quota-aware model selection.

use crate::config::Config;
use crate::plan::{Difficulty, Task};
use crate::quota::{PoolQuota, QuotaView};
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    TestAuthor,
    Implementer,
    Reviewer,
    Arbiter,
}

#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// Preferred model tier (1 or 2).
    pub tier: u8,
    pub avoid_family: Option<&'a str>,
    pub host_pool: &'a str,
    pub now: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    /// Index in `cfg.models`.
    pub model: usize,
    /// True when `avoid_family` was requested but only that family had eligible candidates.
    pub degraded: bool,
}

/// Returns the minimum known remaining fraction across a pool's windows, or `None` if unknown.
fn pool_headroom(pq: Option<&PoolQuota>) -> Option<f64> {
    pq?.windows
        .iter()
        .filter_map(|w| w.left.filter(|l| l.is_finite()))
        .min_by(f64::total_cmp)
}

/// Selects the best eligible model from `cfg.models` according to quota, tier, and family diversity.
pub fn pick(cfg: &Config, q: &QuotaView, req: &Request) -> Option<Pick> {
    let mut candidates: Vec<(usize, &crate::config::ModelCfg, Option<f64>)> = cfg
        .models
        .iter()
        .enumerate()
        .filter_map(|(idx, m)| {
            let pq = q.get(&m.pool);
            if pq.and_then(|p| p.paused_until).is_some_and(|u| u > req.now) {
                return None;
            }
            let headroom = pool_headroom(pq);
            if let Some(left) = headroom {
                if left < cfg.min_left {
                    return None;
                }
                if m.pool == req.host_pool && left < cfg.host_reserve {
                    return None;
                }
            }
            Some((idx, m, headroom))
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }

    let mut degraded = false;
    if let Some(avoid) = req.avoid_family {
        if candidates.iter().any(|(_, m, _)| m.family != avoid) {
            candidates.retain(|(_, m, _)| m.family != avoid);
        } else {
            degraded = true;
        }
    }

    let best = candidates
        .into_iter()
        .min_by(|(i1, m1, h1), (i2, m2, h2)| {
            (m1.tier != req.tier)
                .cmp(&(m2.tier != req.tier))
                .then_with(|| (m1.pool == req.host_pool).cmp(&(m2.pool == req.host_pool)))
                .then_with(|| h1.is_none().cmp(&h2.is_none()))
                .then_with(|| match (h1, h2) {
                    (Some(a), Some(b)) => b.total_cmp(a),
                    _ => Ordering::Equal,
                })
                .then_with(|| i1.cmp(i2))
        })?;

    Some(Pick {
        model: best.0,
        degraded,
    })
}

/// Returns the preferred model tier for `role` on task `t`.
pub fn tier_for(role: Role, t: &Task) -> u8 {
    match role {
        Role::Arbiter => 1,
        Role::Implementer => {
            if t.difficulty == Difficulty::Hard || t.rt.attempts >= 1 {
                1
            } else {
                2
            }
        }
        Role::Reviewer => {
            if t.difficulty == Difficulty::Hard {
                1
            } else {
                2
            }
        }
        Role::TestAuthor => 2,
    }
}
