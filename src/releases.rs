//! GitHub release lookup, asset selection and version helpers for the Basalt engine.

use serde::Serialize;
use serde_json::Value;

pub const API: &str = "https://api.github.com";

pub type Version = (u64, u64, u64);

#[derive(Debug, Clone, Serialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: Option<Version>,
    pub name: String,
    pub published_at: String,
    pub html_url: String,
    pub notes: String,
    pub assets: Vec<Asset>,
}

/// Parse the first version-looking number in `text`: "v0.8.0" -> (0, 8, 0).
pub fn parse_version(text: &str) -> Option<Version> {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                let major_end = i;
                let minor_start = i + 1;
                let mut j = minor_start;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j > minor_start {
                    let mut patch: u64 = 0;
                    if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
                        let ps = j + 1;
                        let mut k = ps;
                        while k < b.len() && b[k].is_ascii_digit() {
                            k += 1;
                        }
                        patch = text[ps..k].parse().unwrap_or(0);
                    }
                    let major: u64 = text[start..major_end].parse().unwrap_or(0);
                    let minor: u64 = text[minor_start..j].parse().unwrap_or(0);
                    return Some((major, minor, patch));
                }
            }
            continue;
        }
        i += 1;
    }
    None
}

pub fn version_str(v: Version) -> String {
    format!("v{}.{}.{}", v.0, v.1, v.2)
}

fn headers(token: bool) -> Vec<(String, String)> {
    let mut h = vec![
        (
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        ),
        ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
    ];
    if token {
        if let Ok(t) = std::env::var("GITHUB_TOKEN") {
            if !t.is_empty() {
                h.push(("Authorization".to_string(), format!("Bearer {t}")));
            }
        }
    }
    h
}

pub fn latest_release(repo: &str) -> Result<ReleaseInfo, String> {
    let v = crate::net::get_json(
        &format!("{API}/repos/{repo}/releases/latest"),
        &headers(true),
        20,
    )?;
    Ok(release_info(&v))
}

pub fn release_by_tag(repo: &str, tag: &str) -> Result<ReleaseInfo, String> {
    let t = if tag.starts_with('v') {
        tag.to_string()
    } else {
        format!("v{tag}")
    };
    let v = crate::net::get_json(
        &format!("{API}/repos/{repo}/releases/tags/{t}"),
        &headers(true),
        20,
    )?;
    Ok(release_info(&v))
}

/// Normalise a GitHub release payload.
pub fn release_info(rel: &Value) -> ReleaseInfo {
    let tag = rel
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let ver = parse_version(&tag);
    let assets = rel
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .map(|a| Asset {
                    name: a
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    size: a.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
                    url: a
                        .get("browser_download_url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    ReleaseInfo {
        tag: if tag.is_empty() {
            ver.map(version_str).unwrap_or_default()
        } else {
            tag
        },
        version: ver,
        name: rel
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        published_at: rel
            .get("published_at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        html_url: rel
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        notes: rel
            .get("body")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        assets,
    }
}

/// Pick this platform's engine archive for `version` from a release's assets.
pub fn select_asset(assets: &[Asset], version: Version, platform_tag_param: &str) -> Option<Asset> {
    let ext = if platform_tag_param.starts_with("windows") {
        ".zip"
    } else {
        ".tar.gz"
    };
    let v = version_str(version);
    let want = format!("basalt-{v}-{platform_tag_param}{ext}");
    if let Some(a) = assets.iter().find(|a| a.name == want) {
        return Some(a.clone());
    }
    assets
        .iter()
        .find(|a| {
            a.name.contains(&v) && a.name.contains(platform_tag_param) && a.name.ends_with(ext)
        })
        .cloned()
}

/// Optional published checksum asset (`<name>.sha256`).
pub fn sum_asset<'a>(assets: &'a [Asset], asset_name: &str) -> Option<&'a Asset> {
    let want = format!("{asset_name}.sha256");
    assets.iter().find(|a| a.name == want)
}

pub fn download_headers() -> Vec<(String, String)> {
    let mut h = Vec::new();
    if let Ok(t) = std::env::var("GITHUB_TOKEN") {
        if !t.is_empty() {
            h.push(("Authorization".to_string(), format!("Bearer {t}")));
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_versions() {
        assert_eq!(parse_version("v0.8.0"), Some((0, 8, 0)));
        assert_eq!(parse_version("0.8"), Some((0, 8, 0)));
        assert_eq!(parse_version("basalt v1.2.3 built today"), Some((1, 2, 3)));
        assert_eq!(parse_version("no digits"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn version_strings() {
        assert_eq!(version_str((0, 8, 0)), "v0.8.0");
        assert_eq!(version_str((1, 10, 2)), "v1.10.2");
    }

    fn sample() -> Value {
        json!({
            "tag_name": "v0.8.0",
            "name": "Basalt 0.8.0",
            "published_at": "2026-12-15T17:17:53Z",
            "html_url": "https://github.com/jesdga95/basalt/releases/tag/v0.8.0",
            "body": "notes",
            "assets": [
                {"name": "basalt-v0.8.0-linux-arm64.tar.gz", "size": 93423347, "browser_download_url": "https://x/1"},
                {"name": "basalt-v0.8.0-linux-x64.tar.gz", "size": 95759592, "browser_download_url": "https://x/2"},
                {"name": "basalt-v0.8.0-windows-arm64.zip", "size": 90896089, "browser_download_url": "https://x/3"},
                {"name": "basalt-v0.8.0-windows-x64.zip", "size": 91517185, "browser_download_url": "https://x/4"},
                {"name": "release.json", "size": 1088, "browser_download_url": "https://x/5"}
            ]
        })
    }

    #[test]
    fn release_info_parses() {
        let info = release_info(&sample());
        assert_eq!(info.tag, "v0.8.0");
        assert_eq!(info.version, Some((0, 8, 0)));
        assert_eq!(info.assets.len(), 5);
        assert_eq!(info.assets[0].url, "https://x/1");
    }

    #[test]
    fn asset_selection() {
        let info = release_info(&sample());
        let a = info.assets.clone();
        assert_eq!(
            select_asset(&a, (0, 8, 0), "windows-x64").unwrap().name,
            "basalt-v0.8.0-windows-x64.zip"
        );
        assert_eq!(
            select_asset(&a, (0, 8, 0), "linux-x64").unwrap().name,
            "basalt-v0.8.0-linux-x64.tar.gz"
        );
        assert_eq!(
            select_asset(&a, (0, 8, 0), "linux-arm64").unwrap().name,
            "basalt-v0.8.0-linux-arm64.tar.gz"
        );
        assert!(select_asset(&a, (0, 9, 0), "windows-x64").is_none());
        assert!(sum_asset(&a, "basalt-v0.8.0-windows-x64.zip").is_none());
        let with_sum = vec![
            Asset {
                name: "a.zip".into(),
                size: 1,
                url: "u".into(),
            },
            Asset {
                name: "a.zip.sha256".into(),
                size: 64,
                url: "s".into(),
            },
        ];
        assert_eq!(sum_asset(&with_sum, "a.zip").unwrap().url, "s");
    }
}
