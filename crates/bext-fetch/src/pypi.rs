use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use bext_core::{
    MessageLogger, blender_platform_compatible_with_wheel_filepath, normalize_dist_name,
    wheel_compatible_with_python_version, wheel_dist_name,
};
use serde::Deserialize;

use crate::download::{DownloadOutcome, USER_AGENT, build_http_agent, download_file_verified};

pub const DEFAULT_PYPI_BASE: &str = "https://pypi.org";

/// A PyPI package specifier (`name` or `name==version`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyPiPackageReq {
    pub name: String,
    pub version: Option<String>,
}

impl PyPiPackageReq {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err("empty PyPI package specifier".to_string());
        }
        if let Some((name, version)) = trimmed.split_once("==") {
            let name = name.trim();
            let version = version.trim();
            if name.is_empty() || version.is_empty() {
                return Err(format!(
                    "invalid PyPI package specifier '{spec}', expected 'pkg' or 'pkg==version'"
                ));
            }
            Ok(Self {
                name: name.to_string(),
                version: Some(version.to_string()),
            })
        } else {
            Ok(Self {
                name: trimmed.to_string(),
                version: None,
            })
        }
    }
}

/// Configuration for fetching wheels from PyPI JSON API.
#[derive(Debug, Clone)]
pub struct PyPiFetchOptions {
    pub packages: Vec<PyPiPackageReq>,
    pub platforms: Vec<String>,
    pub python_version: Option<String>,
    pub out_dir: PathBuf,
    pub clean: bool,
    pub index_base: String,
}

#[derive(Debug, Deserialize)]
struct PyPiResponse {
    info: PyPiInfo,
    #[serde(default)]
    urls: Vec<PyPiUrl>,
}

