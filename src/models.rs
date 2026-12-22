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

/// The desktop reviews the exact destination and refuses to replace any file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DownloadMode {
    VerifyExisting,
    Download,
    Blocked(String),
}

pub(crate) struct PackDestination {
    pub path: PathBuf,
    pub free: Option<u64>,
    pub mode: DownloadMode,
    existing: Option<FileStamp>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PackInstall {
    Verified { bytes: u64, existing: bool },
    NoChecksum { bytes: u64, existing: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PackInstallError {
    Blocked(String),
    ChecksumMismatch,
    Failed(String),
}

pub(crate) enum PackProgress {
    Bytes(u64, u64),
    Verifying(u64),
}

fn pack_filename(name: &str) -> bool {
    !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && name.to_ascii_lowercase().ends_with(".basalt")
        && Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
}

fn plain_file(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false; // FILE_ATTRIBUTE_REPARSE_POINT
        }
    }
    meta.is_file()
}

pub(crate) fn available_space(path: &Path) -> Option<u64> {
    fs2::available_space(path).ok()
}

pub(crate) fn pack_destination(
    dir: &Path,
    file: &HfFile,
    space: impl FnOnce(&Path) -> Option<u64>,
) -> Result<PackDestination, String> {
    use std::io::ErrorKind;
    if !pack_filename(&file.name) || dir.as_os_str().is_empty() {
        return Err("A valid pack filename and models directory are required.".into());
    }
    // Resolve the nearest existing filesystem, including when the directory has not
    // been created yet. Do not fall back from a permission or symlink error.
    let absolute = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let (base, root) = absolute
        .ancestors()
        .find_map(|ancestor| match std::fs::canonicalize(ancestor) {
            Ok(real) if real.is_dir() => Some(Ok((
                real.clone(),
                real.join(absolute.strip_prefix(ancestor).unwrap()),
            ))),
            Ok(_) => Some(Err("The destination is not a directory.".to_owned())),
            Err(e)
                if e.kind() == ErrorKind::NotFound
                    && std::fs::symlink_metadata(ancestor)
                        .is_err_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                None
            }
            Err(e) => Some(Err(format!("Cannot locate the destination: {e}"))),
        })
        .ok_or("Cannot locate the destination filesystem.")??;
    let free = space(&base);
    let path = root.join(&file.name);
    let mut existing = None;
    let mode = match std::fs::symlink_metadata(&path) {
        Ok(meta) if plain_file(&meta) && file.size == Some(meta.len()) => match open_pack(&path) {
            Ok((_, stamp)) if file.size == Some(stamp.bytes) => {
                existing = Some(stamp);
                DownloadMode::VerifyExisting
            }
            _ => DownloadMode::Blocked("Cannot identify the existing file safely.".into()),
        },
        Ok(_) => DownloadMode::Blocked(
            "A different or unsafe file already exists here. It will not be replaced.".into(),
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => match (file.size, free) {
            (Some(needed), Some(free)) if needed > free => {
                DownloadMode::Blocked("Not enough free space for this file.".into())
            }
            (Some(_), Some(_)) => DownloadMode::Download,
            (None, _) => DownloadMode::Blocked("The catalog did not report the file size.".into()),
            (_, None) => DownloadMode::Blocked("Free space could not be measured.".into()),
        },
        Err(e) => DownloadMode::Blocked(format!("Cannot check the destination file: {e}")),
    };
    Ok(PackDestination {
        path,
        free,
        mode,
        existing,
    })
}

pub(crate) fn desktop_install_pack(
    dir: &Path,
    file: &HfFile,
    review: &PackDestination,
    source: (&str, &[(String, String)]),
    space: impl Fn(&Path) -> Option<u64>,
    mut progress: impl FnMut(PackProgress),
) -> Result<PackInstall, PackInstallError> {
    use std::io::{ErrorKind, Write};
    use PackInstallError::{Blocked, ChecksumMismatch, Failed};

    let check = || {
        let now = pack_destination(dir, file, &space).map_err(Blocked)?;
        if let DownloadMode::Blocked(reason) = now.mode {
            return Err(Blocked(reason));
        }
        if now.path != review.path || now.mode != review.mode || now.existing != review.existing {
            return Err(Blocked("The destination changed. Review it again.".into()));
        }
        Ok(now.path)
    };
    let dest = check()?;
    let bytes = file
        .size
        .ok_or_else(|| Blocked("The file size is unknown.".into()))?;
    let existing = review.mode == DownloadMode::VerifyExisting;
    let verify = |input: &mut std::fs::File| -> Result<PackInstall, PackInstallError> {
        if let Some(expected) = &file.sha256 {
            let digest = net::sha256_reader(input).map_err(Failed)?;
            if !digest.eq_ignore_ascii_case(expected) {
                return Err(ChecksumMismatch);
            }
            Ok(PackInstall::Verified { bytes, existing })
        } else {
            Ok(PackInstall::NoChecksum { bytes, existing })
        }
    };
    if existing {
        let (mut input, stamp) = open_pack(&dest).map_err(Blocked)?;
        if Some(&stamp) != review.existing.as_ref() {
            return Err(Blocked(
                "The existing file changed. Review it again.".into(),
            ));
        }
        progress(PackProgress::Verifying(bytes));
        let result = verify(&mut input)?;
        check()?;
        return Ok(result);
    }
    let root = dest
        .parent()
        .ok_or_else(|| Blocked("Missing destination directory.".into()))?;
    std::fs::create_dir_all(dir).map_err(|e| Failed(e.to_string()))?;
    check()?; // Measure again on the actual filesystem before making the request.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage = root.join(format!(".llmem-{}-{nanos}.part", std::process::id()));
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create_new(true)
        .open(&stage)
        .map_err(|e| Failed(format!("Cannot stage the download: {e}")))?;
    let result = (|| {
        use std::io::{Seek, SeekFrom};
        let (reported, mut reader) =
            net::open_desktop_download(source.0, source.1).map_err(Failed)?;
        let bad_size = || {
            Failed(format!(
                "The download did not match the catalog size ({bytes} bytes)."
            ))
        };
        if reported.is_some_and(|n| n != bytes) {
            return Err(bad_size());
        }
        let mut buffer = vec![0; 256 * 1024];
        let mut received = 0;
        loop {
            let n = reader
                .read(&mut buffer)
                .map_err(|e| Failed(e.to_string()))?;
            if n == 0 {
                break;
            }
            received += n as u64;
            if received > bytes {
                return Err(bad_size());
            }
            out.write_all(&buffer[..n])
                .map_err(|e| Failed(e.to_string()))?;
            progress(PackProgress::Bytes(received, bytes));
        }
        if received != bytes {
            return Err(bad_size());
        }
        progress(PackProgress::Verifying(bytes));
        out.seek(SeekFrom::Start(0))
            .map_err(|e| Failed(e.to_string()))?;
        let outcome = verify(&mut out)?;
        if std::fs::canonicalize(dir).ok().as_deref() != Some(root) {
            return Err(Blocked(
                "The models directory changed during the download.".into(),
            ));
        }
        // Publish atomically without clobbering an existing name. Filesystems that
        // cannot link within the destination fail closed rather than using rename-over.
        std::fs::hard_link(&stage, &dest).map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                Blocked("A file appeared at the destination; it was not changed.".into())
            } else {
                Failed(format!("Could not publish the downloaded file: {e}"))
            }
        })?;
        Ok(outcome)
    })();
    drop(out);
    let _ = std::fs::remove_file(stage);
    result
}

