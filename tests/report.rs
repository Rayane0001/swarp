mod common;
use common::*;
use relay::quota::{PoolQuota, QuotaView, Source, Window};
use relay::report;

fn setup() -> (tempfile::TempDir, relay::state::Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    std::fs::create_dir_all(&p.dir).unwrap();
    (tmp, p)
}

fn write(p: &relay::state::Paths, name: &str, lines: &[serde_json::Value]) {
    let s: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(p.dir.join(name), s).unwrap();
}

fn view(pools: &[(&str, Option<f64>)]) -> QuotaView {
    pools
        .iter()
        .map(|(n, l)| {
            let windows = l.map(|l| vec![Window { name: "7d".into(), left: Some(l), resets_at: None }]).unwrap_or_default();
            let source = if l.is_some() { Source::Vendor } else { Source::Unknown };
            (n.to_string(), PoolQuota { windows, source, paused_until: None })
        })
        .collect()
}

#[test]
fn status_format() {
    let (_t, p) = setup();
    let mut v = plan_json(vec![task_json("T1", &[]), task_json("T2", &[]), task_json("T3", &[]), task_json("T4", &[]), task_json("T5", &["T6"]), task_json("T6", &[])]);
    v["tasks"][0]["rt"] = serde_json::json!({"status": "merged"});
    v["tasks"][1]["rt"] = serde_json::json!({"status": "blocked", "feedback": "gates failed\nmore detail"});
    v["tasks"][2]["rt"] = serde_json::json!({"status": "impl", "attempts": 1, "feedback": "$ npm test (exit 1)\nboom"});
    v["tasks"][3]["rt"] = serde_json::json!({"status": "needs_approval", "feedback": "new dependency: package.json"});
    v["tasks"][5]["rt"] = serde_json::json!({"status": "skipped"});
    std::fs::write(p.dir.join("plan.json"), v.to_string()).unwrap();
    write(&p, "ledger.jsonl", &[
        serde_json::json!({"task": "T1", "role": "reviewer", "model_id": "a", "degraded": true, "attempt": 0, "input_tokens": 1, "output_tokens": 1, "failed": null, "limit_hit": false}),
        serde_json::json!({"task": "T1", "role": "implementer", "model_id": "a", "degraded": false, "attempt": 0, "input_tokens": 1, "output_tokens": 1, "failed": null, "limit_hit": false}),
        serde_json::json!({"task": "T3", "role": "implementer", "model_id": "a", "degraded": false, "attempt": 0, "input_tokens": 70, "output_tokens": 9, "failed": null, "limit_hit": false}),
    ]);
    write(&p, "runs.jsonl", &[serde_json::json!({"ts": 1, "event": "start", "host": "claude", "merged": 0, "windows": []})]);
    let s = report::status(&p, &view(&[("p1", Some(0.5)), ("claude", Some(0.8)), ("z", None)]));
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines[0], "demo  integration/demo  1/6 merged  1 running  1 blocked");
    assert!(lines.contains(&"T2 blocked: gates failed → .relay/escalations/T2.md"), "{s}");
    assert!(lines.contains(&"T4 needs_approval: new dependency: package.json → .relay/escalations/T4.md"), "{s}");
    assert!(lines.iter().any(|l| l.starts_with("T5 unreachable") && l.contains("T6")), "{s}");
    assert!(lines.contains(&"quota  claude 80%  p1 50%  z ? (host claude)"), "{s}");
    assert!(lines.contains(&"degraded independence: 1 calls"), "{s}");
    assert!(lines.contains(&"T3 impl: 1 calls, 1 retries, 70 in / 9 out  last: $ npm test (exit 1)"), "{s}");
    assert!(lines.len() <= 6 + 4, "{s}");
}

fn win(left: f64, resets_at: i64) -> serde_json::Value {
    serde_json::json!([{"name": "7d", "left": left, "resets_at": resets_at}])
}

