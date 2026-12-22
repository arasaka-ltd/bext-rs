use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::manifest::{PKG_MANIFEST_FILENAME_TOML, normpath_posix};
use crate::message::MessageLogger;

/// Configuration for `bext sync-wheels`.
#[derive(Debug, Clone)]
pub struct SyncWheelsOptions {
    pub manifest_path: PathBuf,
    pub wheels_dir: PathBuf,
}

/// Read declared `platforms = [...]` from `blender_manifest.toml`.
pub fn read_manifest_platforms(manifest_path: &Path) -> Result<Vec<String>, String> {
    let raw = fs::read_to_string(manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
    let table: toml::map::Map<String, toml::Value> = toml::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", manifest_path.display()))?;
    match table.get("platforms") {
        Some(toml::Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err("manifest `platforms` contains a non-string entry".to_string());
                };
                if !s.trim().is_empty() {
                    out.push(s.to_string());
                }
            }
            Ok(out)
        }
        Some(_) => Err("manifest `platforms` must be a list of strings".to_string()),
        None => Ok(Vec::new()),
    }
}

/// Synchronize `wheels = [...]` in `blender_manifest.toml` with all `*.whl` files
/// currently on disk inside `wheels_dir`.
///
/// Returns the sorted relative wheel paths written to the manifest.
pub fn sync_manifest_wheels(
    msglog: &mut MessageLogger<'_>,
    options: &SyncWheelsOptions,
) -> Result<Vec<String>, String> {
    if !options.manifest_path.is_file() {
        let err = format!("File \"{}\" not found!", options.manifest_path.display());
        msglog.fatal_error(&err);
        return Err(err);
    }

    let manifest_dir = options
        .manifest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let wheels_rel_prefix = match options.wheels_dir.strip_prefix(manifest_dir) {
        Ok(rel) if !rel.as_os_str().is_empty() => {
            let posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            format!("./{}", normpath_posix(&posix).trim_start_matches("./"))
        }
        _ => {
            let name = options.wheels_dir.file_name().map_or_else(
                || "wheels".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            format!("./{name}")
        }
    };

    let mut relative_wheels = Vec::new();
    if options.wheels_dir.is_dir() {
        let entries = fs::read_dir(&options.wheels_dir).map_err(|e| {
            let msg = format!(
                "Error reading wheels directory \"{}\": {e}",
                options.wheels_dir.display()
            );
            msglog.fatal_error(&msg);
            msg
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_file()
                && let Some(fname) = path.file_name().and_then(|n| n.to_str())
                && fname.to_ascii_lowercase().ends_with(".whl")
            {
                relative_wheels.push(format!("{wheels_rel_prefix}/{fname}"));
            }
        }
    }
    relative_wheels.sort();
    relative_wheels.dedup();

    let content = fs::read_to_string(&options.manifest_path).map_err(|e| {
        let msg = format!("Error reading \"{}\": {e}", options.manifest_path.display());
        msglog.fatal_error(&msg);
        msg
    })?;

    let wheels_block = if relative_wheels.is_empty() {
        "# wheels = []".to_string()
    } else {
        let mut buf = String::from("wheels = [\n");
        for w in &relative_wheels {
            buf.push_str(&format!("  \"{w}\",\n"));
        }
        buf.push(']');
        buf
    };

    let re = Regex::new(r"(?ms)^[ \t]*#?[ \t]*wheels\s*=\s*\[[^\]]*\]")
        .map_err(|e| format!("internal regex error: {e}"))?;

    let new_content = if re.is_match(&content) {
        re.replace(&content, wheels_block.as_str()).into_owned()
    } else {
        let sep = if content.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        format!("{content}{sep}# Bundled Python Wheels\n{wheels_block}\n")
    };

    if new_content != content {
        fs::write(&options.manifest_path, &new_content).map_err(|e| {
            let msg = format!("Error writing \"{}\": {e}", options.manifest_path.display());
            msglog.fatal_error(&msg);
            msg
        })?;
        msglog.status(format!(
            "synchronized {} wheel(s) in {}",
            relative_wheels.len(),
            options
                .manifest_path
                .file_name()
                .map_or(PKG_MANIFEST_FILENAME_TOML, |n| n
                    .to_str()
                    .unwrap_or(PKG_MANIFEST_FILENAME_TOML))
        ));
    } else {
        msglog.status(format!(
            "wheels already up to date ({} wheel(s))",
            relative_wheels.len()
        ));
    }

    Ok(relative_wheels)
}
