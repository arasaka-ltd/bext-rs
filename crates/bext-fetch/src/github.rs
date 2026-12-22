use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use bext_core::{
    MessageLogger, blender_platform_compatible_with_wheel_filepath, normalize_dist_name,
    wheel_compatible_with_python_version, wheel_dist_name,
};
use serde::Deserialize;

use crate::download::{DownloadOutcome, USER_AGENT, build_http_agent, download_file_verified};

pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

/// Configuration for fetching wheels from a GitHub Release.
#[derive(Debug, Clone)]
pub struct GitHubReleaseFetchOptions {
    /// Repository in `owner/repo` format.
    pub repo: String,
    /// Release selector:
    /// - `"latest"`: latest stable (non-prerelease) release
    /// - `"prerelease"` / `"latest-any"`: newest non-draft release (including prereleases/rolling)
    /// - `"tag-prefix:<prefix>"`: newest non-draft release whose `tag_name` starts with `<prefix>`
    /// - any other string: exact release tag (e.g. `"ci-latest"`, `"v2.0.0-beta.1"`, `"v2.0.0"`)
    pub release: String,
    /// Optional fallback tag if `release` returns 404 (e.g. `Some("ci-latest")` when `release == "latest"`).
    pub fallback_release: Option<String>,
    /// Optional required distribution names (empty = all `.whl` distributions found in the release).
    pub distributions: Vec<String>,
    /// Target Blender platform IDs (e.g. `["linux-x64", "windows-x64"]`).
    pub platforms: Vec<String>,
    /// Optional Python version filter (e.g. `"3.11"`, `"3.13"`).
    pub python_version: Option<String>,
    /// Output directory for downloaded `.whl` files.
    pub out_dir: PathBuf,
    /// Remove existing matching `.whl` files in `out_dir` before downloading.
    pub clean: bool,
    /// Optional GitHub API bearer token.
    pub token: Option<String>,
    /// GitHub API base URL (defaults to `https://api.github.com`).
    pub api_base: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GhAsset {
    #[serde(default)]
    id: u64,
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    created_at: String,
    browser_download_url: String,
}

/// Resolve and download wheels from a GitHub Release.
pub fn fetch_github_release_wheels(
    msglog: &mut MessageLogger<'_>,
    options: &GitHubReleaseFetchOptions,
) -> Result<Vec<PathBuf>, String> {
    if options.repo.trim().is_empty() || !options.repo.contains('/') {
        let err = format!(
            "invalid GitHub repository '{}', expected 'owner/repo'",
            options.repo
        );
        msglog.fatal_error(&err);
        return Err(err);
    }
    if options.platforms.is_empty() {
        let err = "no target platforms specified for GitHub release wheel fetch".to_string();
        msglog.fatal_error(&err);
        return Err(err);
    }

    let agent = build_http_agent();
    msglog.status(format!(
        "querying {} release '{}' for platform(s): {}",
        options.repo,
        options.release,
        options.platforms.join(", ")
    ));

    let release_data = match resolve_release(&agent, options) {
        Ok(rel) => rel,
        Err((status, primary_err)) => {
            if status == Some(404)
                && let Some(ref fb) = options.fallback_release
                && !fb.is_empty()
                && fb != &options.release
            {
                msglog.warn(format!(
                    "release '{}' not found in {}; falling back to '{}'",
                    options.release, options.repo, fb
                ));
                let mut fb_opts = options.clone();
                fb_opts.release = fb.clone();
                match resolve_release(&agent, &fb_opts) {
                    Ok(rel) => rel,
                    Err((_, fb_err)) => {
                        msglog.fatal_error(&fb_err);
                        return Err(fb_err);
                    }
                }
            } else {
                msglog.fatal_error(&primary_err);
                return Err(primary_err);
            }
        }
    };

    let whl_assets: Vec<&GhAsset> = release_data
        .assets
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().ends_with(".whl"))
        .collect();

    if whl_assets.is_empty() {
        let err = format!(
            "no .whl assets found in {} release '{}'",
            options.repo, release_data.tag_name
        );
        msglog.fatal_error(&err);
        return Err(err);
    }

    msglog.status(format!(
        "resolved {} release '{}' ({} wheel asset(s))",
        options.repo,
        release_data.tag_name,
        whl_assets.len()
    ));

    fs::create_dir_all(&options.out_dir).map_err(|e| {
        let msg = format!(
            "failed to create output directory {}: {e}",
            options.out_dir.display()
        );
        msglog.fatal_error(&msg);
        msg
    })?;

    let target_dists: Vec<String> = if options.distributions.is_empty() {
        let mut discovered = BTreeSet::new();
        for a in &whl_assets {
            if let Some(d) = wheel_dist_name(&a.name) {
                discovered.insert(d);
            }
        }
        discovered.into_iter().collect()
    } else {
        options
            .distributions
            .iter()
            .map(|d| normalize_dist_name(d))
            .collect()
    };

    if options.clean {
        clean_matching_wheels(
            &options.out_dir,
            &target_dists,
            !options.distributions.is_empty(),
        )?;
    }

    // Select newest asset per (platform, dist) to handle rolling releases with stale assets.
    let mut selected_assets: BTreeMap<String, &GhAsset> = BTreeMap::new();
    let mut missing: Vec<String> = Vec::new();
    let strict_dists = !options.distributions.is_empty();

