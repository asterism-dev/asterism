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
# A claude started by another claude would report its hooks to the outer session.
[ -n "$CLAUDECODE" ] && exec claude "$@"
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

/// zsh startup files for `ZDOTDIR`: each sources the user's own from `ASTERISM_USER_ZDOTDIR`, and `.zshrc` then puts the shims first on PATH again.
const ZSH_FILES: [(&str, &str); 4] = [
    (
        ".zshenv",
        r#"_asterism_zdotdir=$ZDOTDIR
ZDOTDIR=$ASTERISM_USER_ZDOTDIR
[[ -f $ZDOTDIR/.zshenv ]] && source $ZDOTDIR/.zshenv
ASTERISM_USER_ZDOTDIR=$ZDOTDIR
ZDOTDIR=$_asterism_zdotdir
"#,
    ),
    (
        ".zprofile",
        r#"ZDOTDIR=$ASTERISM_USER_ZDOTDIR
[[ -f $ZDOTDIR/.zprofile ]] && source $ZDOTDIR/.zprofile
ZDOTDIR=$_asterism_zdotdir
"#,
    ),
    (
        ".zshrc",
        r#"ZDOTDIR=$ASTERISM_USER_ZDOTDIR
# macOS /etc/zshrc set HISTFILE from our ZDOTDIR; keep the history where the user's shells keep it.
[[ $HISTFILE == $_asterism_zdotdir/* ]] && HISTFILE=$ZDOTDIR/.zsh_history
[[ -f $ZDOTDIR/.zshrc ]] && source $ZDOTDIR/.zshrc
path=(${_asterism_zdotdir:h} ${path:#${_asterism_zdotdir:h}})
"#,
    ),
    // Only reached by non-interactive login shells: otherwise `.zshrc` already handed ZDOTDIR back.
    (
        ".zlogin",
        r#"ZDOTDIR=$ASTERISM_USER_ZDOTDIR
[[ -f $ZDOTDIR/.zlogin ]] && source $ZDOTDIR/.zlogin
"#,
    ),
];

/// `dir` must sit inside the shim dir: `.zshrc` puts its parent first on PATH.
pub fn install_zsh(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, contents) in ZSH_FILES {
        std::fs::write(dir.join(name), contents)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn run(shim: &Path, path: &str, args: &[&str]) -> std::process::Output {
        run_with(shim, path, &[], args)
    }

    fn run_with(
        shim: &Path,
        path: &str,
        env: &[(&str, &str)],
        args: &[&str],
    ) -> std::process::Output {
        Command::new("sh")
            .arg(shim.join("claude"))
            .args(args)
            .env_clear()
            .env("PATH", path)
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    /// Installs the shim and an echoing fake `claude`; returns the shim dir and a PATH with both.
    fn shim_with_fake(root: &Path) -> (std::path::PathBuf, String) {
        let shim = root.join("shim dir's");
        let fake = root.join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        let fake_claude = fake.join("claude");
        std::fs::write(&fake_claude, "#!/bin/sh\necho \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        install(&shim, &serde_json::json!({"hooks": {}})).unwrap();
        let path = format!("{}:{}:/usr/bin:/bin", shim.display(), fake.display());
        (shim, path)
    }

    #[test]
    fn shim_passes_through_inside_claude_code() {
        let root = tempfile::tempdir().unwrap();
        let (shim, path) = shim_with_fake(root.path());
        let out = run_with(&shim, &path, &[("CLAUDECODE", "1")], &["-p", "hi"]);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "-p hi");
    }

    #[test]
    fn shim_adds_settings_once() {
        let root = tempfile::tempdir().unwrap();
        let (shim, path) = shim_with_fake(root.path());
        let mode = std::fs::metadata(shim.join("claude"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);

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

    #[test]
    fn zsh_integration_sources_user_files_and_keeps_the_shim_first() {
        if Command::new("zsh").arg("-c").arg("true").status().is_err() {
            eprintln!("zsh not installed, skipping");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let shim = root.path().join("shim dir");
        let user = root.path().join("user");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join(".zshenv"), "ENV_MARKER=1\n").unwrap();
        std::fs::write(
            user.join(".zshrc"),
            "PATH=/somewhere/else:$PATH\nRC_MARKER=1\n",
        )
        .unwrap();
        install(&shim, &serde_json::json!({})).unwrap();
        install_zsh(&shim.join("zsh")).unwrap();
        let out = Command::new("zsh")
            .args([
                "-i",
                "-c",
                "command -v claude; echo $ENV_MARKER$RC_MARKER; echo $ZDOTDIR; echo $PATH; echo $HISTFILE",
            ])
            .env_clear()
            .env("HOME", root.path())
            .env("ZDOTDIR", shim.join("zsh"))
            .env("ASTERISM_USER_ZDOTDIR", &user)
            // Stands in for macOS /etc/zshrc, which sets it while ZDOTDIR is still ours.
            .env("HISTFILE", shim.join("zsh/.zsh_history"))
            .env("PATH", format!("{}:/usr/bin:/bin", shim.display()))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            lines,
            [
                shim.join("claude").display().to_string(),
                "11".into(),
                user.display().to_string(),
                format!("{}:/somewhere/else:/usr/bin:/bin", shim.display()),
                user.join(".zsh_history").display().to_string(),
            ],
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
