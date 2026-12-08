mod echo;
mod vmfake;

pub use echo::Echo;
pub use vmfake::VmFake;

use std::path::PathBuf;
use std::sync::Arc;

use super::Integrations;

impl Integrations {
    pub fn from_test_env(self) -> Self {
        let wanted = std::env::var("ASTERISM_TEST_FIXTURES").unwrap_or_default();
        let wanted: Vec<&str> = wanted.split(',').map(str::trim).collect();
        let mut list = self.all().to_vec();
        if wanted.contains(&"echo") {
            list.push(Arc::new(Echo {
                log: std::env::var_os("FIXTURE_LOG").map(PathBuf::from),
                mode: std::env::var("FIXTURE_MODE").unwrap_or_default(),
            }));
        }
        if wanted.contains(&"vmfake") {
            list.push(Arc::new(VmFake {
                vms: std::env::var_os("FIXTURE_VMS")
                    .map(PathBuf::from)
                    .unwrap_or_default(),
                fail: std::env::var("FIXTURE_FAIL").unwrap_or_default(),
            }));
        }
        Self::with(list)
    }
}

#[cfg(test)]
mod tests {
    use super::super::protocol::method;
    use super::super::Integration;
    use super::*;
    use asterism_proto::rpc::ErrorKind;
    use serde_json::{json, Map};

    #[tokio::test]
    async fn echo_searches_issues() {
        let echo = Echo {
            log: None,
            mode: String::new(),
        };
        let hits = echo
            .call(
                method::TASK_SOURCE_SEARCH,
                json!({"query": "login", "assigned_to_me": false}),
                Map::new(),
            )
            .await
            .unwrap();
        assert_eq!(hits[0]["key"], "ECH-1");
    }

    #[tokio::test]
    async fn echo_unknown_issue_is_not_found_and_calls_are_logged() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let echo = Echo {
            log: Some(log.clone()),
            mode: String::new(),
        };
        let err = echo
            .call(method::TASK_SOURCE_GET, json!({"key": "NOPE"}), Map::new())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        echo.call(
            method::TASK_SOURCE_SEARCH,
            json!({"query": "dark"}),
            Map::new(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(log).unwrap(), "search dark False\n");
    }

    #[tokio::test]
    async fn vmfake_lists_vms_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let vms = dir.path().join("vms.json");
        std::fs::write(
            &vms,
            r#"{"vms":{"a":{"name":"one","state":"running","destination":"u@one"}},"calls":[]}"#,
        )
        .unwrap();
        let fake = VmFake {
            vms,
            fail: String::new(),
        };
        let list = fake
            .call(
                method::MACHINE_PROVIDER_LIST,
                json!({"provider": "vmfake"}),
                Map::new(),
            )
            .await
            .unwrap();
        assert_eq!(list["vms"][0]["name"], "one");
    }

    #[tokio::test]
    async fn vmfake_create_hibernate_delete_and_forced_failure() {
        let dir = tempfile::tempdir().unwrap();
        let vms = dir.path().join("vms.json");
        let fake = VmFake {
            vms: vms.clone(),
            fail: method::MACHINE_PROVIDER_DELETE.into(),
        };
        let created = fake
            .call(
                method::MACHINE_PROVIDER_CREATE,
                json!({"provider": "vmfake", "name": "n"}),
                Map::new(),
            )
            .await
            .unwrap();
        assert_eq!(created["ref"], "vm-1");
        fake.call(
            method::MACHINE_PROVIDER_HIBERNATE,
            json!({"provider": "vmfake", "ref": "vm-1"}),
            Map::new(),
        )
        .await
        .unwrap();
        let state: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&vms).unwrap()).unwrap();
        assert_eq!(state["vms"]["vm-1"]["state"], "hibernated");
        let err = fake
            .call(
                method::MACHINE_PROVIDER_DELETE,
                json!({"provider": "vmfake", "ref": "vm-1"}),
                Map::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PluginError);
    }

    #[test]
    fn specs_are_registered() {
        let all = Integrations::default().from_test_env();
        assert!(all.all().is_empty());
        let echo = Echo {
            log: None,
            mode: String::new(),
        };
        let all = Integrations::with(vec![Arc::new(echo)]);
        assert!(all.forge("echo-forge").is_some());
        assert!(all.task_source("echo-issues").is_some());
    }
}
