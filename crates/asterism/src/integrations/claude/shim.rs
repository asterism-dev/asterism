use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::Value;

/// Adds asterism's status hooks to a `claude` typed in a session shell, unless the caller passes its own `--settings`.
const SCRIPT: &str = r#"#!/bin/sh
shim=@DIR@
settings="$shim/claude-settings.json"
set -f
IFS=:
rest=
for d in $PATH; do
    [ "$d" = "$shim" ] || rest="${rest:+$rest:}$d"
done
unset IFS
set +f
PATH=$rest
export PATH
for a in "$@"; do
    case $a in
        --settings | --settings=*) exec claude "$@" ;;
    esac
done
[ -f "$settings" ] || exec claude "$@"
exec claude --settings "$settings" "$@"
"#;

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub fn install(dir: &Path, settings: &Value) -> io::Result<()> {
    let quoted = dir
        .to_str()
        .map(sh_quote)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "shim dir is not UTF-8"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("claude-settings.json"), settings.to_string())?;
    let script = dir.join("claude");
    std::fs::write(&script, SCRIPT.replace("@DIR@", &quoted))?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn run(shim: &Path, path: &str, args: &[&str]) -> std::process::Output {
        Command::new("sh")
            .arg(shim.join("claude"))
            .args(args)
            .env_clear()
            .env("PATH", path)
            .output()
            .unwrap()
    }

    #[test]
    fn shim_adds_settings_once() {
        let root = tempfile::tempdir().unwrap();
        let shim = root.path().join("shim dir's");
        let fake = root.path().join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        let fake_claude = fake.join("claude");
        std::fs::write(&fake_claude, "#!/bin/sh\necho \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        install(&shim, &serde_json::json!({"hooks": {}})).unwrap();
        let mode = std::fs::metadata(shim.join("claude"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        let path = format!("{}:{}:/usr/bin:/bin", shim.display(), fake.display());

        let out = run(&shim, &path, &["foo"]);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            format!("--settings {}/claude-settings.json foo", shim.display())
        );
        let out = run(&shim, &path, &["--settings", "x", "foo"]);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            "--settings x foo"
        );
        let out = run(&shim, &path, &["--settings=x"]);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            "--settings=x"
        );

        std::fs::remove_file(shim.join("claude-settings.json")).unwrap();
        let out = run(&shim, &path, &["foo"]);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "foo");
    }

    #[test]
    fn shim_does_not_find_itself() {
        let root = tempfile::tempdir().unwrap();
        let shim = root.path().join("shim");
        install(&shim, &serde_json::json!({})).unwrap();
        let mut child = Command::new("sh")
            .arg(shim.join("claude"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", shim.display()))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("shim kept running: it found itself on PATH");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(!status.success());
    }
}