fn fixture(p: &relay::state::Paths, extra_run: bool) {
    let mut runs = vec![
        serde_json::json!({"ts": 1000, "event": "start", "host": "claude", "merged": 0, "windows": win(0.80, 999_999)}),
        serde_json::json!({"ts": 2000, "event": "end", "host": "claude", "merged": 5, "windows": win(0.70, 999_999)}),
    ];
    if extra_run {
        runs.push(serde_json::json!({"ts": 3000, "event": "start", "host": "claude", "merged": 5, "windows": win(0.10, 3500)}));
        runs.push(serde_json::json!({"ts": 4000, "event": "end", "host": "claude", "merged": 6, "windows": win(0.95, 608_300)}));
    }
    write(p, "runs.jsonl", &runs);
    write(p, "baselines.jsonl", &[
        serde_json::json!({"ts": 100, "label": "hand", "edge": "begin", "pools": {"claude": win(0.60, 999_999)}}),
        serde_json::json!({"ts": 200, "label": "hand", "edge": "end", "tasks": 2, "pools": {"claude": win(0.50, 999_999)}}),
    ]);
    write(p, "ledger.jsonl", &[
        serde_json::json!({"task": "T1", "role": "implementer", "model_id": "a", "attempt": 0, "input_tokens": 100, "output_tokens": 10, "failed": null, "limit_hit": false, "degraded": false}),
        serde_json::json!({"task": "T1", "role": "reviewer", "model_id": "a", "attempt": 0, "input_tokens": 50, "output_tokens": 0, "failed": "timeout", "limit_hit": false, "degraded": false}),
        serde_json::json!({"task": "T1", "role": "test_author", "model_id": "b", "attempt": 0, "input_tokens": 30, "output_tokens": 30, "failed": null, "limit_hit": false, "degraded": false}),
    ]);
}

#[test]
fn report_ratio() {
    let (_t, p) = setup();
    fixture(&p, false);
    let r = report::report(&p);
    let line = r.lines().find(|l| l.contains("ratio")).unwrap_or_else(|| panic!("{r}"));
    assert!(line.contains("run 2.0%") && line.contains("baseline 5.0%") && line.contains("ratio 0.40"), "{line}");
    let a = r.lines().find(|l| l.starts_with("model a")).unwrap_or_else(|| panic!("{r}"));
    assert!(a.contains("calls 2") && a.contains("first-try ok 50%") && a.contains("in 150") && a.contains("out 10"), "{a}");
    let role = r.lines().find(|l| l.starts_with("role implementer")).unwrap_or_else(|| panic!("{r}"));
    assert!(role.contains("50%"), "{role}");
}

#[test]
fn reset_spanning_excluded() {
    let (_t, p) = setup();
    fixture(&p, true);
    let r = report::report(&p);
    let line = r.lines().find(|l| l.contains("ratio")).unwrap();
    assert!(line.contains("ratio 0.40"), "{line}");
    assert!(r.contains("excluded 1"), "{r}");
}

#[test]
fn baseline_records_snapshots() {
    let (_t, p) = setup();
    report::baseline(&p, "hand", true, None, &view(&[("claude", Some(0.9))])).unwrap();
    report::baseline(&p, "hand", false, Some(3), &view(&[("claude", Some(0.8))])).unwrap();
    let s = std::fs::read_to_string(p.dir.join("baselines.jsonl")).unwrap();
    let l: Vec<serde_json::Value> = s.lines().map(|x| serde_json::from_str(x).unwrap()).collect();
    assert_eq!(l.len(), 2);
    assert_eq!((l[0]["label"].as_str(), l[0]["edge"].as_str()), (Some("hand"), Some("begin")));
    assert_eq!((l[1]["edge"].as_str(), l[1]["tasks"].as_u64()), (Some("end"), Some(3)));
    assert_eq!(l[1]["pools"]["claude"][0]["left"], 0.8);
    assert!(report::baseline(&p, "other", false, Some(1), &view(&[])).is_err(), "end without begin");
}
