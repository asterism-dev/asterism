mod echo;
mod vmfake;

pub use echo::Echo;
pub use vmfake::VmFake;

use std::path::PathBuf;
use std::sync::Arc;

use super::Integrations;

impl Integrations {
    /// With fixtures requested, only they and Claude (for hook tests) remain, so tests never reach real accounts.
    pub fn from_test_env(self) -> Self {
        let wanted = std::env::var("ASTERISM_TEST_FIXTURES").unwrap_or_default();
        if wanted.trim().is_empty() {
            return self;
        }
        let wanted: Vec<&str> = wanted.split(',').map(str::trim).collect();
        let mut list = self.agents_only().all().to_vec();
        if wanted.contains(&"echo") {
            list.push(Arc::new(Echo {
                log: std::env::var_os("FIXTURE_LOG").map(PathBuf::from),
                mode: std::env::var("FIXTURE_MODE").unwrap_or_default(),
                prs: std::env::var_os("FIXTURE_PRS").map(PathBuf::from),
                review: std::env::var_os("FIXTURE_REVIEW").map(PathBuf::from),
            }));
        }
        if wanted.contains(&"vmfake") {
            list.push(Arc::new(VmFake {
                vms: std::env::var_os("FIXTURE_VMS")
                    .map(PathBuf::from)
                    .unwrap_or_default(),
                fail: std::env::var("FIXTURE_FAIL").unwrap_or_default(),
                destination: std::env::var("FIXTURE_DESTINATION").unwrap_or_default(),
                resume_destination: std::env::var("FIXTURE_RESUME_DESTINATION").unwrap_or_default(),
                require_region: std::env::var("FIXTURE_REQUIRED").is_ok_and(|v| !v.is_empty()),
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
        let echo = Echo::default();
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
            ..Echo::default()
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
            ..VmFake::default()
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
            ..VmFake::default()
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
        let echo = Echo::default();
        let all = Integrations::with(vec![Arc::new(echo)]);
        assert!(all.forge("echo-forge").is_some());
        assert!(all.task_source("echo-issues").is_some());
    }

    #[tokio::test]
    async fn fixtures_use_their_own_config_not_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let prs = dir.path().join("prs.json");
        std::fs::write(&prs, r#"{"feat":{"number":1}}"#).unwrap();
        let echo = Echo {
            prs: Some(prs),
            ..Echo::default()
        };
        let found = echo
            .call(
                method::FORGE_PULL_REQUESTS,
                json!({"branches": ["feat", "other"]}),
                Map::new(),
            )
            .await
            .unwrap();
        assert_eq!(found, json!([{"branch": "feat", "pr": {"number": 1}}]));

        let fake = VmFake {
            vms: dir.path().join("vms.json"),
            destination: "u@created".into(),
            require_region: true,
            ..VmFake::default()
        };
        let created = fake
            .call(
                method::MACHINE_PROVIDER_CREATE,
                json!({"provider": "vmfake", "name": "n"}),
                Map::new(),
            )
            .await
            .unwrap();
        assert_eq!(created["destination"], "u@created");
        let list = fake
            .call(method::MACHINE_PROVIDER_LIST, json!({}), Map::new())
            .await
            .unwrap();
        assert_eq!(list["create_options"][3]["key"], "region");
    }
}
