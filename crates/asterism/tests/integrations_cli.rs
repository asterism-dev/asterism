#![cfg(feature = "test-fixtures")]

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

use common::Node;

fn integration<'a>(list: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {list}"))
}

fn echo_node() -> Node {
    Node::with_env(&[("ASTERISM_TEST_FIXTURES", "echo")])
}

#[test]
fn list_reports_capabilities_and_missing_settings() {
    let node = Node::new();
    let list = node.json(&["integration", "list"]);
    let names: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["claude", "github", "linear", "observatory"]);
    assert_eq!(integration(&list, "github")["display_name"], "GitHub");
    assert_eq!(
        integration(&list, "claude")["needs_setup"],
        serde_json::json!([])
    );
    assert_eq!(
        integration(&list, "linear")["needs_setup"],
        serde_json::json!(["API key"])
    );
    let text = String::from_utf8_lossy(&node.cmd(&["integration", "list"]).stdout).into_owned();
    assert!(
        text.contains("Linear (linear)\tneeds setup (API key)\ttask_source:linear"),
        "{text}"
    );
}

#[test]
fn fixtures_replace_all_integrations_but_claude() {
    let list = echo_node().json(&["integration", "list"]);
    let names: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["claude", "echo"]);
    let echo = integration(&list, "echo");
    assert_eq!(echo["needs_setup"], serde_json::json!(["Token"]));
    assert_eq!(
        echo["capabilities"],
        serde_json::json!([
            "agent:echo-agent",
            "forge:echo-forge",
            "task_source:echo-issues"
        ])
    );
}

#[test]
fn config_sets_values_and_masks_secrets() {
    let node = echo_node();
    node.json(&["integration", "config", "echo", "region", "us"]);
    assert!(!node
        .cmd(&["integration", "config", "echo", "region", "mars"])
        .status
        .success());

    let mut child = node
        .command(&["integration", "config", "echo", "token"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"s3cret\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let mut empty = node
        .command(&["integration", "config", "echo", "token"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    empty.stdin.take().unwrap().write_all(b"\n").unwrap();
    let out = empty.wait_with_output().unwrap();
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("cannot be empty")
    );

    let shown = node.cmd(&["integration", "config", "echo"]);
    let text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        text.contains("region = \"us\"")
            && text.contains("token = <set>")
            && !text.contains("s3cret"),
        "{text}"
    );
    let json = node.json(&["integration", "config", "echo"]);
    assert_eq!(json["secrets_set"], serde_json::json!(["token"]));
    assert!(!json.to_string().contains("s3cret"));
    let mode = std::fs::metadata(node.home().join("secrets.toml"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let config = std::fs::read_to_string(node.home().join("config.toml")).unwrap();
    assert!(config.contains("[integrations.echo]"), "{config}");
    assert_eq!(
        integration(&node.json(&["integration", "list"]), "echo")["needs_setup"],
        serde_json::json!([])
    );

    node.json(&["integration", "config", "echo", "token", "--clear"]);
    assert_eq!(
        integration(&node.json(&["integration", "list"]), "echo")["needs_setup"],
        serde_json::json!(["Token"])
    );
}

#[test]
fn removed_plugin_commands_are_unknown() {
    let node = Node::new();
    for args in [&["plugin", "list"][..], &["store", "list"]] {
        assert!(!node.cmd(args).status.success(), "{args:?}");
    }
}