#[derive(Debug, Deserialize)]
struct PyPiInfo {
    name: String,
    version: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PyPiUrl {
    filename: String,
    url: String,
    packagetype: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    yanked: bool,
    #[serde(default)]
    digests: PyPiDigests,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PyPiDigests {
    #[serde(default)]
    sha256: String,
}

/// Resolve and download wheels from PyPI with SHA-256 verification.
pub fn fetch_pypi_wheels(
    msglog: &mut MessageLogger<'_>,
    options: &PyPiFetchOptions,
) -> Result<Vec<PathBuf>, String> {
    if options.packages.is_empty() {
        return Ok(Vec::new());
    }
    if options.platforms.is_empty() {
        let err = "no target platforms specified for PyPI wheel fetch".to_string();
        msglog.fatal_error(&err);
        return Err(err);
    }

    fs::create_dir_all(&options.out_dir).map_err(|e| {
        let msg = format!(
            "failed to create output directory {}: {e}",
            options.out_dir.display()
        );
        msglog.fatal_error(&msg);
        msg
    })?;

    if options.clean {
        let target_dists: Vec<String> = options
            .packages
            .iter()
            .map(|p| normalize_dist_name(&p.name))
            .collect();
        if let Ok(rd) = fs::read_dir(&options.out_dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if path.is_file()
                    && let Some(fname) = path.file_name().and_then(|n| n.to_str())
                    && fname.to_ascii_lowercase().ends_with(".whl")
                    && wheel_dist_name(fname).is_some_and(|d| target_dists.contains(&d))
                {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }

    let agent = build_http_agent();
    let base = options.index_base.trim_end_matches('/');
    let mut selected: BTreeMap<String, PyPiUrl> = BTreeMap::new();

    for pkg in &options.packages {
        let url = match &pkg.version {
            Some(ver) => format!("{base}/pypi/{}/{ver}/json", pkg.name),
            None => format!("{base}/pypi/{}/json", pkg.name),
        };

        msglog.status(format!(
            "querying PyPI for {}{}",
            pkg.name,
            pkg.version
                .as_deref()
                .map_or_else(String::new, |v| format!("=={v}"))
        ));

        let mut resp = agent
            .get(&url)
            .header("Accept", "application/json")
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| {
                let msg = format!("failed to query PyPI ({url}): {e}");
                msglog.fatal_error(&msg);
                msg
            })?;

        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let msg = format!("PyPI returned HTTP {status} for {url}");
            msglog.fatal_error(&msg);
            return Err(msg);
        }

        let body = resp.body_mut().read_to_string().map_err(|e| {
            let msg = format!("failed to read PyPI response for {url}: {e}");
            msglog.fatal_error(&msg);
            msg
        })?;

        let meta: PyPiResponse = serde_json::from_str(&body).map_err(|e| {
            let msg = format!("failed to parse PyPI JSON for {url}: {e}");
            msglog.fatal_error(&msg);
            msg
        })?;

        let wheels: Vec<&PyPiUrl> = meta
            .urls
            .iter()
            .filter(|u| {
                u.packagetype == "bdist_wheel"
                    && !u.yanked
                    && u.filename.to_ascii_lowercase().ends_with(".whl")
            })
            .collect();

        if wheels.is_empty() {
            let msg = format!(
                "PyPI package {}=={} has no non-yanked wheel distributions",
                meta.info.name, meta.info.version
            );
            msglog.fatal_error(&msg);
            return Err(msg);
        }

        let mut missing = Vec::new();
        for platform_id in &options.platforms {
            let mut candidates: Vec<&PyPiUrl> = wheels
                .iter()
                .copied()
                .filter(|u| {
                    blender_platform_compatible_with_wheel_filepath(platform_id, &u.filename)
                        && options
                            .python_version
                            .as_deref()
                            .is_none_or(|py| wheel_compatible_with_python_version(&u.filename, py))
                })
                .collect();

            if candidates.is_empty() {
                missing.push(platform_id.as_str());
                continue;
            }

            candidates.sort_by_key(|u| wheel_preference_rank(&u.filename));
            let chosen = candidates[0];
            selected.insert(chosen.filename.clone(), chosen.clone());
        }

        if !missing.is_empty() {
            let msg = format!(
                "PyPI package {}=={} is missing compatible wheel(s) for platform(s): {}",
                meta.info.name,
                meta.info.version,
                missing.join(", ")
            );
            msglog.fatal_error(&msg);
            return Err(msg);
        }
    }

    let mut downloaded = Vec::with_capacity(selected.len());
    for (filename, entry) in selected {
        let dest = options.out_dir.join(&filename);
        let expected_sha = if entry.digests.sha256.is_empty() {
            None
        } else {
            Some(entry.digests.sha256.as_str())
        };
        let outcome = download_file_verified(
            &agent,
            &entry.url,
            &dest,
            None,
            expected_sha,
            if entry.size > 0 {
                Some(entry.size)
            } else {
                None
            },
        )
        .inspect_err(|e| {
            msglog.fatal_error(e);
        })?;

        match outcome {
            DownloadOutcome::Cached(bytes) => {
                msglog.status(format!("cached: {filename} ({bytes} bytes)"));
            }
            DownloadOutcome::Downloaded(bytes) => {
                msglog.status(format!("downloaded: {filename} ({bytes} bytes)"));
            }
        }
        downloaded.push(dest);
    }

    Ok(downloaded)
}

/// Lower score = preferred wheel when multiple wheels match the same platform.
/// - Prefers pure-Python `none-any`, then glibc/manylinux (Blender uses glibc), avoiding musllinux.
/// - Prefers stable `abi3` or exact CPython wheels cleanly and deterministic filename tie-breaking.
fn wheel_preference_rank(filename: &str) -> (u8, u8, String) {
    let lower = filename.to_ascii_lowercase();
    let platform_rank = if lower.ends_with("-any.whl") {
        0
    } else if lower.contains("manylinux2014") || lower.contains("manylinux_2_17") {
        1
    } else if lower.contains("manylinux") {
        2
    } else if lower.contains("macosx") && !lower.contains("universal2") {
        1
    } else if lower.contains("macosx") && lower.contains("universal2") {
        2
    } else if lower.contains("win_amd64") || lower.contains("win_arm64") {
        1
    } else if lower.contains("musllinux") {
        9
    } else {
        5
    };

    let abi_rank = if lower.contains("-none-") {
        0
    } else if lower.contains("-abi3-") {
        1
    } else {
        2
    };

    (platform_rank, abi_rank, lower)
}
