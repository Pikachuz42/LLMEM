//! A desktop edit changes only the intended keys in the current file.
use super::{config, json, Msg, Sender, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

fn read(path: &Path) -> Result<(String, Value, fs::Metadata), String> {
    let error = |e: std::io::Error| format!("Cannot read {}: {e}", path.display());
    let not_file = || format!("Not a regular configuration file: {}", path.display());
    // An explicit link can be reused for reads only. Check the target and
    // the opened handle; never treat a dangling link as a missing config.
    if !fs::metadata(path).map_err(error)?.is_file() {
        return Err(not_file());
    }
    let mut file = fs::File::open(path).map_err(error)?;
    let metadata = file.metadata().map_err(error)?;
    if !metadata.is_file() {
        return Err(not_file());
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(error)?;
    let raw: Value = serde_json::from_str(&text)
        .map_err(|e| format!("Invalid JSON in {}: {e}", path.display()))?;
    let strings = [
        "engines_dir",
        "engine_dir",
        "models_dir",
        "model_pack",
        "model_alias",
        "host",
        "github_repo",
        "hf_author",
    ];
    if !raw.is_object()
        || ["web", "engine_args", "env"]
            .into_iter()
            .any(|k| !raw[k].is_null() && !raw[k].is_object())
        || (!raw["extra_args"].is_null() && !raw["extra_args"].is_array())
        || strings
            .into_iter()
            .map(|k| &raw[k])
            .chain([&raw["web"]["host"]])
            .any(|v| !v.is_null() && !v.is_string())
        || (!raw["web"]["open"].is_null() && !raw["web"]["open"].is_boolean())
        || [&raw["port"], &raw["web"]["port"]]
            .into_iter()
            .any(|v| !v.is_null() && !v.as_u64().is_some_and(|p| u16::try_from(p).is_ok()))
    {
        return Err(format!(
            "Invalid configuration structure in {}",
            path.display()
        ));
    }
    Ok((text, raw, metadata))
}

pub(super) fn effective(raw: &Value) -> Value {
    let mut cfg = config::default_config();
    if let Some(fields) = raw.as_object() {
        for (key, value) in fields.iter().filter(|(_, v)| !v.is_null()) {
            if key == "web" {
                if let Some(web) = value.as_object() {
                    for (key, value) in web.iter().filter(|(_, v)| !v.is_null()) {
                        cfg["web"][key] = value.clone();
                    }
                }
            } else {
                cfg[key] = value.clone();
            }
        }
    }
    cfg
}

pub(super) fn load(path: &Path) -> Result<Value, String> {
    read(path).map(|(_, raw, _)| effective(&raw))
}

/// Only a truly absent file is eligible for setup. A broken ancestor is
/// not a missing file, and a link at the file itself is never edited.
pub(super) fn open(path: &Path) -> Result<Option<Value>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                super::paths::directory(parent)
                    .map_err(|e| format!("Cannot access the configuration folder: {e}"))?;
            }
            Ok(None)
        }
        _ => load(path).map(Some),
    }
}

