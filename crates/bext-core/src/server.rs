use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use sha2::{Digest, Sha256};

use crate::manifest::{
    PKG_EXT, PKG_MANIFEST_FILENAME_TOML, PKG_REPO_LIST_FILENAME, PkgManifest, detect_zip_subdir,
    manifest_from_zip_and_validate, parse_blender_version_triple, parse_server_repo_config,
};
use crate::message::MessageLogger;
use crate::wheel::{PythonVersion, python_versions_from_wheels};

const URL_KNOWN_PREFIX: &[&str] = &["http://", "https://", "file://"];
const DEFAULT_SERVER_MANIFEST: &str = "blender_repo.toml";

const DEFAULT_HTML_TEMPLATE: &str = "\
<!DOCTYPE html>
<html>
<head>
  <meta charset=\"utf-8\">
  <title>Blender Extensions</title>
</head>
<body>
<p>Blender Extension Listing:</p>
${body}
<center><p>Built ${date}</p></center>
</body>
</html>
";

/// Configuration for `bext server-generate`.
#[derive(Debug, Clone)]
pub struct ServerGenerateOptions {
    pub repo_dir: PathBuf,
    pub repo_config: Option<PathBuf>,
    pub html: bool,
    pub html_template: Option<PathBuf>,
}

/// Generate a static Blender Extension Repository `index.json` (and optional `index.html`).
/// 1:1 port of `subcmd_server.generate`.
pub fn server_generate(msglog: &mut MessageLogger<'_>, options: &ServerGenerateOptions) -> bool {
    let repo_dir_str = options.repo_dir.to_string_lossy();
    if URL_KNOWN_PREFIX
        .iter()
        .any(|prefix| repo_dir_str.starts_with(prefix))
    {
        msglog.fatal_error(format!(
            "Directory: '{repo_dir_str}' must be a local path, not a URL!"
        ));
        return false;
    }

    if !options.repo_dir.is_dir() {
        msglog.fatal_error(format!("Directory: '{repo_dir_str}' not found!"));
        return false;
    }

    let resolved_config_path = match &options.repo_config {
        Some(p) if !p.as_os_str().is_empty() => Some(p.clone()),
        _ => {
            let candidate = options.repo_dir.join(DEFAULT_SERVER_MANIFEST);
            if candidate.exists() {
                Some(candidate)
            } else {
                None
            }
        }
    };

    let blocklist = if let Some(cfg_path) = resolved_config_path {
        let cfg = match parse_server_repo_config(&cfg_path) {
            Ok(c) => c,
            Err(err) => {
                msglog.fatal_error(format!(
                    "parsing repository configuration '{err}', {}",
                    cfg_path.display()
                ));
                return false;
            }
        };
        if cfg.schema_version != "1.0.0" {
            msglog.fatal_error(format!(
                "unsupported schema version '{}' in {}, expected 1.0.0",
                cfg.schema_version,
                cfg_path.display()
            ));
            return false;
        }
        cfg.blocklist
    } else {
        Vec::new()
    };

    let mut entries = match fs::read_dir(&options.repo_dir) {
        Ok(rd) => match rd.collect::<Result<Vec<_>, _>>() {
            Ok(v) => v,
            Err(err) => {
                msglog.fatal_error(format!("failed to read repository directory: {err}"));
                return false;
            }
        },
        Err(err) => {
            msglog.fatal_error(format!("failed to read repository directory: {err}"));
            return false;
        }
    };
    entries.sort_by_key(|e| e.file_name());

    let mut repo_data_idname_map: BTreeMap<String, Vec<(PkgManifest, String, Vec<PythonVersion>)>> =
        BTreeMap::new();
    let mut repo_data: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();

    for entry in entries {
        let fname_os = entry.file_name();
        let filename = fname_os.to_string_lossy().into_owned();
        if !filename.ends_with(PKG_EXT) || filename.starts_with('.') {
            continue;
        }

        let filepath = entry.path();
        if filepath.is_dir() {
            msglog.warn(format!("found unexpected directory '{filename}'"));
            continue;
        }

        let manifest = match read_manifest_from_archive(&filepath) {
            Ok(m) => m,
            Err(err) => {
                msglog.error(format!(
                    "archive validation failed '{}', error: {err}",
                    filepath.display()
                ));
                continue;
            }
        };

        let wheels = manifest.wheels.clone().unwrap_or_default();
        let mut python_versions_final: Vec<PythonVersion> = Vec::new();
        let mut python_versions_json: Option<Vec<String>> = None;

        if !wheels.is_empty() {
            match python_versions_from_wheels(&wheels) {
                Ok(parsed) => {
                    python_versions_final = parsed.into_iter().collect();
                    python_versions_json = Some(
                        python_versions_final
                            .iter()
                            .map(ToString::to_string)
                            .collect(),
                    );
                }
                Err(err) => {
                    msglog.warn(format!(
                        "unable to parse Python version from \"wheels\" ({err}): {}",
                        filepath.display()
                    ));
                }
            }
        }

        repo_data_idname_map
            .entry(manifest.id.clone())
            .or_default()
            .push((manifest.clone(), filename.clone(), python_versions_final));

        let (archive_size, archive_hash) = match sha256_file(&filepath) {
            Ok(pair) => pair,
            Err(err) => {
                msglog.error(format!(
                    "unable to calculate hash ({err}): {}",
                    filepath.display()
                ));
                continue;
            }
        };

        let mut obj = manifest_to_repo_json_object(&manifest, python_versions_json);
        obj.insert(
            "archive_url".to_string(),
            serde_json::Value::String(format!("./{}", url_encode_filename(&filename))),
        );
        obj.insert(
            "archive_size".to_string(),
            serde_json::Value::Number(archive_size.into()),
        );
        obj.insert(
            "archive_hash".to_string(),
            serde_json::Value::String(archive_hash),
        );

        repo_data.push(obj);
    }

    for (pkg_idname, mut pkg_items) in repo_data_idname_map {
        if pkg_items.len() == 1 {
            continue;
        }
        pkg_items.sort_by(|a, b| a.1.cmp(&b.1));
        if let Some(err) = detect_duplicates(&pkg_items) {
            msglog.warn(format!(
                "archive found with duplicates for id {pkg_idname}: {err}"
            ));
        }
    }

    if options.html
        && !generate_html(
            msglog,
            &options.repo_dir,
            &repo_data,
            options.html_template.as_deref(),
        )
    {
        return false;
    }

    let pkg_count = repo_data.len();

    let mut repo_gen = serde_json::Map::new();
    repo_gen.insert(
        "version".to_string(),
        serde_json::Value::String("v1".to_string()),
    );
    repo_gen.insert("blocklist".to_string(), serde_json::Value::Array(blocklist));
    repo_gen.insert(
        "data".to_string(),
        serde_json::Value::Array(
            repo_data
                .into_iter()
                .map(serde_json::Value::Object)
                .collect(),
        ),
    );

    let json_text = match serde_json::to_string_pretty(&serde_json::Value::Object(repo_gen)) {
        Ok(s) => s,
        Err(err) => {
            msglog.fatal_error(format!("failed to write repository: {err}"));
            return false;
        }
    };

    let index_path = options.repo_dir.join(PKG_REPO_LIST_FILENAME);
    if let Err(err) = fs::write(&index_path, json_text) {
        msglog.fatal_error(format!("failed to write repository: {err}"));
        return false;
    }

    msglog.status(format!("found {pkg_count} packages."));
    true
}