    for platform_id in &options.platforms {
        for dist in &target_dists {
            let mut candidates: Vec<&GhAsset> = whl_assets
                .iter()
                .copied()
                .filter(|a| {
                    wheel_dist_name(&a.name).as_deref() == Some(dist.as_str())
                        && blender_platform_compatible_with_wheel_filepath(platform_id, &a.name)
                        && options
                            .python_version
                            .as_deref()
                            .is_none_or(|py| wheel_compatible_with_python_version(&a.name, py))
                })
                .collect();

            if candidates.is_empty() {
                if strict_dists {
                    missing.push(format!("{platform_id}/{dist}"));
                }
                continue;
            }

            // Pick newest asset by (created_at, id) descending.
            candidates
                .sort_by(|a, b| (b.created_at.as_str(), b.id).cmp(&(a.created_at.as_str(), a.id)));
            let chosen = candidates[0];
            if candidates.len() > 1 {
                msglog.status(format!(
                    "[{platform_id}/{dist}] {} candidate wheel(s); selected newest: {}",
                    candidates.len(),
                    chosen.name
                ));
            }
            selected_assets.insert(chosen.name.clone(), chosen);
        }
    }

    if !missing.is_empty() {
        let available: Vec<&str> = whl_assets.iter().map(|a| a.name.as_str()).collect();
        let err = format!(
            "release '{}' is missing wheel(s) for: {} (available: {:?})",
            release_data.tag_name,
            missing.join(", "),
            available
        );
        msglog.fatal_error(&err);
        return Err(err);
    }

    if selected_assets.is_empty() {
        let err = format!(
            "release '{}' has no wheel(s) matching platform(s) [{}]",
            release_data.tag_name,
            options.platforms.join(", ")
        );
        msglog.fatal_error(&err);
        return Err(err);
    }

    let mut downloaded_paths = Vec::with_capacity(selected_assets.len());
    for (filename, asset) in selected_assets {
        let dest = options.out_dir.join(&filename);
        let outcome = download_file_verified(
            &agent,
            &asset.browser_download_url,
            &dest,
            options.token.as_deref(),
            None,
            if asset.size > 0 {
                Some(asset.size)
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
        downloaded_paths.push(dest);
    }

    Ok(downloaded_paths)
}

fn resolve_release(
    agent: &ureq::Agent,
    options: &GitHubReleaseFetchOptions,
) -> Result<GhRelease, (Option<u16>, String)> {
    let base = options.api_base.trim_end_matches('/');

    if options.release == "prerelease" || options.release == "latest-any" {
        let url = format!("{base}/repos/{}/releases?per_page=10", options.repo);
        let releases: Vec<GhRelease> = gh_get_json(agent, &url, options.token.as_deref())?;
        return releases.into_iter().find(|r| !r.draft).ok_or_else(|| {
            (
                Some(404),
                format!("no non-draft releases found in '{}'", options.repo),
            )
        });
    }

    if let Some(prefix) = options.release.strip_prefix("tag-prefix:") {
        let url = format!("{base}/repos/{}/releases?per_page=30", options.repo);
        let releases: Vec<GhRelease> = gh_get_json(agent, &url, options.token.as_deref())?;
        return releases
            .into_iter()
            .find(|r| !r.draft && r.tag_name.starts_with(prefix))
            .ok_or_else(|| {
                (
                    Some(404),
                    format!(
                        "no release matching tag prefix '{prefix}' found in '{}'",
                        options.repo
                    ),
                )
            });
    }

    let url = if options.release == "latest" {
        format!("{base}/repos/{}/releases/latest", options.repo)
    } else {
        format!(
            "{base}/repos/{}/releases/tags/{}",
            options.repo, options.release
        )
    };

    gh_get_json(agent, &url, options.token.as_deref())
}

fn gh_get_json<T: for<'de> Deserialize<'de>>(
    agent: &ureq::Agent,
    url: &str,
    token: Option<&str>,
) -> Result<T, (Option<u16>, String)> {
    let mut req = agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", USER_AGENT);
    if let Some(tok) = token
        && !tok.is_empty()
    {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }

    let mut resp = req.call().map_err(|e| {
        (
            None,
            format!("failed to connect to GitHub API ({url}): {e}"),
        )
    })?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Err((Some(404), format!("GitHub release not found at {url}")));
    }
    if status == 401 || status == 403 {
        return Err((
            Some(status),
            format!(
                "GitHub API authorization or rate limit error (HTTP {status}) at {url}; set GITHUB_TOKEN or GH_TOKEN"
            ),
        ));
    }
    if !(200..300).contains(&status) {
        return Err((
            Some(status),
            format!("GitHub API returned HTTP {status} for {url}"),
        ));
    }

    let body = resp.body_mut().read_to_string().map_err(|e| {
        (
            Some(status),
            format!("failed to read GitHub API response: {e}"),
        )
    })?;
    serde_json::from_str(&body).map_err(|e| {
        (
            Some(status),
            format!("failed to parse GitHub API JSON: {e}"),
        )
    })
}

fn clean_matching_wheels(
    out_dir: &PathBuf,
    target_dists: &[String],
    filter_by_dist: bool,
) -> Result<(), String> {
    let Ok(rd) = fs::read_dir(out_dir) else {
        return Ok(());
    };
    for entry in rd {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.to_ascii_lowercase().ends_with(".whl") {
            continue;
        }
        let should_remove = if filter_by_dist {
            wheel_dist_name(fname).is_some_and(|d| target_dists.iter().any(|t| t == &d))
        } else {
            true
        };
        if should_remove {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}