/// A rename would replace a link at the config file itself, so that file is
/// read-only here. Linked parent folders stay writable.
fn reject_links(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "Cannot write through a configuration link: {}. Open the real file to edit it.",
            path.display()
        )),
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(format!("Cannot inspect {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

// Keep a change token, not another copy of possibly private spawn options.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Revision {
    content: [u8; 32],
    file: FileStamp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl From<&fs::Metadata> for FileStamp {
    fn from(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            created: meta.created().ok(),
            modified: meta.modified().ok(),
            len: meta.len(),
            #[cfg(unix)]
            inode: (meta.dev(), meta.ino()),
        }
    }
}

fn read_editable(path: &Path) -> Result<(Value, Revision), String> {
    reject_links(path)?;
    let (text, raw, opened) = read(path)?;
    let current = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    reject_links(path)?;
    let file = FileStamp::from(&opened);
    if !current.is_file() || file != FileStamp::from(&current) {
        return Err("The configuration file changed. Reload it and try again.".into());
    }
    if current.permissions().readonly() {
        return Err(format!("Configuration is read-only: {}", path.display()));
    }
    Ok((
        raw,
        Revision {
            content: Sha256::digest(text).into(),
            file,
        },
    ))
}

pub(super) fn versioned(path: &Path) -> Result<(Value, Revision), String> {
    read_editable(path).map(|(raw, token)| (effective(&raw), token))
}

pub(super) fn verify(path: &Path, expected: Revision) -> Result<(), String> {
    require_revision(read_editable(path)?.1, expected)
}

pub(super) fn preflight(path: &Path) -> Result<(), String> {
    read_editable(path)?;
    let (stage, file) = stage(path)?;
    drop(file);
    fs::remove_file(stage).map_err(|e| format!("Cannot clear the staged configuration check: {e}"))
}

fn require_revision(current: Revision, expected: Revision) -> Result<(), String> {
    if current != expected {
        return Err("Configuration changed on disk. Reload it and review again.".into());
    }
    Ok(())
}

pub(super) fn text_fields(cfg: &Value) -> [(&'static str, String); 12] {
    let (port, host, _) = config::web(cfg);
    let arg = |key, default: &str| {
        config::get_dotted(cfg, key)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_owned()
    };
    [
        ("port", config::i(cfg, "port", 8080).to_string()),
        ("host", config::s(cfg, "host")),
        ("web.port", port.map(|p| p.to_string()).unwrap_or_default()),
        ("web.host", host),
        ("model_alias", config::s(cfg, "model_alias")),
        (
            "engine_args.max-context",
            config::get_dotted(cfg, "engine_args.max-context")
                .map(Value::to_string)
                .unwrap_or_else(|| "262144".into()),
        ),
        ("engine_args.kv", arg("engine_args.kv", "int8")),
        ("engine_args.ple-io", arg("engine_args.ple-io", "ram")),
        ("engines_dir", config::s(cfg, "engines_dir")),
        ("engine_dir", config::s(cfg, "engine_dir")),
        ("models_dir", config::s(cfg, "models_dir")),
        ("model_pack", config::s(cfg, "model_pack")),
    ]
}

pub(super) type SavedDrafts = Vec<(&'static str, String)>;

#[cfg(test)]
pub(super) fn edit(
    tx: &Sender<Msg>,
    path: &Path,
    update: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    edit_drafts(tx, path, Vec::new(), update)
}

pub(super) fn edit_drafts(
    tx: &Sender<Msg>,
    path: &Path,
    drafts: SavedDrafts,
    update: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    edit_checked(tx, path, drafts, None, update)
}

pub(super) fn edit_checked(
    tx: &Sender<Msg>,
    path: &Path,
    drafts: SavedDrafts,
    expected: Option<Revision>,
    update: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    let (mut current, before) = read_editable(path)?;
    if let Some(expected) = expected {
        require_revision(before, expected)?;
    }
    update(&mut current)?;
    let text = serde_json::to_string_pretty(&current).map_err(|e| e.to_string())? + "\n";
    let (stage, mut output) = stage(path)?;
    let written = output.write_all(text.as_bytes());
    drop(output);
    let result = (|| {
        written.map_err(|e| format!("Cannot stage the configuration edit: {e}"))?;
        if read_editable(path)?.1 != before {
            return Err("The saved configuration changed during the edit. Try again.".into());
        }
        fs::rename(&stage, path).map_err(|e| format!("Cannot save {}: {e}", path.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result?;
    let _ = tx.send(Msg::Saved(effective(&current), drafts));
    Ok(())
}

fn stage(path: &Path) -> Result<(PathBuf, fs::File), String> {
    reject_links(path)?;
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage = path.with_file_name(format!(".llmem-config-{}-{nanos}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&stage)
        .map_err(|e| format!("Cannot stage the configuration edit: {e}"))?;
    Ok((stage, file))
}

pub(super) fn create(tx: &Sender<Msg>, path: &Path, value: &Value) -> Result<(), String> {
    reject_links(path)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())? + "\n";
    let mut file =
        fs::File::create_new(path).map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    let _ = tx.send(Msg::Saved(value.clone(), Vec::new()));
    Ok(())
}

pub(super) fn select(
    tx: &Sender<Msg>,
    path: &Path,
    selection: &super::server::DesktopSelection,
) -> Result<(), String> {
    select_checked(tx, path, selection, None)
}

pub(super) fn select_checked(
    tx: &Sender<Msg>,
    path: &Path,
    selection: &super::server::DesktopSelection,
    expected: Option<Revision>,
) -> Result<(), String> {
    use super::server::DesktopSelection::{Engine, Pack};
    edit_checked(tx, path, Vec::new(), expected, |cfg| {
        match selection {
            Pack(path) => {
                let real = path
                    .canonicalize()
                    .map_err(|e| format!("Cannot locate the selected pack: {e}"))?;
                if !real.is_file() {
                    return Err("The selected pack is not a file.".into());
                }
                let models = Path::new(&config::s(cfg, "models_dir")).canonicalize().ok();
                let name = if real.parent() == models.as_deref() {
                    real.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                } else {
                    super::server::desktop_pack_path(&real)
                }
                .ok_or("The selected pack path is not valid text.")?;
                cfg["model_pack"] = json!(name);
            }
            Engine(path) => {
                let real = path
                    .canonicalize()
                    .map_err(|e| format!("Cannot locate Basalt: {e}"))?;
                if !super::sys::engine_binary(&real).is_file() {
                    return Err("The selected engine has no Basalt executable.".into());
                }
                cfg["engine_dir"] = json!(super::engine::persisted_dir(&real)?);
            }
        }
        Ok(())
    })
}
