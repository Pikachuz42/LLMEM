//! Model pack catalog: Hugging Face discovery, verified download, removal.

use crate::config;
use crate::net;
use serde::Serialize;
use serde_json::Value;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

pub const HF_API: &str = "https://huggingface.co";

#[derive(Debug, Clone, Serialize)]
pub struct HfFile {
    pub name: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct RepoEntry {
    pub repo: String,
    pub downloads: i64,
    pub likes: i64,
    pub last_modified: String,
    pub files: Vec<HfFile>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstalledPack {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub active: bool,
}

fn hf_headers(accept: Option<&str>) -> Vec<(String, String)> {
    let mut h: Vec<(String, String)> = Vec::new();
    if let Some(a) = accept {
        h.push(("Accept".to_string(), a.to_string()));
    }
    if let Ok(t) = std::env::var("HF_TOKEN") {
        if !t.is_empty() {
            h.push(("Authorization".to_string(), format!("Bearer {t}")));
        }
    }
    h
}

fn hf_json(url: &str) -> Result<Value, String> {
    net::get_json(url, &hf_headers(Some("application/json")), 20)
}

/// Extract .basalt files (name, size, sha256) from a HF model JSON payload.
pub fn files_from_repo_json(data: &Value) -> Vec<HfFile> {
    let mut out = Vec::new();
    let Some(siblings) = data.get("siblings").and_then(|v| v.as_array()) else {
        return out;
    };
    for s in siblings {
        let name = s
            .get("rfilename")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !name.to_ascii_lowercase().ends_with(".basalt") {
            continue;
        }
        let lfs = s.get("lfs");
        let lfs_size = lfs.and_then(|l| l.get("size")).and_then(|v| v.as_u64());
        let size = s
            .get("size")
            .and_then(|v| v.as_u64())
            .filter(|v| *v > 0)
            .or(lfs_size);
        let sha256 = lfs
            .and_then(|l| l.get("sha256"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        out.push(HfFile { name, size, sha256 });
    }
    out
}

/// Choose a repo file for a fuzzy `--file` spec (exact name, substring, or None for the only file).
pub fn pick_file(files: &[HfFile], spec: Option<&str>) -> Result<HfFile, String> {
    if files.is_empty() {
        return Err("this repository has no .basalt model files".to_string());
    }
    let names = files
        .iter()
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let Some(spec) = spec else {
        if files.len() == 1 {
            return Ok(files[0].clone());
        }
        return Err(format!("several model files - pass --file one of: {names}"));
    };
    let low = spec.trim().to_ascii_lowercase();
    if let Some(f) = files.iter().find(|f| f.name.to_ascii_lowercase() == low) {
        return Ok(f.clone());
    }
    let hits: Vec<&HfFile> = files
        .iter()
        .filter(|f| f.name.to_ascii_lowercase().contains(&low))
        .collect();
    if let [one] = hits.as_slice() {
        return Ok((*one).clone());
    }
    if hits.len() > 1 {
        let list = hits
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("--file {spec:?} is ambiguous: {list}"));
    }
    Err(format!(
        "no model file matches {spec:?} (available: {names})"
    ))
}

/// What an install spec refers to.
#[derive(Debug, Clone, PartialEq)]
pub enum Spec {
    Hf(String),
    Url { url: String, name: String },
    Local(String),
}

/// Classify a model install spec: HF repo, direct URL, or a local pack name.
pub fn parse_spec(spec: &str) -> Result<Spec, String> {
    let s = spec.trim();
    if s.is_empty() {
        return Err(
            "give a model: a Hugging Face repo (owner/name), a URL, or an installed pack name"
                .to_string(),
        );
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        let path_part = s.split(&['?', '#'][..]).next().unwrap_or(s);
        let name = path_part.rsplit('/').next().unwrap_or("").to_string();
        return Ok(Spec::Url {
            url: s.to_string(),
            name: if name.is_empty() {
                "model.basalt".to_string()
            } else {
                name
            },
        });
    }
    let s2 = s.strip_prefix("hf:").unwrap_or(s);
    let parts: Vec<&str> = s2.split('/').collect();
    if parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() && !parts[0].contains('.') {
        return Ok(Spec::Hf(s2.to_string()));
    }
    Ok(Spec::Local(s.to_string()))
}

/// Basalt model repos of a Hugging Face author, most downloaded first.
pub fn hf_list_repos(author: &str, query: Option<&str>) -> Result<Vec<RepoEntry>, String> {
    let url = format!("{HF_API}/api/models?author={author}&limit=100");
    let data = hf_json(&url)?;
    let arr = data.as_array().cloned().unwrap_or_default();
    let mut out: Vec<RepoEntry> = Vec::new();
    for m in arr {
        let rid = m
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tags: Vec<String> = m
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.as_str())
                    .map(|t| t.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let is_basalt =
            tags.iter().any(|t| t == "basalt") || rid.to_ascii_lowercase().contains("basalt");
        if !is_basalt {
            continue;
        }
        if let Some(q) = query {
            if !rid.to_ascii_lowercase().contains(&q.to_ascii_lowercase()) {
                continue;
            }
        }
        let lm = m
            .get("lastModified")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(10)
            .collect();
        out.push(RepoEntry {
            repo: rid,
            downloads: m.get("downloads").and_then(|v| v.as_i64()).unwrap_or(0),
            likes: m.get("likes").and_then(|v| v.as_i64()).unwrap_or(0),
            last_modified: lm,
            files: Vec::new(),
        });
    }
    out.sort_by(|a, b| {
        b.downloads.cmp(&a.downloads).then(
            a.repo
                .to_ascii_lowercase()
                .cmp(&b.repo.to_ascii_lowercase()),
        )
    });
    Ok(out)
}

pub fn hf_repo_files(repo: &str) -> Result<Vec<HfFile>, String> {
    let data = hf_json(&format!("{HF_API}/api/models/{repo}?blobs=true"))?;
    Ok(files_from_repo_json(&data))
}

fn encode_segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn resolve_url(repo: &str, filename: &str) -> String {
    format!(
        "{HF_API}/{repo}/resolve/main/{}?download=true",
        encode_segment(filename)
    )
}

fn norm(path: &Path) -> String {
    let s = std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// Model pack files present in models_dir, with size and active flag.
pub fn installed_packs(cfg: &Value) -> Vec<InstalledPack> {
    let root = PathBuf::from(config::s(cfg, "models_dir"));
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return out;
    };
    let active = config::model_path(cfg)
        .map(|p| norm(&p))
        .unwrap_or_default();
    let mut entries: Vec<(String, PathBuf)> = rd
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .filter(|(n, p)| n.to_ascii_lowercase().ends_with(".basalt") && p.is_file())
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in entries {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        out.push(InstalledPack {
            active: !active.is_empty() && norm(&path) == active,
            name,
            path: path.to_string_lossy().to_string(),
            size_bytes: size,
        });
    }
    out
}

pub fn human_gib(n: u64) -> String {
    format!("{:.2} GiB", n as f64 / (1024f64 * 1024.0 * 1024.0))
}

fn check_space(dest_dir: &Path, need: u64) -> Result<(), String> {
    if need == 0 {
        return Ok(());
    }
    let mut probe = dest_dir.to_path_buf();
    while !probe.exists() {
        match probe.parent() {
            Some(p) if !p.as_os_str().is_empty() => probe = p.to_path_buf(),
            _ => return Ok(()),
        }
    }
    match fs2::available_space(&probe) {
        Ok(free) if free < need => Err(format!(
            "not enough disk space in {}: need {} free, have {}",
            dest_dir.display(),
            human_gib(need),
            human_gib(free)
        )),
        _ => Ok(()),
    }
}

/// Download a model pack into models_dir (or accept one already there); returns its path.
pub fn install_pack<L: FnMut(&str), P: FnMut(u64, u64)>(
    cfg: &Value,
    spec: &str,
    file: Option<&str>,
    verify: bool,
    mut log: L,
    mut progress: P,
) -> Result<PathBuf, String> {
    let parsed = parse_spec(spec)?;
    let models_dir = PathBuf::from(config::s(cfg, "models_dir"));
    std::fs::create_dir_all(&models_dir)
        .map_err(|e| format!("cannot create {}: {e}", models_dir.display()))?;

    let (url, name, size, sha) = match &parsed {
        Spec::Local(local) => {
            let path = if Path::new(local).is_absolute() {
                PathBuf::from(local)
            } else {
                models_dir.join(local)
            };
            if path.exists() {
                log(&format!("model pack already present: {}", path.display()));
                return Ok(path);
            }
            return Err(format!(
                "'{local}' is not in {} - pass a Hugging Face repo (owner/name), a URL, or a path",
                models_dir.display()
            ));
        }
        Spec::Hf(repo) => {
            let files = hf_repo_files(repo)?;
            let chosen = pick_file(&files, file)?;
            (
                resolve_url(repo, &chosen.name),
                chosen.name.clone(),
                chosen.size,
                chosen.sha256.clone(),
            )
        }
        Spec::Url { url, name } => {
            let n = if name.to_ascii_lowercase().ends_with(".basalt") {
                name.clone()
            } else {
                format!("{name}.basalt")
            };
            (url.clone(), n, None, None)
        }
    };

    let dest = models_dir.join(&name);
    let already = size
        .map(|s| {
            std::fs::metadata(&dest)
                .map(|m| m.len() == s)
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !already {
        check_space(&models_dir, size.unwrap_or(0))?;
    }
    let headers = hf_headers(None);
    net::download_to(&url, &dest, size, &headers, &mut progress)?;
    log(&format!(
        "saved {} ({})",
        dest.display(),
        human_gib(std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0))
    ));
    if verify {
        let digest = net::sha256_file(&dest)?;
        if let Some(expected) = sha {
            if !digest.eq_ignore_ascii_case(&expected) {
                return Err(format!(
                    "sha256 mismatch for {name}: got {digest}, expected {expected}"
                ));
            }
            log(&format!("sha256 verified: {digest}"));
        } else {
            log(&format!(
                "sha256 {digest}  (source published no checksum to compare against)"
            ));
        }
    }
    Ok(dest)
}

fn shown(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

/// Delete a pack from models_dir. Refuses the active pack unless `force` is set.
pub fn remove_pack<L: FnMut(&str)>(
    cfg: &Value,
    name: &str,
    assume_yes: bool,
    force: bool,
    mut log: L,
) -> Result<i32, String> {
    let root = std::fs::canonicalize(config::s(cfg, "models_dir")).map_err(|_| {
        format!(
            "models_dir does not exist: {:?}",
            config::s(cfg, "models_dir")
        )
    })?;
    let as_path = PathBuf::from(name);
    let candidate = if as_path.is_absolute() {
        as_path
    } else {
        root.join(name)
    };
    let target = std::fs::canonicalize(&candidate)
        .map_err(|_| format!("no such model pack: {}", candidate.display()))?;
    let target_str = target.to_string_lossy().to_string();
    let root_str = root.to_string_lossy().to_string();
    let inside = if cfg!(windows) {
        target_str
            .to_ascii_lowercase()
            .starts_with(&format!("{}\\", root_str.to_ascii_lowercase()))
    } else {
        target_str.starts_with(&format!("{root_str}/"))
    };
    if !inside || !target_str.to_ascii_lowercase().ends_with(".basalt") {
        return Err(format!(
            "refusing to remove {name:?}: not a .basalt pack inside {}",
            root.display()
        ));
    }
    if !target.is_file() {
        return Err(format!("no such model pack: {}", shown(&target)));
    }
    if let Ok(active) = config::model_path(cfg) {
        if norm(&target) == norm(&active) && !force {
            return Err(format!(
                "{} is the active model - switch first (bman model use ...) or pass --force",
                net::file_name(&target)
            ));
        }
    }
    let size = human_gib(std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0));
    if !assume_yes {
        if !std::io::stdin().is_terminal() {
            return Err(format!(
                "remove {} ({size})? pass --yes to confirm",
                shown(&target)
            ));
        }
        eprint!("remove {} ({size})? [y/N] ", shown(&target));
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        let answer = line.trim().to_ascii_lowercase();
        if answer != "y" && answer != "yes" {
            log("cancelled");
            return Ok(1);
        }
    }
    std::fs::remove_file(&target)
        .map_err(|e| format!("could not remove {}: {e}", shown(&target)))?;
    log(&format!("removed {} (freed {size})", shown(&target)));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write as _;

    fn repo_json() -> Value {
        json!({
            "id": "jesdga/Qwen4-35B-A3B-Basalt",
            "siblings": [
                {"rfilename": "README.md", "size": 100},
                {"rfilename": "Qwen4-35B-A3B-NVFP4.basalt", "size": 34384266513u64, "lfs": {"size": 34384266513u64, "sha256": "09bc931b"}},
                {"rfilename": "Qwen4-35B-A3B-MXFP8.basalt", "size": 61871688510u64, "lfs": {"size": 61871688510u64, "sha256": "70435cde"}}
            ]
        })
    }

    #[test]
    fn files_from_json() {
        let files = files_from_repo_json(&repo_json());
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "Qwen4-35B-A3B-NVFP4.basalt");
        assert_eq!(files[0].sha256.as_deref(), Some("09bc931b"));
        assert_eq!(files[0].size, Some(34384266513));
    }

    #[test]
    fn pick_file_rules() {
        let files = files_from_repo_json(&repo_json());
        assert_eq!(
            pick_file(&files, Some("nvfp4")).unwrap().name,
            "Qwen4-35B-A3B-NVFP4.basalt"
        );
        assert_eq!(
            pick_file(&files, Some("Qwen4-35B-A3B-MXFP8.basalt"))
                .unwrap()
                .name,
            "Qwen4-35B-A3B-MXFP8.basalt"
        );
        assert!(pick_file(&files, None).is_err());
        assert!(pick_file(&files, Some("basalt")).is_err()); // ambiguous
        assert!(pick_file(&files, Some("int4")).is_err());
        assert_eq!(
            pick_file(&files[..1], None).unwrap().name,
            "Qwen4-35B-A3B-NVFP4.basalt"
        );
        assert!(pick_file(&[], None).is_err());
    }

    #[test]
    fn parse_specs() {
        assert_eq!(
            parse_spec("jesdga/Qwen4-35B-A3B-Basalt").unwrap(),
            Spec::Hf("jesdga/Qwen4-35B-A3B-Basalt".into())
        );
        assert_eq!(
            parse_spec("hf:jesdga/X").unwrap(),
            Spec::Hf("jesdga/X".into())
        );
        match parse_spec("https://huggingface.co/jesdga/R/resolve/main/x.basalt?download=true")
            .unwrap()
        {
            Spec::Url { name, .. } => assert_eq!(name, "x.basalt"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            parse_spec("pack.basalt").unwrap(),
            Spec::Local("pack.basalt".into())
        );
        assert!(parse_spec("  ").is_err());
    }

    #[test]
    fn resolve_url_encodes() {
        assert_eq!(
            resolve_url("jesdga/R", "a b.basalt"),
            "https://huggingface.co/jesdga/R/resolve/main/a%20b.basalt?download=true"
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "basman-m-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn installed_and_remove_rules() {
        let tmp = temp_dir("packs");
        let models_dir = tmp.join("models");
        std::fs::create_dir_all(&models_dir).unwrap();
        let active = models_dir.join("active.basalt");
        let other = models_dir.join("other.basalt");
        std::fs::write(&active, b"a").unwrap();
        std::fs::write(&other, b"b").unwrap();
        std::fs::write(models_dir.join("notes.txt"), b"n").unwrap();
        let cfg = json!({"models_dir": models_dir, "model_pack": "active.basalt"});
        let packs = installed_packs(&cfg);
        assert_eq!(packs.len(), 2);
        assert_eq!(packs.iter().filter(|p| p.active).count(), 1);
        assert_eq!(
            packs.iter().find(|p| p.active).unwrap().name,
            "active.basalt"
        );
        // active needs --force
        assert!(remove_pack(&cfg, &active.to_string_lossy(), true, false, |_| {}).is_err());
        assert!(active.exists());
        // traversal refused
        let outside = tmp.join("x.basalt");
        std::fs::write(&outside, b"x").unwrap();
        assert!(remove_pack(&cfg, &outside.to_string_lossy(), true, false, |_| {}).is_err());
        // non-active removed
        assert_eq!(
            remove_pack(&cfg, &other.to_string_lossy(), true, false, |_| {}).unwrap(),
            0
        );
        assert!(!other.exists());
        // active with force removed
        assert_eq!(
            remove_pack(&cfg, &active.to_string_lossy(), true, true, |_| {}).unwrap(),
            0
        );
        assert!(!active.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn install_local_present_and_missing() {
        let tmp = temp_dir("local");
        let models_dir = tmp.join("models");
        std::fs::create_dir_all(&models_dir).unwrap();
        let pack = models_dir.join("demo.basalt");
        std::fs::write(&pack, b"abc").unwrap();
        let cfg = json!({"models_dir": models_dir});
        // already present local name accepted
        assert_eq!(
            install_pack(&cfg, "demo.basalt", None, false, |_| {}, |_, _| {}).unwrap(),
            pack
        );
        // missing local name rejected
        assert!(install_pack(&cfg, "nope.basalt", None, false, |_| {}, |_, _| {}).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn download_from_local_http_and_install() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload: Vec<u8> = b"BASALT".repeat(2048);
        let body = payload.clone();
        let server = std::thread::spawn(move || {
            // serve three requests (good download, wrong-size download, install)
            for _ in 0..3 {
                let (mut stream, _) = match listener.accept() {
                    Ok(x) => x,
                    Err(_) => return,
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let _ = n;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        let tmp = temp_dir("dl");
        let mut seen = Vec::new();
        let got = net::download_to(
            &format!("http://127.0.0.1:{port}/file"),
            &tmp.join("m.basalt"),
            Some(payload.len() as u64),
            &[],
            |d, t| seen.push((d, t)),
        )
        .unwrap();
        assert_eq!(std::fs::read(&got).unwrap(), payload);
        assert_eq!(seen.last().unwrap().0, payload.len() as u64);
        // wrong expected size fails and leaves no dest
        let bad = tmp.join("bad.basalt");
        let r = net::download_to(
            &format!("http://127.0.0.1:{port}/file"),
            &bad,
            Some(5),
            &[],
            |_, _| {},
        );
        assert!(r.is_err());
        assert!(!bad.exists());

        let cfg = json!({"models_dir": tmp.join("models")});
        let path = install_pack(
            &cfg,
            &format!("http://127.0.0.1:{port}/tiny-model.basalt"),
            None,
            true,
            |_| {},
            |_, _| {},
        )
        .unwrap();
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "tiny-model.basalt"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().len() as usize,
            payload.len()
        );
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
