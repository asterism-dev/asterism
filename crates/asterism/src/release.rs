use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::machines::install::sha256_file;

const DEFAULT_RELEASE_URL: &str = "https://github.com/asterism-dev/asterism/releases";

/// The releases page that `download/v<version>/…` and `latest` hang off.
pub fn release_base() -> String {
    std::env::var("ASTERISM_RELEASE_URL")
        .unwrap_or_else(|_| DEFAULT_RELEASE_URL.into())
        .trim_end_matches('/')
        .to_string()
}

/// Set by the release workflow; other builds' version numbers don't match a published release.
pub fn is_release_build() -> bool {
    option_env!("ASTERISM_RELEASE") == Some("1")
}

pub fn agent() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .timeout(Duration::from_secs(600))
}

fn download(url: &str, to: &Path) -> io::Result<()> {
    let response = agent()
        .build()
        .get(url)
        .call()
        .map_err(|e| io::Error::other(format!("downloading {url} failed: {e}")))?;
    let mut file = std::fs::File::create(to)?;
    io::copy(&mut response.into_reader(), &mut file)?;
    file.flush()
}

/// Downloads `asterism-server-<platform>.tar.gz` into `tmp` unless its checksum fails; a bad release is `InvalidData`, other errors may pass on retry.
pub fn download_verified(
    base: &str,
    version: &str,
    platform: &str,
    tmp: &Path,
) -> io::Result<PathBuf> {
    std::fs::create_dir_all(tmp)?;
    let release = format!("{base}/download/v{version}");
    let name = format!("asterism-server-{platform}.tar.gz");
    let sums_path = tmp.join("SHA256SUMS");
    download(&format!("{release}/SHA256SUMS"), &sums_path)?;
    let sums = std::fs::read_to_string(&sums_path);
    let _ = std::fs::remove_file(&sums_path);
    let expected = expected_sha256(&sums?, &name)
        .ok_or_else(|| invalid_data(format!("SHA256SUMS has no entry for {name}")))?;
    let tarball = tmp.join(&name);
    let verified = download(&format!("{release}/{name}"), &tarball).and_then(|()| {
        if sha256_file(&tarball)? == expected {
            Ok(())
        } else {
            Err(invalid_data("checksum mismatch".into()))
        }
    });
    if let Err(e) = verified {
        let _ = std::fs::remove_file(&tarball);
        return Err(e);
    }
    Ok(tarball)
}

/// Looks `file` up in `sha256sum` output (`<hex>  <file>`, or `<hex> *<file>` in binary mode).
pub fn expected_sha256(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hex, name) = line.split_once(char::is_whitespace)?;
        (name.trim_start().trim_start_matches('*') == file).then(|| hex.to_ascii_lowercase())
    })
}

pub fn unpack(tarball: &Path, dest: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dest)?;
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(dest)
        .status()?;
    if !status.success() {
        return Err(invalid_data(format!(
            "unpacking the release failed: tar {status}"
        )));
    }
    Ok(())
}

fn invalid_data(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::expected_sha256;

    #[test]
    fn expected_sha256_reads_sha256sum_lines() {
        let sums = "AA  a.tar.gz\nbb *b.tar.gz\n";
        assert_eq!(expected_sha256(sums, "a.tar.gz").as_deref(), Some("aa"));
        assert_eq!(expected_sha256(sums, "b.tar.gz").as_deref(), Some("bb"));
        assert_eq!(expected_sha256(sums, "c.tar.gz"), None);
    }
}
