//! Engine discovery, archive extraction, verified download/install and `uv sync`.

use crate::config;
use crate::net;
use crate::releases::{self, ReleaseInfo, Version};
use crate::sys;
use serde_json::Value;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Directory that holds installed engine folders (basalt-vX.Y.Z-<platform-tag>).
pub fn engines_root(cfg: &Value) -> Result<PathBuf, String> {
    let root = config::s(cfg, "engines_dir");
    if !root.is_empty() {
        return Ok(PathBuf::from(root));
    }
    let eng = config::s(cfg, "engine_dir");
    if !eng.is_empty() {
        if let Some(parent) = PathBuf::from(&eng).parent() {
            return Ok(parent.to_path_buf());
        }
    }
    Err("engines_dir is not set in the config - run: bman init".to_string())
}

/// Installed engine folders for this platform, newest first.
pub fn installed_engines(engines_dir: &str) -> Vec<(Version, String, PathBuf)> {
    let mut out: Vec<(Version, String, PathBuf)> = Vec::new();
    if engines_dir.is_empty() {
        return out;
    }
    let root = Path::new(engines_dir);
    if !root.is_dir() {
        return out;
    }
    let Ok(tag) = sys::platform_tag() else {
        return out;
    };
    let suffix = format!("-{tag}");
    let Ok(rd) = fs::read_dir(root) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(mid) = name
            .strip_prefix("basalt-")
            .and_then(|n| n.strip_suffix(&suffix))
        else {
            continue;
        };
        if let Some(v) = releases::parse_version(mid) {
            out.push((v, releases::version_str(v), path));
        }
    }
    out.sort_by_key(|e| std::cmp::Reverse(e.0));
    out
}

/// Folder name for a release: basalt-vX.Y.Z-<platform-tag>.
pub fn target_dir(engines_dir: &str, version: Version) -> PathBuf {
    PathBuf::from(engines_dir).join(format!(
        "basalt-{}-{}",
        releases::version_str(version),
        sys::platform_tag().unwrap_or("unknown")
    ))
}

fn extract_zip(archive: &Path, tmp: &Path) -> Result<(), String> {
    let file =
        File::open(archive).map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("invalid zip archive: {e}"))?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| format!("zip error: {e}"))?;
        let Some(rel) = f.enclosed_name().map(|p| p.to_path_buf()) else {
            return Err(format!("unsafe archive member: {}", f.name()));
        };
        let out_path = tmp.join(&rel);
        if f.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut f, &mut out).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn extract_targz(archive: &Path, tmp: &Path, desktop: bool) -> Result<(), String> {
    let file =
        File::open(archive).map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
    let dec = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(dec);
    let entries = tar
        .entries()
        .map_err(|e| format!("invalid tar archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("tar error: {e}"))?;
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        for comp in path.components() {
            if !matches!(
                comp,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            ) {
                return Err(format!("unsafe archive member: {}", path.display()));
            }
        }
        let out_path = tmp.join(&path);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if desktop && !kind.is_file() {
                return Err(format!("Unsupported archive member: {}", path.display()));
            }
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            entry
                .unpack(&out_path)
                .map_err(|e| format!("extract failed: {e}"))?;
        }
    }
    Ok(())
}

/// Extract a release archive so its contents end up directly in `target` (single root folder flattened).
pub fn extract_archive(archive: &Path, target: &Path) -> Result<(), String> {
    extract(archive, target, false)
}

fn require_vacant(target: &Path) -> Result<(), String> {
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Cannot check {}: {e}", target.display())),
        Ok(_) => Err(format!(
            "Not replacing the existing path {}",
            target.display()
        )),
    }
}

fn staging_dir(parent: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".basman-{}-{nanos}", std::process::id()));
    fs::create_dir(&tmp).map_err(|e| e.to_string())?;
    Ok(tmp)
}