pub(crate) fn desktop_pack_headers() -> Vec<(String, String)> {
    hf_headers(None)
}

fn shown(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

#[derive(PartialEq, Eq)]
pub(crate) struct Removal {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    source: PathBuf,
    stamp: FileStamp,
}

const REMOVAL_CHANGED: &str = "The pack or models directory changed. Review the removal again.";

pub(crate) fn review_removal(
    cfg: &Value,
    path: &Path,
    live: Option<&Path>,
) -> Result<Removal, String> {
    let models_dir = PathBuf::from(config::s(cfg, "models_dir"));
    let bad_path =
        || "Refusing a link, unsafe path or file outside the models directory.".to_owned();
    let source = std::path::absolute(path).map_err(|_| bad_path())?;
    if !source
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(pack_filename)
    {
        return Err(bad_path());
    }
    let path = source
        .canonicalize()
        .map_err(|e| format!("Cannot locate the pack: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| pack_filename(n))
        .ok_or_else(bad_path)?;
    let root = models_dir.canonicalize().map_err(|_| bad_path())?;
    if path.parent() != Some(root.as_path()) {
        return Err(bad_path());
    }
    let is_target = |resolved: &Path| {
        resolved == path
            || (cfg!(windows)
                && resolved
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&path.to_string_lossy()))
    };
    // Resolve a relative selection under the same root, never through the
    // configured spelling again. Compare against the pinned deletion path.
    let queued = config::s(cfg, "model_pack");
    if !queued.is_empty() {
        match root.join(queued).canonicalize() {
            Ok(queued) if is_target(&queued) => {
                return Err("This pack is selected for next start.".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err("The selected pack could not be resolved. No file was removed.".into());
            }
        }
    }
    if let Some(live) = live {
        let resolved = live
            .canonicalize()
            .map_err(|_| "The live pack could not be resolved. No file was removed.")?;
        if !std::fs::symlink_metadata(live).is_ok_and(|m| plain_file(&m)) {
            return Err("The live pack could not be resolved safely. No file was removed.".into());
        }
        if is_target(&resolved) {
            return Err("This pack is in use by Basalt.".into());
        }
    }
    // Check the supplied leaf without following links, and stamp the resolved
    // entry itself. An alias may not contribute a stamp for a different file.
    let (_, source_stamp) = open_pack(&source)?;
    if models_dir.canonicalize().ok().as_deref() != Some(root.as_path())
        || source.canonicalize().ok().as_deref() != Some(path.as_path())
    {
        return Err(REMOVAL_CHANGED.into());
    }
    let (_, stamp) = open_pack(&path)?;
    if source_stamp != stamp {
        return Err(REMOVAL_CHANGED.into());
    }
    Ok(Removal {
        name: name.to_owned(),
        bytes: stamp.bytes,
        path,
        source,
        stamp,
    })
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    bytes: u64,
    identity: [u64; 4],
    modified: std::time::SystemTime,
}

fn open_pack(path: &Path) -> Result<(std::fs::File, FileStamp), String> {
    let error = |e: std::io::Error| format!("Cannot identify the pack: {e}");
    if !plain_file(&std::fs::symlink_metadata(path).map_err(error)?) {
        return Err("Refusing a link or non-regular pack.".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0o400000 | 0o4000); // O_NOFOLLOW | O_NONBLOCK
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).map_err(error)?;
    let meta = file.metadata().map_err(error)?;
    if !plain_file(&meta) {
        return Err("Refusing a link or non-regular pack.".into());
    }
    let stamp = FileStamp {
        bytes: meta.len(),
        identity: file_identity(&file, &meta)?,
        modified: meta.modified().map_err(error)?,
    };
    Ok((file, stamp))
}

#[cfg(unix)]
fn file_identity(_: &std::fs::File, meta: &std::fs::Metadata) -> Result<[u64; 4], String> {
    use std::os::unix::fs::MetadataExt;
    if meta.nlink() != 1 {
        return Err("Refusing a hard-linked pack.".into());
    }
    Ok([
        meta.dev(),
        meta.ino(),
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ])
}

#[cfg(windows)]
fn file_identity(file: &std::fs::File, _: &std::fs::Metadata) -> Result<[u64; 4], String> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut u32) -> i32;
    }
    // BY_HANDLE_FILE_INFORMATION consists of 13 DWORDs, including three FILETIMEs.
    let mut info = [0u32; 13];
    // SAFETY: `file` owns a valid handle, and `info` is writable storage for the ABI structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(format!(
            "Cannot identify the pack: {}",
            std::io::Error::last_os_error()
        ));
    }
    if info[0] & 0x410 != 0 || info[10] != 1 {
        return Err("Refusing a linked or non-regular pack.".into());
    }
    let pair = |hi: usize, lo: usize| (u64::from(info[hi]) << 32) | u64::from(info[lo]);
    Ok([u64::from(info[7]), pair(11, 12), pair(2, 1), pair(6, 5)])
}

