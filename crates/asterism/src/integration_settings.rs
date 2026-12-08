use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use asterism_proto::paths::Paths;
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{IntegrationSettings, SettingSpec, SettingType};
use serde_json::{Map, Value};

use crate::agent_settings::{write_atomic, SAVE_LOCK};
use crate::config::Config;
use crate::error::{Error, Result};

type Secrets = BTreeMap<String, BTreeMap<String, String>>;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn invalid(message: String) -> Error {
    Error::new(ErrorKind::InvalidParams, message)
}

fn load_secrets(paths: &Paths) -> Result<Secrets> {
    let path = paths.secrets();
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).map_err(|_| {
            Error::new(
                ErrorKind::Internal,
                format!("{} is not valid TOML; fix or remove it", path.display()),
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Secrets::new()),
        Err(e) => Err(e.into()),
    }
}

/// Atomic like `write_atomic`, but the file is never readable by others, not even briefly.
pub fn write_private(path: &Path, contents: &str) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::new(ErrorKind::Internal, "path has no parent"))?;
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    Ok(result?)
}

/// Every value the integration receives: stored values and secrets, defaults for the rest.
pub fn resolved(paths: &Paths, name: &str, schema: &[SettingSpec]) -> Result<Map<String, Value>> {
    let stored = Config::load(&paths.config())?
        .integrations
        .remove(name)
        .unwrap_or_default();
    let secrets = load_secrets(paths)?.remove(name).unwrap_or_default();
    let mut values = Map::new();
    for spec in schema {
        let value = match spec.kind {
            SettingType::Secret => secrets.get(&spec.key).map(|s| Value::String(s.clone())),
            _ => stored
                .get(&spec.key)
                .and_then(|v| serde_json::to_value(v).ok()),
        };
        if let Some(value) = value.or_else(|| spec.default.clone()) {
            values.insert(spec.key.clone(), value);
        }
    }
    Ok(values)
}

/// Like `resolved`, but never reads or returns a `Secret` setting.
pub fn non_secret_values(
    paths: &Paths,
    name: &str,
    schema: &[SettingSpec],
) -> Result<Map<String, Value>> {
    let open: Vec<SettingSpec> = schema
        .iter()
        .filter(|s| s.kind != SettingType::Secret)
        .cloned()
        .collect();
    resolved(paths, name, &open)
}

/// What to push to a machine: the hub's value or `null` (reset) for each non-secret key the machine knows.
pub fn settings_update(
    hub: &Map<String, Value>,
    hub_schema: &[SettingSpec],
    machine_schema: &[SettingSpec],
) -> Map<String, Value> {
    let hub_secret = |key: &str| {
        hub_schema
            .iter()
            .any(|s| s.key == key && s.kind == SettingType::Secret)
    };
    machine_schema
        .iter()
        .filter(|s| s.kind != SettingType::Secret && !hub_secret(&s.key))
        .map(|s| {
            (
                s.key.clone(),
                hub.get(&s.key).cloned().unwrap_or(Value::Null),
            )
        })
        .collect()
}

pub fn view(paths: &Paths, name: &str, schema: &[SettingSpec]) -> Result<IntegrationSettings> {
    let is_secret = |key: &str| {
        schema
            .iter()
            .any(|s| s.key == key && s.kind == SettingType::Secret)
    };
    let mut settings = IntegrationSettings {
        schema: schema.to_vec(),
        values: BTreeMap::new(),
        secrets_set: Vec::new(),
    };
    for (key, value) in resolved(paths, name, schema)? {
        if is_secret(&key) {
            settings.secrets_set.push(key);
        } else {
            settings.values.insert(key, value);
        }
    }
    Ok(settings)
}

/// Titles of required settings without a value.
pub fn missing(paths: &Paths, name: &str, schema: &[SettingSpec]) -> Result<Vec<String>> {
    let values = resolved(paths, name, schema)?;
    Ok(schema
        .iter()
        .filter(|s| s.required && !values.contains_key(&s.key))
        .map(|s| s.title.clone())
        .collect())
}

