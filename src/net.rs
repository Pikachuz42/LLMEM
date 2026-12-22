//! HTTP helpers (ureq): JSON requests, streaming downloads with progress, SHA-256.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn user_agent() -> String {
    format!("basalt-manager/{}", crate::VERSION)
}

/// GET a URL and parse the body as JSON. `headers` may include auth tokens.
pub fn get_json(
    url: &str,
    headers: &[(String, String)],
    timeout_secs: u64,
) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(timeout_secs))
        .build();
    let mut req = agent
        .get(url)
        .set("User-Agent", &user_agent())
        .set("Accept", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.call() {
        Ok(resp) => {
            let body = resp
                .into_string()
                .map_err(|e| format!("could not read response from {url}: {e}"))?;
            serde_json::from_str(&body).map_err(|e| format!("invalid JSON from {url}: {e}"))
        }
        Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code} from {}", short_url(url))),
        Err(e) => Err(format!("network error: {e}")),
    }
}

/// Shorten a URL for error messages (drops the query string).
pub fn short_url(url: &str) -> String {
    url.split('?').next().unwrap_or(url).to_string()
}

/// Start a streaming GET; returns (content length if known, reader).
pub fn open_download(
    url: &str,
    headers: &[(String, String)],
) -> Result<(Option<u64>, Box<dyn Read + Send + Sync>), String> {
    download_request(url, headers, false)
}

pub(crate) fn open_desktop_download(
    url: &str,
    headers: &[(String, String)],
) -> Result<(Option<u64>, Box<dyn Read + Send + Sync>), String> {
    download_request(url, headers, true)
}

fn download_request(
    url: &str,
    headers: &[(String, String)],
    desktop: bool,
) -> Result<(Option<u64>, Box<dyn Read + Send + Sync>), String> {
    let mut agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30));
    if desktop {
        agent = agent.timeout_read(Duration::from_secs(30));
    }
    let agent = agent.build();
    let mut req = agent.get(url).set("User-Agent", &user_agent());
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.call() {
        Ok(resp) => {
            let len = resp
                .header("Content-Length")
                .and_then(|s| s.trim().parse::<u64>().ok());
            Ok((len, resp.into_reader()))
        }
        Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code} from {}", short_url(url))),
        Err(e) => Err(format!("network error: {e}")),
    }
}

/// Stream a URL to `dest` (skips when an existing file already has the expected size).
/// `progress(done, total)` is called while bytes arrive (total 0 when unknown).
pub fn download_to<F: FnMut(u64, u64)>(
    url: &str,
    dest: &Path,
    size: Option<u64>,
    headers: &[(String, String)],
    mut progress: F,
) -> Result<PathBuf, String> {
    if let (Some(expected), Ok(meta)) = (size, std::fs::metadata(dest)) {
        if meta.is_file() && meta.len() == expected {
            return Ok(dest.to_path_buf());
        }
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let (total_hdr, mut reader) = open_download(url, headers)?;
    let total = total_hdr.or(size).unwrap_or(0);
    let tmp = with_suffix(dest, ".part");
    let mut file =
        File::create(&tmp).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("download failed: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("write failed: {e}"))?;
        done += n as u64;
        progress(done, total);
    }
    drop(file);
    let got = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if let Some(expected) = size {
        if got != expected {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "download size mismatch for {}: got {got} bytes, expected {expected}",
                file_name(dest)
            ));
        }
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
    Ok(dest.to_path_buf())
}

pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    sha256_reader(f)
}

pub(crate) fn sha256_reader(mut f: impl Read) -> Result<String, String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read error: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_url_drops_query() {
        assert_eq!(short_url("https://x/y?download=true"), "https://x/y");
        assert_eq!(short_url("https://x/y"), "https://x/y");
    }

    #[test]
    fn sha256_known_value() {
        let tmp = std::env::temp_dir().join(format!("basman-sha-{}.bin", std::process::id()));
        std::fs::write(&tmp, b"abc").unwrap();
        assert_eq!(
            sha256_file(&tmp).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn with_suffix_appends() {
        assert_eq!(
            with_suffix(Path::new("a/b.basalt"), ".part"),
            PathBuf::from("a/b.basalt.part")
        );
    }
}
