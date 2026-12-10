#![cfg(feature = "test-fixtures")]

mod common;

use common::Node;

#[test]
fn tasks_show_their_pull_request() {
    let dir = tempfile::tempdir().unwrap();
    let prs = dir.path().join("prs.json");
    let node = Node::with_echo(&[("FIXTURE_PRS", prs.to_str().unwrap())]);
    common::run_git(
        node.repo(),
        &["remote", "add", "origin", "https://echo.test/acme/demo.git"],
    );
    let created = node.json(&["task", "new", "--no-agent", "Fix login"]);
    let branch = created["task"]["branch"].as_str().unwrap().to_string();
    std::fs::write(&prs, serde_json::json!({ (branch): {"number": 7, "url": "https://echo.test/pr/7", "title": "T", "state": "open",
        "review": "none", "checks": {"state": "failure", "failing": ["lint"]}} }).to_string()).unwrap();

    let refreshed = node.json(&["pr", "refresh"]);
    assert_eq!(refreshed["prs"][0]["pr"]["number"], 7);
    let tasks = node.json(&["task", "list"]);
    assert_eq!(tasks[0]["pr"]["checks"]["failing"][0], "lint");
    let text = String::from_utf8_lossy(&node.cmd(&["task", "list"]).stdout).into_owned();
    assert!(
        text.lines()
            .next()
            .unwrap()
            .ends_with("\t#7 open, checks failing"),
        "{text}"
    );
}