fn read_manifest_from_archive(filepath: &Path) -> Result<PkgManifest, String> {
    let file = File::open(filepath).map_err(|e| format!("Error extracting archive \"{e}\""))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Error extracting archive \"{e}\""))?;
    let Some(subdir) = detect_zip_subdir(&archive) else {
        return Err(format!(
            "Archive has no manifest: \"{PKG_MANIFEST_FILENAME_TOML}\""
        ));
    };
    manifest_from_zip_and_validate(&mut archive, &subdir, false, false)
        .map_err(|mut errs| errs.drain(..).next().unwrap_or_default())
}

fn sha256_file(filepath: &Path) -> Result<(u64, String), String> {
    let mut file = File::open(filepath).map_err(|e| format!("error opening file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("error reading file: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(7 + 64);
    hex.push_str("sha256:");
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    Ok((size, hex))
}

fn manifest_to_repo_json_object(
    manifest: &PkgManifest,
    python_versions: Option<Vec<String>>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    // Serialize via serde_json::to_value to preserve exact `PkgManifest` field ordering.
    if let Ok(serde_json::Value::Object(mut base)) = serde_json::to_value(manifest) {
        base.remove("wheels");
        map.append(&mut base);
    }
    if let Some(py_vers) = python_versions {
        map.insert(
            "python_versions".to_string(),
            serde_json::Value::Array(py_vers.into_iter().map(serde_json::Value::String).collect()),
        );
    }
    map
}

/// 1:1 port of `pkg_manifest_detect_duplicates`.
pub fn detect_duplicates(
    pkg_items: &[(PkgManifest, String, Vec<PythonVersion>)],
) -> Option<String> {
    const DUMMY_VERSION_MIN: (u32, u32, u32) = (0, 0, 0);
    const DUMMY_VERSION_MAX: (u32, u32, u32) = (1000, 0, 0);
    const DUMMY_PYTHON: PythonVersion = PythonVersion::Major(0);

    struct DupeInfo<'a> {
        filename: &'a str,
        python_versions: &'a [PythonVersion],
        index: usize,
        blender_version_range: ((u32, u32, u32), (u32, u32, u32)),
        expanded_platforms: Vec<String>,
        expanded_python_versions: Vec<PythonVersion>,
    }

    fn version_range_str(min: (u32, u32, u32), max: (u32, u32, u32)) -> String {
        let dummy_min = min == DUMMY_VERSION_MIN;
        let dummy_max = max == DUMMY_VERSION_MAX;
        if dummy_min && dummy_max {
            return "[undefined]".to_string();
        }
        let min_s = if dummy_min {
            "...".to_string()
        } else {
            format!("{}.{}.{}", min.0, min.1, min.2)
        };
        let max_s = if dummy_max {
            "...".to_string()
        } else {
            format!("{}.{}.{}", max.0, max.1, max.2)
        };
        format!("[{min_s} -> {max_s}]")
    }

    let mut items_dup: Vec<DupeInfo<'_>> = pkg_items
        .iter()
        .enumerate()
        .map(|(i, (manifest, filename, py_vers))| {
            let vmin = parse_blender_version_triple(&manifest.blender_version_min)
                .unwrap_or(DUMMY_VERSION_MIN);
            let vmax = manifest
                .blender_version_max
                .as_deref()
                .filter(|s| !s.is_empty())
                .and_then(|s| parse_blender_version_triple(s).ok())
                .unwrap_or(DUMMY_VERSION_MAX);
            DupeInfo {
                filename,
                python_versions: py_vers,
                index: i,
                blender_version_range: (vmin, vmax),
                expanded_platforms: Vec::new(),
                expanded_python_versions: Vec::new(),
            }
        })
        .collect();

    let mut platforms_all: BTreeSet<String> = BTreeSet::new();
    let mut python_versions_all: BTreeSet<PythonVersion> = BTreeSet::new();

    for (manifest, _, py_vers) in pkg_items {
        if let Some(plats) = &manifest.platforms {
            platforms_all.extend(plats.iter().cloned());
        }
        python_versions_all.extend(py_vers.iter().copied());
    }

    for (item_dup, (manifest, _, _)) in items_dup.iter_mut().zip(pkg_items.iter()) {
        if !platforms_all.is_empty() {
            item_dup.expanded_platforms = match &manifest.platforms {
                Some(p) if !p.is_empty() => p.clone(),
                _ => platforms_all.iter().cloned().collect(),
            };
        } else {
            item_dup.expanded_platforms = vec![String::new()];
        }

        if !python_versions_all.is_empty() {
            item_dup.expanded_python_versions = if !item_dup.python_versions.is_empty() {
                item_dup.python_versions.to_vec()
            } else {
                python_versions_all.iter().copied().collect()
            };
        } else {
            item_dup.expanded_python_versions = vec![DUMMY_PYTHON];
        }
    }

    // Expand Python major-only versions (e.g. `3`) to conflict with specific `3.11` versions.
    let mut major_to_full: HashMap<u32, Vec<PythonVersion>> = HashMap::new();
    for &pv in &python_versions_all {
        if let PythonVersion::MajorMinor(major, _) = pv
            && python_versions_all.contains(&PythonVersion::Major(major))
        {
            major_to_full.entry(major).or_default().push(pv);
        }
    }

    for item_dup in &mut items_dup {
        let mut to_add = Vec::new();
        for &pv in item_dup.python_versions {
            if let PythonVersion::Major(major) = pv
                && let Some(fulls) = major_to_full.get(&major)
            {
                for &f in fulls {
                    if !item_dup.expanded_python_versions.contains(&f) && !to_add.contains(&f) {
                        to_add.push(f);
                    }
                }
            }
        }
        item_dup.expanded_python_versions.extend(to_add);
    }

    let mut per_cfg: BTreeMap<(String, PythonVersion), Vec<usize>> = BTreeMap::new();
    for (idx, item_dup) in items_dup.iter().enumerate() {
        for plat in &item_dup.expanded_platforms {
            for &pv in &item_dup.expanded_python_versions {
                per_cfg.entry((plat.clone(), pv)).or_default().push(idx);
            }
        }
    }

    let mut duplicate_indices: HashSet<(usize, usize)> = HashSet::new();
    let mut duplicates_found: Vec<String> = Vec::new();

    for mut cfg_indices in per_cfg.into_values() {
        if cfg_indices.len() <= 1 {
            continue;
        }
        cfg_indices.sort_by_key(|&idx| items_dup[idx].blender_version_range);

        let mut prev_idx = cfg_indices[0];
        for &curr_idx in &cfg_indices[1..] {
            let prev = &items_dup[prev_idx];
            let curr = &items_dup[curr_idx];
            if prev.blender_version_range.1 > curr.blender_version_range.0 {
                let pair = if prev.index < curr.index {
                    (prev.index, curr.index)
                } else {
                    (curr.index, prev.index)
                };
                if duplicate_indices.insert(pair) {
                    duplicates_found.push(format!(
                        "{}={} & {}={}",
                        prev.filename,
                        version_range_str(
                            prev.blender_version_range.0,
                            prev.blender_version_range.1
                        ),
                        curr.filename,
                        version_range_str(
                            curr.blender_version_range.0,
                            curr.blender_version_range.1
                        ),
                    ));
                }
            }
            prev_idx = curr_idx;
        }
    }

    if duplicates_found.is_empty() {
        None
    } else {
        Some(format!(
            "{} duplicate(s) found, conflicting blender versions {}",
            duplicates_found.len(),
            duplicates_found.join(", ")
        ))
    }
}

fn generate_html(
    msglog: &mut MessageLogger<'_>,
    repo_dir: &Path,
    repo_data: &[serde_json::Map<String, serde_json::Value>],
    html_template_filepath: Option<&Path>,
) -> bool {
    let mut by_type: BTreeMap<String, Vec<&serde_json::Map<String, serde_json::Value>>> =
        BTreeMap::new();
    for item in repo_data {
        let ty = item
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        by_type.entry(ty).or_default().push(item);
    }

    let mut body = String::new();
    for (manifest_type, mut items) in by_type {
        let _ = writeln!(body, "<p>{}</p>", capwords(&manifest_type));
        body.push_str("<hr>\n<table>\n  <tr>\n");
        for heading in [
            "ID",
            "Name",
            "Description",
            "Website",
            "Blender Versions",
            "Python Versions",
            "Platforms",
            "Size",
        ] {
            let _ = writeln!(body, "    <th>{heading}</th>");
        }
        body.push_str("  </tr>\n");

        items.sort_by(|a, b| {
            let a_id = a
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let a_ver = a
                .get("version")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let b_id = b
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let b_ver = b
                .get("version")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            (a_id, a_ver).cmp(&(b_id, b_ver))
        });

        for item in items {
            body.push_str("  <tr>\n");
            let id = item
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let version = item
                .get("version")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let name = item
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let tagline = item
                .get("tagline")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("<NA>");
            let website = item
                .get("website")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let archive_url = item
                .get("archive_url")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let archive_size = item
                .get("archive_size")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let bmin = item
                .get("blender_version_min")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let bmax = item
                .get("blender_version_max")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");

            let platforms: Vec<&str> = item
                .get("platforms")
                .and_then(serde_json::Value::as_array)
                .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();
            let py_vers: Vec<&str> = item
                .get("python_versions")
                .and_then(serde_json::Value::as_array)
                .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();

            let mut query_pairs: Vec<(&str, String)> =
                vec![("repository", "./index.json".to_string())];
            if !bmin.is_empty() {
                query_pairs.push(("blender_version_min", bmin.to_string()));
            }
            if !bmax.is_empty() {
                query_pairs.push(("blender_version_max", bmax.to_string()));
            }
            if !platforms.is_empty() {
                query_pairs.push(("platforms", platforms.join(",")));
            }
            if !py_vers.is_empty() {
                query_pairs.push(("python_versions", py_vers.join(",")));
            }

            let qs = query_pairs
                .iter()
                .map(|(k, v)| format!("{k}={}", form_url_encode(v)))
                .collect::<Vec<_>>()
                .join("&");
            let base_href = archive_url.split('?').next().unwrap_or(archive_url);
            let href = format!("{base_href}?{qs}");

            let id_and_link = format!(
                "<a href=\"{href}\">{}</a>",
                html_escape(&format!("{id}-{version}"))
            );
            let _ = writeln!(body, "    <td><tt>{id_and_link}</tt></td>");
            let _ = writeln!(body, "    <td>{}</td>", html_escape(name));
            let _ = writeln!(body, "    <td>{}</td>", html_escape(tagline));
            if website.is_empty() {
                body.push_str("    <td>~</td>\n");
            } else {
                let _ = writeln!(
                    body,
                    "    <td><a href=\"{}\">link</a></td>",
                    html_escape(website)
                );
            }

            let blender_ver_str = if !bmin.is_empty() || !bmax.is_empty() {
                format!(
                    "{} - {}",
                    if bmin.is_empty() { "~" } else { bmin },
                    if bmax.is_empty() { "~" } else { bmax },
                )
            } else {
                "all".to_string()
            };
            let py_ver_str = if py_vers.is_empty() {
                "all".to_string()
            } else {
                py_vers.join(", ")
            };
            let plat_str = if platforms.is_empty() {
                "all".to_string()
            } else {
                platforms.join(", ")
            };

            let _ = writeln!(body, "    <td>{}</td>", html_escape(&blender_ver_str));
            let _ = writeln!(body, "    <td>{}</td>", html_escape(&py_ver_str));
            let _ = writeln!(body, "    <td>{}</td>", html_escape(&plat_str));
            let _ = writeln!(
                body,
                "    <td>{}</td>",
                html_escape(&size_as_fmt_string(archive_size as f64))
            );
            body.push_str("  </tr>\n");
        }
        body.push_str("</table>\n");
    }

    let template_text = match html_template_filepath {
        Some(path) if !path.as_os_str().is_empty() => match fs::read_to_string(path) {
            Ok(s) => s,
            Err(err) => {
                msglog.fatal_error(format!("HTML template failed to read: {err}"));
                return false;
            }
        },
        _ => DEFAULT_HTML_TEMPLATE.to_string(),
    };

    let date_str = Timestamp::now().strftime("%Y-%m-%d, %H:%M").to_string();
    let rendered = template_text
        .replace("${body}", &body)
        .replace("${date}", &html_escape(&date_str));

    let html_path = repo_dir.join("index.html");
    if let Err(err) = fs::write(&html_path, rendered) {
        msglog.fatal_error(format!("HTML failed to write: {err}"));
        return false;
    }

    true
}

/// 1:1 port of `size_as_fmt_string(num, precision=1)`.
#[must_use]
fn size_as_fmt_string(mut num: f64) -> String {
    for unit in ["B", "KB", "MB", "GB", "TB", "PB", "EB", "ZB"] {
        if num.abs() < 1024.0 {
            return format!("{num:3.1}{unit}");
        }
        num /= 1024.0;
    }
    format!("{num:.1}YB")
}

#[must_use]
fn capwords(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => {
                    let mut out = first.to_uppercase().to_string();
                    out.push_str(&chars.as_str().to_lowercase());
                    out
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[must_use]
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

/// Percent-encode a single archive filename matching Python's `urllib.request.pathname2url`.
#[must_use]
fn url_encode_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for &b in name.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Percent-encode a query value matching Python's `urllib.parse.urlencode` (`quote_plus`).
#[must_use]
fn form_url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        if b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}