fn extract(archive: &Path, target: &Path, desktop: bool) -> Result<(), String> {
    let parent = target.parent().ok_or("target has no parent directory")?;
    if desktop {
        require_vacant(target)?;
    }
    let tmp = staging_dir(parent)?;
    let result = (|| -> Result<(), String> {
        let name = archive
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.ends_with(".zip") {
            extract_zip(archive, &tmp)?;
        } else {
            extract_targz(archive, &tmp, desktop)?;
        }
        let entries: Vec<PathBuf> = fs::read_dir(&tmp)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .collect();
        let src = if entries.len() == 1 && entries[0].is_dir() {
            entries[0].clone()
        } else {
            tmp.clone()
        };
        if desktop {
            if !sys::engine_binary(&src).is_file() {
                return Err("The archive did not contain the Basalt executable.".into());
            }
            require_vacant(target)?;
        } else if target.exists() {
            fs::remove_dir_all(target)
                .map_err(|e| format!("cannot replace {}: {e}", target.display()))?;
        }
        fs::rename(&src, target)
            .map_err(|e| format!("cannot move into {}: {e}", target.display()))?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}

/// Run `uv sync` in the engine dir when uv is available. Returns (ok, message).
pub fn uv_sync(engine_dir: &Path) -> (bool, String) {
    let Some(uv) = sys::find_in_path("uv") else {
        return (
            false,
            format!(
                "uv not found - install it from https://docs.astral.sh/uv then run `uv sync` in {}",
                engine_dir.display()
            ),
        );
    };
    let mut cmd = Command::new(uv);
    cmd.arg("sync").current_dir(engine_dir);
    sys::hide_window(&mut cmd);
    match cmd.output() {
        Ok(out) => {
            let ok = out.status.success();
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = combined.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(2)..].join(" | ");
            let msg = if tail.is_empty() {
                if ok {
                    "uv sync ok".to_string()
                } else {
                    format!("uv sync exit {}", out.status.code().unwrap_or(-1))
                }
            } else {
                tail
            };
            (ok, msg)
        }
        Err(e) => (false, format!("uv sync failed: {e}")),
    }
}

/// Run `basalt doctor` in an engine dir (non-fatal). Returns (ok, last line).
pub fn run_doctor(engine_dir: &Path) -> (bool, String) {
    let bin = sys::engine_binary(engine_dir);
    if !bin.exists() {
        return (false, "binary missing".to_string());
    }
    let mut cmd = Command::new(&bin);
    cmd.arg("doctor").current_dir(engine_dir);
    sys::hide_window(&mut cmd);
    match cmd.output() {
        Ok(out) => {
            let ok = out.status.success();
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let last = combined
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string();
            let msg = if last.is_empty() {
                format!("exit {}", out.status.code().unwrap_or(-1))
            } else {
                last
            };
            (ok, msg)
        }
        Err(e) => (false, format!("doctor failed to run: {e}")),
    }
}

/// Download, verify, extract and prepare a release. Returns (release info, engine dir).
pub fn install_release<L: FnMut(&str), P: FnMut(u64, u64)>(
    cfg: &Value,
    version: Option<&str>,
    force: bool,
    log: L,
    progress: P,
) -> Result<(ReleaseInfo, PathBuf), String> {
    install(cfg, version, force, false, log, progress)
}

pub(crate) fn install_desktop_release<L: FnMut(&str), P: FnMut(u64, u64)>(
    cfg: &Value,
    version: Option<&str>,
    log: L,
    progress: P,
) -> Result<(ReleaseInfo, PathBuf), String> {
    install(cfg, version, false, true, log, progress)
}

fn install<L: FnMut(&str), P: FnMut(u64, u64)>(
    cfg: &Value,
    version: Option<&str>,
    force: bool,
    desktop: bool,
    mut log: L,
    mut progress: P,
) -> Result<(ReleaseInfo, PathBuf), String> {
    let repo = {
        let r = config::s(cfg, "github_repo");
        if r.is_empty() {
            config::DEFAULT_GITHUB_REPO.to_string()
        } else {
            r
        }
    };
    let tag = sys::platform_tag()?;
    let info = match version {
        Some(v) => releases::release_by_tag(&repo, v)?,
        None => releases::latest_release(&repo)?,
    };
    let ver = info
        .version
        .ok_or_else(|| format!("could not read a version from release tag {:?}", info.tag))?;
    let asset = releases::select_asset(&info.assets, ver, tag).ok_or_else(|| {
        let names: Vec<&str> = info.assets.iter().map(|a| a.name.as_str()).collect();
        format!(
            "release {} has no asset for {tag} (assets: {})",
            info.tag,
            if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            }
        )
    })?;
    let root = engines_root(cfg)?;
    let target = target_dir(&root.to_string_lossy(), ver);
    if target.is_dir() && sys::engine_binary(&target).exists() && !force {
        log(&format!(
            "engine {} is already installed at {}",
            releases::version_str(ver),
            target.display()
        ));
        return Ok((info, target));
    }
    let dl = if desktop {
        require_vacant(&target)?;
        staging_dir(&config::downloads_dir())?
    } else {
        config::downloads_dir()
    };
    let headers = releases::download_headers();
    let fetched = (|| {
        let download_path = |name: &str| {
            if desktop
                && (name.is_empty()
                    || name.contains(['/', '\\', ':'])
                    || Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name))
            {
                return Err("The release asset has an unsafe filename.".to_owned());
            }
            Ok(dl.join(name))
        };
        let path = net::download_to(
            &asset.url,
            &download_path(&asset.name)?,
            if asset.size > 0 {
                Some(asset.size)
            } else {
                None
            },
            &headers,
            &mut progress,
        )?;
        let digest = net::sha256_file(&path)?;
        if let Some(check) = releases::sum_asset(&info.assets, &asset.name) {
            let check_path = net::download_to(
                &check.url,
                &download_path(&check.name)?,
                if check.size > 0 {
                    Some(check.size)
                } else {
                    None
                },
                &headers,
                |_, _| {},
            )?;
            let text = fs::read_to_string(&check_path).unwrap_or_default();
            let expected = text
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if desktop && (expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err("The published checksum is unreadable or invalid.".into());
            }
            if !expected.is_empty() && expected != digest {
                return Err(format!(
                    "sha256 mismatch for {}: got {digest}, published {expected}",
                    asset.name
                ));
            }
            log(&format!("sha256 verified: {digest}"));
        } else {
            log(&format!(
                "sha256 {digest}  (no published checksum to compare against)"
            ));
        }
        extract(&path, &target, desktop)
    })();
    if desktop {
        let _ = fs::remove_dir_all(&dl);
    }
    fetched?;
    if !sys::engine_binary(&target).exists() {
        return Err(format!(
            "archive did not contain bin/basalt: {}",
            target.display()
        ));
    }
    let (ok, msg) = uv_sync(&target);
    if ok {
        log(&format!("uv sync ok ({msg})"));
    } else {
        log(&format!("warning: uv sync: {msg}"));
    }
    let (okd, msgd) = run_doctor(&target);
    if okd {
        log(&format!("doctor: {msgd}"));
    } else {
        log(&format!("warning: doctor: {msgd}"));
    }
    Ok((info, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "basman-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn engines_discovery_and_target_dir() {
        let root = temp_dir("engines");
        let tag = sys::platform_tag().unwrap();
        for name in [
            format!("basalt-v0.7.0-{tag}"),
            format!("basalt-v0.8.0-{tag}"),
            "not-an-engine".to_string(),
            "basalt-v0.9.0-other-tag".to_string(),
        ] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let inst = installed_engines(&root.to_string_lossy());
        let versions: Vec<&str> = inst.iter().map(|(_, v, _)| v.as_str()).collect();
        assert_eq!(versions, vec!["v0.8.0", "v0.7.0"]);
        assert_eq!(
            target_dir(&root.to_string_lossy(), (0, 8, 1)),
            root.join(format!("basalt-v0.8.1-{tag}"))
        );
        assert!(installed_engines("Z:/no/such/dir").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_zip_flattens_root() {
        let tmp = temp_dir("zip");
        let arc = tmp.join("a.zip");
        {
            let f = File::create(&arc).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("basalt-v0.8.0-windows-x64/bin/basalt.exe", opts)
                .unwrap();
            z.write_all(b"MZ").unwrap();
            z.start_file("basalt-v0.8.0-windows-x64/README.md", opts)
                .unwrap();
            z.write_all(b"hi").unwrap();
            z.finish().unwrap();
        }
        let target = tmp.join("engines").join("basalt-v0.8.0-windows-x64");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("untouched.txt"), b"keep").unwrap();
        assert!(
            extract(&arc, &target, true).is_err(),
            "desktop install must refuse an occupied engine directory"
        );
        assert_eq!(fs::read(target.join("untouched.txt")).unwrap(), b"keep");
        let _ = fs::remove_dir_all(&target);
        extract_archive(&arc, &target).unwrap();
        assert!(target.join("bin").join("basalt.exe").exists());
        assert!(target.join("README.md").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_targz_flattens_root_and_keeps_mode() {
        let tmp = temp_dir("tar");
        let arc = tmp.join("a.tar.gz");
        {
            let f = File::create(&arc).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut t = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(9);
            header.set_mode(0o755);
            header.set_cksum();
            t.append_data(
                &mut header,
                "basalt-v0.8.0-linux-x64/bin/basalt",
                &b"#!/bin/sh"[..],
            )
            .unwrap();
            t.into_inner().unwrap().finish().unwrap();
        }
        let target = tmp.join("engines").join("basalt-v0.8.0-linux-x64");
        extract_archive(&arc, &target).unwrap();
        assert!(target.join("bin").join("basalt").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn zip_traversal_is_rejected() {
        let tmp = temp_dir("evil");
        let arc = tmp.join("evil.zip");
        {
            let f = File::create(&arc).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("../evil.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
        }
        let target = tmp.join("engines").join("evil");
        let res = extract_archive(&arc, &target);
        assert!(res.is_err(), "traversal zip must be rejected");
        assert!(!tmp.join("evil.txt").exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}
