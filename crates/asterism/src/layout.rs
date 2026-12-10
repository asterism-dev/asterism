use std::path::Path;

pub const SERVICE_LABEL: &str = "dev.asterism.asterismd";
pub const MANAGED_MARKER: &str = "managed";

pub fn install_key(asterismd_sha256: &str, asterism_sha256: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest([asterismd_sha256, asterism_sha256].concat());
    format!("{digest:x}")[..16].to_string()
}

pub fn systemd_unit(home: &str) -> String {
    format!(
        "[Unit]\nDescription=Asterism server\n\n[Service]\nEnvironment=ASTERISM_HOME=%h/{home}\nExecStart=\"%h/{home}/bin/current/asterismd\"\nRestart=always\n\n[Install]\nWantedBy=default.target\n"
    )
}

/// Managed installs pass `$HOME` as `user_home`: the unquoted heredoc that writes the plist expands it on the machine.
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use sha2::{Digest, Sha256};

    use super::{install_key, launchd_plist, systemd_unit};

    #[test]
    fn install_key_matches_plan3_scheme() {
        let (a, b) = ("aa".repeat(32), "bb".repeat(32));
        let expected = format!("{:x}", Sha256::digest(format!("{a}{b}")))[..16].to_string();
        assert_eq!(install_key(&a, &b), expected);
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
            unit.contains("Environment=ASTERISM_HOME=%h/.asterism"),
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
}
