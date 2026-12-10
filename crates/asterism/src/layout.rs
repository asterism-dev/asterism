use std::path::Path;

use asterism_proto::types::RemoteConfig;

pub const SERVICE_LABEL: &str = "dev.asterism.asterismd";
pub const MANAGED_MARKER: &str = "managed";

pub fn install_key(asterismd_sha256: &str, asterism_sha256: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest([asterismd_sha256, asterism_sha256].concat());
    format!("{digest:x}")[..16].to_string()
}

pub fn systemd_unit(home: &str) -> String {
    format!(
        "[Unit]\nDescription=Asterism server\n\n[Service]\nEnvironment=\"ASTERISM_HOME=%h/{home}\"\nExecStart=\"%h/{home}/bin/current/asterismd\"\nRestart=always\n\n[Install]\nWantedBy=default.target\n"
    )
}

pub fn launchd_plist(home: &str, user_home: &Path) -> String {
    let user_home = user_home.display();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>Label</key><string>{SERVICE_LABEL}</string>
<key>ProgramArguments</key><array><string>{user_home}/{home}/bin/current/asterismd</string></array>
<key>EnvironmentVariables</key><dict><key>ASTERISM_HOME</key><string>{user_home}/{home}</string></dict>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
</dict>
</plist>"#
    )
}

/// Setup and managing servers open remote access only while nobody configured it.
pub fn remote_config_untouched(config: &RemoteConfig) -> bool {
    *config == RemoteConfig::default()
}

/// Installs and starts the server in `$HOME/$1` as a user service; prints `systemd`, `launchd` or `none`, then `nolinger` if lingering is off.
pub fn service_install_script(home: &str) -> String {
    let unit = systemd_unit(home);
    // Home paths go in as "$h" arguments to printf, so nothing in them is expanded by the shell.
    let plist = launchd_plist("\u{1e}", Path::new("\u{1f}"))
        .split("\u{1f}/\u{1e}")
        .map(|piece| format!("'{}'", piece.replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(r#" "$h" "#);
    // Started only while no daemon listens (a second one would crash-loop on the lock); waits so `attach` cannot race it.
    format!(
        r#"h="$HOME/$1"
wait_socket() {{ i=0; while [ ! -S "$h/asterismd.sock" ] && [ $i -lt 150 ]; do sleep 0.1; i=$((i+1)); done; }}
if [ "$(uname -s)" = Darwin ]; then
  p="$HOME/Library/LaunchAgents/{SERVICE_LABEL}.plist"
  mkdir -p "$HOME/Library/LaunchAgents"
  {{ printf %s {plist}; echo; }} > "$p"
  u=$(id -u)
  if ! launchctl print "gui/$u/{SERVICE_LABEL}" >/dev/null 2>&1 && ! launchctl print "user/$u/{SERVICE_LABEL}" >/dev/null 2>&1 && [ ! -S "$h/asterismd.sock" ]; then
    launchctl bootstrap "gui/$u" "$p" 2>/dev/null || launchctl bootstrap "user/$u" "$p" || exit 1
    wait_socket
  fi
  echo launchd
elif systemctl --user show-environment >/dev/null 2>&1; then
  mkdir -p "$HOME/.config/systemd/user"
  cat > "$HOME/.config/systemd/user/asterismd.service" <<'EOF'
{unit}EOF
  systemctl --user daemon-reload && systemctl --user enable asterismd 2>/dev/null || exit 1
  case "$(systemctl --user is-active asterismd)" in
    active|activating|reloading) wait_socket ;;
    *) [ -S "$h/asterismd.sock" ] || {{ systemctl --user start asterismd || exit 1; wait_socket; }} ;;
  esac
  echo systemd
  [ "$(loginctl show-user "$USER" --property=Linger --value 2>/dev/null)" = yes ] || loginctl enable-linger "$USER" >/dev/null 2>&1 || echo nolinger
else
  echo none
fi"#
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{install_key, launchd_plist, service_install_script, systemd_unit};

    const KEY_AA_BB: &str = "fa0dafbf43f1f551";

    #[test]
    fn install_key_matches_plan3_scheme() {
        let (a, b) = ("aa".repeat(32), "bb".repeat(32));
        assert_eq!(install_key(&a, &b), KEY_AA_BB);
        assert_eq!(install_key(&a, &b).len(), 16);
        assert_ne!(install_key(&a, &b), install_key(&b, &a));
    }

    #[test]
    fn systemd_unit_runs_current_with_home() {
        let unit = systemd_unit(".asterism");
        assert!(
            unit.contains("ExecStart=\"%h/.asterism/bin/current/asterismd\""),
            "{unit}"
        );
        assert!(
            unit.contains("Environment=\"ASTERISM_HOME=%h/.asterism\""),
            "{unit}"
        );
        assert!(unit.contains("Restart=always"), "{unit}");
    }

    #[test]
    fn launchd_plist_keeps_alive() {
        let plist = launchd_plist(".asterism", Path::new("$HOME"));
        assert!(plist.contains("<key>KeepAlive</key><true/>"), "{plist}");
        assert!(
            plist.contains("<key>ASTERISM_HOME</key><string>$HOME/.asterism</string>"),
            "{plist}"
        );
        assert!(
            plist.contains("<string>$HOME/.asterism/bin/current/asterismd</string>"),
            "{plist}"
        );
    }

    #[test]
    fn service_script_writes_plist_without_expanding_home() {
        let home = ".a $(touch x)`y`'\\";
        let script = service_install_script(home);
        let start = script.find("{ printf").unwrap();
        let end = script.find(r#" > "$p""#).unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(r#"h="/u/$1"; {}"#, &script[start..end]))
            .args(["sh", home])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            launchd_plist(home, Path::new("/u")) + "\n"
        );
    }
}