pub(crate) fn remove_reviewed(
    cfg: &Value,
    review: &Removal,
    live: Option<&Path>,
) -> Result<(), String> {
    if review_removal(cfg, &review.source, live)? != *review {
        return Err(REMOVAL_CHANGED.into());
    }
    std::fs::remove_file(&review.path)
        .map_err(|e| format!("could not remove {}: {e}", shown(&review.path)))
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
    fn desktop_space_unknown_is_not_a_pass() {
        let root = temp_dir("desktop-space");
        let mut file = HfFile {
            name: "test.basalt".into(),
            size: Some(3),
            sha256: None,
        };
        let review = pack_destination(&root, &file, |_| Some(8)).unwrap();
        assert!(
            matches!(
                pack_destination(&root, &file, |_| None).unwrap().mode,
                DownloadMode::Blocked(_)
            ),
            "unknown space must not pass preflight"
        );
        let not_a_url = ("must not make a request", &[][..]);
        assert!(
            matches!(desktop_install_pack(&root, &file, &review, not_a_url, |_| Some(2), |_| panic!("no transfer")), Err(PackInstallError::Blocked(e)) if e.contains("Not enough"))
        );
        assert!(!review.path.exists());
        std::fs::write(&review.path, b"abc").unwrap();
        file.sha256 = Some(net::sha256_file(&review.path).unwrap());
        let existing = pack_destination(&root, &file, |_| Some(0)).unwrap();
        assert_eq!(existing.mode, DownloadMode::VerifyExisting);
        assert_eq!(
            desktop_install_pack(&root, &file, &existing, not_a_url, |_| Some(0), |_| {}),
            Ok(PackInstall::Verified {
                bytes: 3,
                existing: true
            })
        );
        file.sha256 = Some("0".repeat(64));
        assert_eq!(
            desktop_install_pack(&root, &file, &existing, not_a_url, |_| Some(0), |_| {}),
            Err(PackInstallError::ChecksumMismatch)
        );
        assert_eq!(std::fs::read(&review.path).unwrap(), b"abc");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn desktop_mismatched_transfer_is_not_published() {
        use std::io::Read;
        let root = temp_dir("desktop-mismatch");
        let dest = root.join("test.basalt");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad")
                .unwrap();
        });
        let mut file = HfFile {
            name: "test.basalt".into(),
            size: Some(3),
            sha256: Some("0".repeat(64)),
        };
        let review = pack_destination(&root, &file, |_| Some(8)).unwrap();
        let outcome = desktop_install_pack(&root, &file, &review, (&url, &[]), |_| Some(8), |_| {});
        fixture.join().unwrap();
        assert!(
            outcome == Err(PackInstallError::ChecksumMismatch) && !dest.exists(),
            "mismatch must not leave an installed pack"
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::write(&dest, b"abc").unwrap();
        file.sha256 = None;
        let review = pack_destination(&root, &file, |_| Some(0)).unwrap();
        assert_eq!(
            desktop_install_pack(
                &root,
                &file,
                &review,
                ("not a URL", &[]),
                |_| Some(0),
                |_| {}
            ),
            Ok(PackInstall::NoChecksum {
                bytes: 3,
                existing: true
            })
        );
        std::fs::remove_dir_all(root).unwrap();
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
    fn desktop_verification_refuses_an_existing_pack_replaced_since_review() {
        let root = temp_dir("desktop-verify-replaced");
        let name = "existing.basalt";
        let dest = root.join(name);
        std::fs::write(&dest, b"same").unwrap();
        let file = HfFile {
            name: name.into(),
            size: Some(4),
            sha256: Some(net::sha256_file(&dest).unwrap()),
        };
        let review = pack_destination(&root, &file, |_| Some(0)).unwrap();
        std::fs::rename(&dest, root.join("original")).unwrap();
        std::fs::write(&dest, b"same").unwrap();
        assert!(
            matches!(
                desktop_install_pack(&root, &file, &review, ("", &[]), |_| Some(0), |_| {}),
                Err(PackInstallError::Blocked(_))
            ),
            "an equal-size replacement is not the reviewed candidate"
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"same");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn desktop_remove_does_not_delete_a_replacement_of_equal_size() {
        let root = temp_dir("desktop-remove-changed");
        let path = root.join("candidate.basalt");
        let cfg = json!({"models_dir":root});
        std::fs::write(&path, b"a").unwrap();
        let review = review_removal(&cfg, &path, None).unwrap();
        let unchanged_size = std::fs::metadata(&path).unwrap().len();
        std::fs::rename(&path, root.join("original")).unwrap();
        std::fs::write(&path, b"b").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), unchanged_size);
        assert!(
            remove_reviewed(&cfg, &review, None).is_err(),
            "a replaced file must not be removed"
        );
        assert_eq!(std::fs::read(path).unwrap(), b"b");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn desktop_remove_review_binds_the_resolved_entry_if_the_alias_moves() {
        use std::{fs, os::unix::fs::symlink};

        let root = temp_dir("desktop-remove-retarget");
        let original = root.join("original");
        let other = root.join("other");
        let alias = root.join("models");
        let name = "fixture.basalt";
        for (dir, contents) in [(&original, b"old"), (&other, b"new")] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join(name), contents).unwrap();
        }
        symlink(&original, &alias).unwrap();
        let cfg = json!({"models_dir":alias});
        let review = review_removal(&cfg, &alias.join(name), None).unwrap();
        let approved = original.join(name).canonicalize().unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&other, &alias).unwrap();
        assert!(remove_reviewed(&cfg, &review, None).is_err());
        assert_eq!(fs::read(original.join(name)).unwrap(), b"old");
        assert_eq!(fs::read(other.join(name)).unwrap(), b"new");
        fs::remove_dir_all(root).unwrap();
        assert_eq!(
            review.path, approved,
            "the review must bind the entry to unlink, not only a mutable spelling of its parent"
        );
    }

    #[test]
    fn desktop_remove_rechecks_live_and_queued_and_refuses_links() {
        let root = temp_dir("desktop-remove-protected");
        let alternate = root.join("subdir");
        std::fs::create_dir(&alternate).unwrap();
        let a = root.join("alpha.basalt");
        let b = root.join("beta.basalt");
        let c = root.join("inactive.basalt");
        for file in [&a, &b, &c] {
            std::fs::write(file, b"x").unwrap();
        }
        let cfg = json!({"models_dir":alternate.join("..")});
        let ar = review_removal(&cfg, &a, None).unwrap();
        let br = review_removal(&cfg, &b, None).unwrap();
        let cr = review_removal(&cfg, &c, None).unwrap();
        let queued = json!({"models_dir":root,"model_pack":"beta.basalt"});
        assert!(remove_reviewed(&queued, &ar, Some(&a)).is_err());
        assert!(remove_reviewed(&queued, &br, Some(&a)).is_err());
        assert!(remove_reviewed(&queued, &cr, Some(&root.join("missing.basalt"))).is_err());
        assert!(a.exists() && b.exists() && c.exists());
        #[cfg(unix)]
        {
            let link = root.join("link.basalt");
            std::os::unix::fs::symlink(&a, &link).unwrap();
            assert!(review_removal(&cfg, &link, None).is_err());
            let link = root.join("hard.basalt");
            std::fs::hard_link(&a, &link).unwrap();
            assert!(review_removal(&cfg, &link, None).is_err());
            std::fs::remove_file(link).unwrap();
        }
        remove_reviewed(&queued, &cr, Some(&a)).unwrap();
        assert!(a.exists() && b.exists() && !c.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn desktop_remove_allows_directory_aliases_without_unlocking_packs() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let root = temp_dir("desktop-remove-alias");
        let models = root.join("models");
        let configured = root.join("configured");
        let reviewed = root.join("reviewed");
        fs::create_dir(&models).unwrap();
        symlink(&models, &configured).unwrap();
        symlink(&models, &reviewed).unwrap();
        let pack = models.join("fixture.basalt");
        let path = reviewed.join("fixture.basalt");
        fs::write(&pack, b"synthetic pack").unwrap();
        let cfg = json!({"models_dir":configured});
        let review = review_removal(&cfg, &path, None)
            .expect("a regular pack in the same directory should be reviewable through an alias");

        let queued = json!({"models_dir":configured,"model_pack":"fixture.basalt"});
        let in_use = "This pack is in use by Basalt.";
        assert_eq!(
            review_removal(&queued, &path, None).err().as_deref(),
            Some("This pack is selected for next start.")
        );
        assert_eq!(
            remove_reviewed(&queued, &review, None).err().as_deref(),
            Some("This pack is selected for next start.")
        );
        assert_eq!(
            review_removal(&cfg, &path, Some(&pack)).err().as_deref(),
            Some(in_use)
        );
        assert_eq!(
            remove_reviewed(&cfg, &review, Some(&pack)).err().as_deref(),
            Some(in_use)
        );
        assert_eq!(fs::read(&pack).unwrap(), b"synthetic pack");

        let outside = root.join("outside.basalt");
        fs::write(&outside, b"outside").unwrap();
        assert!(review_removal(&cfg, &outside, None).is_err());
        let subdir = reviewed.join("subdir");
        fs::create_dir(&subdir).unwrap();
        let nested = subdir.join("nested.basalt");
        fs::write(&nested, b"nested").unwrap();
        assert!(review_removal(&cfg, &nested, None).is_err());

        remove_reviewed(&cfg, &review, None).unwrap();
        assert!(!pack.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn desktop_install_uses_the_resolved_models_directory() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let root = temp_dir("desktop-install-alias");
        let models = root.join("models");
        let alias = root.join("alias");
        let other = root.join("other");
        let file = HfFile {
            name: "fixture.basalt".into(),
            size: Some(3),
            sha256: None,
        };
        for dir in [&models, &other] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join(&file.name), b"abc").unwrap();
        }
        symlink(&models, &alias).unwrap();
        let review = pack_destination(&alias, &file, |_| Some(0)).unwrap();
        assert_eq!(review.mode, DownloadMode::VerifyExisting);
        let confirm =
            |dir: &Path| desktop_install_pack(dir, &file, &review, ("", &[]), |_| Some(0), |_| {});
        assert_eq!(
            confirm(&models),
            Ok(PackInstall::NoChecksum {
                bytes: 3,
                existing: true
            })
        );
        fs::remove_file(&alias).unwrap();
        symlink(&other, &alias).unwrap();
        assert!(matches!(confirm(&alias), Err(PackInstallError::Blocked(_))));
        fs::remove_dir_all(root).unwrap();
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
