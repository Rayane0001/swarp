mod common;
use relay::plan::Task;
use relay::prompts;
use relay::router::Role;

const ROLES: [Role; 4] = [Role::TestAuthor, Role::Implementer, Role::Reviewer, Role::Arbiter];
const ANCHORS: [&str; 5] = ["e.g.", "for example", "such as", "like this", "hint"];

fn task() -> Task {
    let mut v = common::task_json("T1", &[]);
    v["acceptance"] = serde_json::json!(["a1", "a2"]);
    v["verify"] = serde_json::json!(["v1", "v2"]);
    v["tests"] = serde_json::json!(["t1", "t 2"]);
    serde_json::from_value(v).unwrap()
}

#[test]
fn preambles_short() {
    for r in ROLES {
        let n = prompts::preamble(r).split_whitespace().count();
        assert!(n > 0 && n <= 110, "{n} words");
    }
}

#[test]
fn no_anchoring() {
    for r in ROLES {
        let p = prompts::prompt(r, &task(), Some("x")).to_lowercase();
        for a in ANCHORS {
            assert!(!p.contains(a), "{a} in {p}");
        }
    }
}

#[test]
fn block_order_and_omissions() {
    let t = task();
    assert_eq!(
        prompts::task_block(&t, Role::Reviewer, None),
        "Task T1: title T1\nGoal: g\nAcceptance:\n- a1\n- a2\nVerify: v1; v2\nTests: t1, t 2"
    );
    assert_eq!(
        prompts::task_block(&t, Role::TestAuthor, Some("fb line\nmore")),
        "Task T1: title T1\nGoal: g\nAcceptance:\n- a1\n- a2\nVerify: v1; v2\nTests: t1, t 2\nFeedback:\nfb line\nmore"
    );
    let mut bare = t.clone();
    bare.acceptance.clear();
    bare.tests.clear();
    assert_eq!(prompts::task_block(&bare, Role::Arbiter, Some("")), "Task T1: title T1\nGoal: g\nVerify: v1; v2");
    let p = prompts::prompt(Role::Implementer, &t, None);
    assert_eq!(p, format!("{}\n\n{}", prompts::preamble(Role::Implementer), prompts::task_block(&t, Role::Implementer, None)));
    assert_eq!(prompts::preamble(Role::Implementer), include_str!("../prompts/implementer.md").trim_end());
}

#[test]
fn schemas_valid_json() {
    for r in ROLES {
        let s: serde_json::Value = serde_json::from_str(prompts::schema(r)).unwrap();
        assert_eq!(s["type"], "object");
        assert_eq!(s["additionalProperties"], false);
    }
    let req = |r| -> Vec<String> {
        let s: serde_json::Value = serde_json::from_str(prompts::schema(r)).unwrap();
        let mut v: Vec<String> = s["required"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().into()).collect();
        v.sort();
        v
    };
    assert_eq!(req(Role::Implementer), ["files_changed", "status", "summary"]);
    assert_eq!(req(Role::TestAuthor), ["files_changed", "status", "summary"]);
    assert_eq!(req(Role::Reviewer), ["issues", "summary", "verdict"]);
    assert_eq!(req(Role::Arbiter), ["action", "guidance"]);
    let s: serde_json::Value = serde_json::from_str(prompts::schema(Role::Implementer)).unwrap();
    assert_eq!(s["properties"]["status"]["enum"], serde_json::json!(["done", "blocked", "test_disputed"]));
    let s: serde_json::Value = serde_json::from_str(prompts::schema(Role::Reviewer)).unwrap();
    assert_eq!(s["properties"]["issues"]["items"]["properties"]["severity"]["enum"], serde_json::json!(["high", "low"]));
    let s: serde_json::Value = serde_json::from_str(prompts::schema(Role::Arbiter)).unwrap();
    assert_eq!(s["properties"]["action"]["enum"], serde_json::json!(["retry", "tests", "block"]));
}

#[test]
fn reviewer_gets_diff_path_not_diff() {
    let p = prompts::prompt(Role::Reviewer, &task(), Some(".relay/runs/T1/review-1.diff"));
    assert!(p.ends_with("\nDiff: .relay/runs/T1/review-1.diff"), "{p}");
    assert!(!p.contains("Feedback:"));
}

#[test]
fn prompts_state_required_schema_fields() {
    let t = task();
    let ta = prompts::prompt(Role::TestAuthor, &t, None);
    for key in ["status", "done", "blocked", "summary", "files_changed"] {
        assert!(ta.contains(key), "test_author prompt missing {key}:\n{ta}");
    }
    let im = prompts::prompt(Role::Implementer, &t, None);
    for key in ["status", "done", "blocked", "test_disputed", "summary", "files_changed"] {
        assert!(im.contains(key), "implementer prompt missing {key}:\n{im}");
    }
    let rv = prompts::prompt(Role::Reviewer, &t, Some("d.diff"));
    for key in ["verdict", "approve", "changes", "issues", "severity", "file", "note", "summary"] {
        assert!(rv.contains(key), "reviewer prompt missing {key}:\n{rv}");
    }
    let ar = prompts::prompt(Role::Arbiter, &t, Some("fb"));
    for key in ["action", "retry", "tests", "block", "guidance"] {
        assert!(ar.contains(key), "arbiter prompt missing {key}:\n{ar}");
    }
}

#[test]
fn files_and_test_author_notes_reach_the_implementer() {
    let mut t = task();
    t.files = vec!["src/a.rs".into(), "src/b.rs".into()];
    t.rt.notes = Some("n1".into());
    let im = prompts::task_block(&t, Role::Implementer, None);
    assert!(im.contains("Files: src/a.rs, src/b.rs") && im.contains("Test author notes: n1"));
    assert!(!prompts::task_block(&t, Role::Reviewer, None).contains("notes"));
}

#[test]
fn implementer_owns_tests_unless_a_test_author_wrote_them() {
    let mut t = task();
    assert!(prompts::prompt(Role::Implementer, &t, None).contains("yours to write"));
    t.rt.test_family = Some("f".into());
    let p = prompts::prompt(Role::Implementer, &t, None);
    assert!(p.contains("never edit them") && !p.contains("yours to write"));
    assert!(prompts::followup(Some("gate output")).contains("gate output"));
}