pub(crate) fn check(spec: &SettingSpec, value: &Value) -> Result<()> {
    let valid = match (spec.kind, value) {
        (_, Value::Null) => true,
        (SettingType::String | SettingType::Secret, Value::String(_)) => true,
        (SettingType::Bool, Value::Bool(_)) => true,
        (SettingType::Number, Value::Number(_)) => true,
        (SettingType::Enum, Value::String(s)) => spec.options.contains(s),
        _ => false,
    };
    if valid {
        Ok(())
    } else if spec.kind == SettingType::Enum {
        Err(invalid(format!(
            "{}: expected one of {}",
            spec.title,
            spec.options.join(", ")
        )))
    } else {
        let expected = match spec.kind {
            SettingType::Bool => "true or false",
            SettingType::Number => "a number",
            _ => "text",
        };
        Err(invalid(format!("{}: expected {expected}", spec.title)))
    }
}

/// Applies updates; `null` restores the default or clears a secret.
pub fn save(
    paths: &Paths,
    name: &str,
    schema: &[SettingSpec],
    updates: &BTreeMap<String, Value>,
) -> Result<()> {
    let mut checked = Vec::new();
    for (key, value) in updates {
        let spec = schema
            .iter()
            .find(|s| &s.key == key)
            .ok_or_else(|| invalid(format!("unknown setting {key:?}")))?;
        check(spec, value)?;
        checked.push((spec, value));
    }
    let _guard = crate::lock(&SAVE_LOCK);
    let mut config = Config::load(&paths.config())?;
    let mut secrets = load_secrets(paths)?;
    let stored = config.integrations.entry(name.to_string()).or_default();
    let stored_secrets = secrets.entry(name.to_string()).or_default();
    for (spec, value) in checked {
        match (spec.kind, value) {
            (_, Value::Null) => {
                stored.remove(&spec.key);
                stored_secrets.remove(&spec.key);
            }
            (SettingType::Secret, Value::String(secret)) => {
                stored_secrets.insert(spec.key.clone(), secret.clone());
            }
            (_, value) => {
                let value = toml::Value::try_from(value)
                    .map_err(|e| invalid(format!("{}: {e}", spec.title)))?;
                stored.insert(spec.key.clone(), value);
            }
        }
    }
    config.integrations.retain(|_, values| !values.is_empty());
    secrets.retain(|_, values| !values.is_empty());
    let text =
        toml::to_string(&secrets).map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
    write_private(&paths.secrets(), &text)?;
    let text =
        toml::to_string(&config).map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
    write_atomic(&paths.config(), &text)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use serde_json::json;

    fn schema() -> Vec<SettingSpec> {
        serde_json::from_value(json!([
            {"key": "token", "title": "Token", "type": "secret", "required": true},
            {"key": "region", "title": "Region", "type": "enum", "options": ["eu", "us"], "default": "eu"},
            {"key": "verbose", "title": "Verbose", "type": "bool"},
            {"key": "limit", "title": "Limit", "type": "number"}
        ]))
        .unwrap()
    }

    fn temp_paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            home: dir.path().join("h"),
        };
        paths.ensure_dirs().unwrap();
        (dir, paths)
    }

    fn updates(value: serde_json::Value) -> BTreeMap<String, Value> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn non_secret_values_drop_secrets() {
        let (_dir, paths) = temp_paths();
        save(
            &paths,
            "echo",
            &schema(),
            &updates(json!({"token": "hunter2", "verbose": true})),
        )
        .unwrap();
        let values = non_secret_values(&paths, "echo", &schema()).unwrap();
        assert!(!values.contains_key("token"));
        assert_eq!(values.get("verbose"), Some(&json!(true)));
    }

    #[test]
    fn settings_update_resets_cleared_and_skips_unknown() {
        let spec = |key: &str, kind: &str| -> SettingSpec {
            serde_json::from_value(json!({"key": key, "title": key, "type": kind})).unwrap()
        };
        let hub_schema = [
            spec("a", "bool"),
            spec("b", "bool"),
            spec("s", "secret"),
            spec("n", "bool"),
        ];
        let machine_schema = [spec("a", "bool"), spec("b", "bool"), spec("s", "secret")];
        let hub = json!({"a": true, "s": "x", "n": true});
        let update = settings_update(hub.as_object().unwrap(), &hub_schema, &machine_schema);
        assert_eq!(Value::Object(update), json!({"a": true, "b": null}));
    }

    #[test]
    fn defaults_and_missing_required_values() {
        let (_dir, paths) = temp_paths();
        let values = resolved(&paths, "echo", &schema()).unwrap();
        assert_eq!(values.get("region"), Some(&json!("eu")));
        assert_eq!(missing(&paths, "echo", &schema()).unwrap(), ["Token"]);
    }

    #[test]
    fn secrets_are_masked_and_private() {
        let (_dir, paths) = temp_paths();
        save(
            &paths,
            "echo",
            &schema(),
            &updates(json!({"token": "s3cret", "region": "us", "verbose": true, "limit": 5})),
        )
        .unwrap();

        assert_eq!(
            resolved(&paths, "echo", &schema()).unwrap().get("token"),
            Some(&json!("s3cret"))
        );
        let shown = view(&paths, "echo", &schema()).unwrap();
        assert_eq!(shown.secrets_set, ["token"]);
        assert!(!shown.values.contains_key("token"));
        assert_eq!(shown.values.get("region"), Some(&json!("us")));
        assert!(missing(&paths, "echo", &schema()).unwrap().is_empty());

        let config = std::fs::read_to_string(paths.config()).unwrap();
        assert!(
            config.contains("[integrations.echo]") && !config.contains("s3cret"),
            "{config}"
        );
        let mode = std::fs::metadata(paths.secrets())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn null_clears_and_invalid_values_are_rejected() {
        let (_dir, paths) = temp_paths();
        save(
            &paths,
            "echo",
            &schema(),
            &updates(json!({"token": "x", "region": "us"})),
        )
        .unwrap();
        save(
            &paths,
            "echo",
            &schema(),
            &updates(json!({"token": null, "region": null})),
        )
        .unwrap();
        let values = resolved(&paths, "echo", &schema()).unwrap();
        assert_eq!(
            (values.get("token"), values.get("region")),
            (None, Some(&json!("eu")))
        );

        for bad in [
            json!({"region": "mars"}),
            json!({"verbose": "yes"}),
            json!({"limit": "5"}),
            json!({"nope": 1}),
        ] {
            let err = save(&paths, "echo", &schema(), &updates(bad.clone())).unwrap_err();
            assert_eq!(err.kind, ErrorKind::InvalidParams, "{bad}");
        }
    }

    #[test]
    fn malformed_secrets_file_error_does_not_leak_secret() {
        let (_dir, paths) = temp_paths();
        std::fs::write(paths.secrets(), "[integrations.echo]\ntoken = \"s3cret").unwrap();
        let err = resolved(&paths, "echo", &schema()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Internal);
        assert!(!err.message.contains("s3cret"), "{}", err.message);
        assert!(err.message.contains("is not valid TOML"));
    }

    #[test]
    fn write_private_sets_file_mode_0600() {
        let (_dir, paths) = temp_paths();
        std::fs::write(paths.secrets(), "").unwrap();
        std::fs::set_permissions(paths.secrets(), std::fs::Permissions::from_mode(0o644)).unwrap();
        save(
            &paths,
            "echo",
            &schema(),
            &updates(json!({"token": "s3cret"})),
        )
        .unwrap();
        let mode = std::fs::metadata(paths.secrets())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
