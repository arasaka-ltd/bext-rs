use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::manifest::{
    PKG_EXT, PKG_MANIFEST_FILENAME_TOML, PkgManifestBuild, manifest_from_table_and_validate,
    normpath_posix, toml_repr_string,
};
use crate::message::MessageLogger;
use crate::pattern::PathPatternMatch;
use crate::tags::ValidTagsSource;
use crate::validate::validate_manifest_tags;
use crate::wheel::{blender_platform_compatible_with_wheel_filepath, filter_wheels_by_platform};

/// File extensions stored uncompressed (`ZIP_STORED`), matching `filepath_skip_compress`.
const SKIP_COMPRESS_EXTS: &[&str] = &[
    ".whl", ".bz2", ".gz", ".lz4", ".lzma", ".rar", ".xz", ".zip", ".zst", ".tbz2", ".tgz", ".txz",
    ".tzst",
];

/// Configuration for `bext build`.
#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub source_dir: PathBuf,
    pub output_dir: PathBuf,
    pub output_filepath: Option<PathBuf>,
    pub split_platforms: bool,
    pub valid_tags: ValidTagsSource,
    pub verbose: bool,
}

#[derive(Debug, Clone)]
struct BuildEntry {
    abs_path: PathBuf,
    rel_path: String,
    is_wheel: bool,
}

/// Return true when a file should be archived with `ZIP_STORED` instead of `DEFLATED`.
/// 1:1 port of `filepath_skip_compress`.
#[must_use]
pub fn filepath_skip_compress(filepath: &str) -> bool {
    let lower = filepath.to_ascii_lowercase();
    SKIP_COMPRESS_EXTS.iter().any(|ext| lower.ends_with(ext))
}

/// Normalize a manifest build path (strip redundant `//` and leading `./`).
/// 1:1 port of the normalization inside `build_paths_expand_iter`.
#[must_use]
fn normalize_declared_rel_path(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    s
}

fn expand_declared_entry(source_dir: &Path, raw_rel: &str, is_wheel: bool) -> BuildEntry {
    let rel_path = normalize_declared_rel_path(raw_rel);
    let mut abs_path = source_dir.to_path_buf();
    for comp in rel_path.trim_start_matches('/').split('/') {
        if !comp.is_empty() {
            abs_path.push(comp);
        }
    }
    BuildEntry {
        abs_path,
        rel_path,
        is_wheel,
    }
}

/// Build an extension package (or per-platform split packages).
/// 1:1 port of `subcmd_author.build`.
pub fn build_package(msglog: &mut MessageLogger<'_>, options: &BuildOptions) -> bool {
    if !options.source_dir.is_dir() {
        msglog.fatal_error(format!(
            "Missing local \"{}\"",
            options.source_dir.display()
        ));
        return false;
    }

    if options.output_dir != Path::new(".") && options.output_filepath.is_some() {
        msglog.fatal_error("Both output directory & output filepath set, set one or the other");
        return false;
    }

    let pkg_manifest_filepath = options.source_dir.join(PKG_MANIFEST_FILENAME_TOML);
    if !pkg_manifest_filepath.exists() {
        msglog.fatal_error(format!(
            "File \"{}\" not found!",
            pkg_manifest_filepath.display()
        ));
        return false;
    }

    let manifest_raw = match fs::read_to_string(&pkg_manifest_filepath) {
        Ok(s) => s,
        Err(err) => {
            msglog.fatal_error(format!(
                "Error parsing TOML \"{}\" {err}",
                pkg_manifest_filepath.display()
            ));
            return false;
        }
    };

    let manifest_table: toml::map::Map<String, toml::Value> = match toml::from_str(&manifest_raw) {
        Ok(t) => t,
        Err(err) => {
            msglog.fatal_error(format!(
                "Error parsing TOML \"{}\" {err}",
                pkg_manifest_filepath.display()
            ));
            return false;
        }
    };

    let manifest = match manifest_from_table_and_validate(&manifest_table, true, true) {
        Ok(m) => m,
        Err(errors) => {
            for err in errors {
                msglog.fatal_error(format!(
                    "Error parsing TOML \"{}\" {err}",
                    pkg_manifest_filepath.display()
                ));
            }
            return false;
        }
    };

    if options.split_platforms && manifest.platforms.as_ref().is_none_or(Vec::is_empty) {
        msglog.fatal_error(
            "Error in arguments \"--split-platforms\" with a manifest that does not declare \"platforms\"",
        );
        return false;
    }

    let manifest_display = pkg_manifest_filepath.display().to_string();
    if !validate_manifest_tags(msglog, &manifest, &manifest_display, &options.valid_tags) {
        return false;
    }

    let wheels: Vec<String> = manifest.wheels.clone().unwrap_or_default();

    let manifest_build = match manifest_table.get("build") {
        Some(build_val) => {
            let Some(build_table) = build_val.as_table() else {
                msglog.fatal_error(format!(
                    "Error parsing TOML \"{}\" [build] must be a table",
                    pkg_manifest_filepath.display()
                ));
                return false;
            };
            if build_table.contains_key("generated") {
                msglog.fatal_error(format!(
                    "Error in TOML \"{}\" contains reserved value: [build.generated]",
                    pkg_manifest_filepath.display()
                ));
                return false;
            }
            match PkgManifestBuild::from_table_all_errors(build_table, &wheels) {
                Ok(b) => b,
                Err(errors) => {
                    for err in errors {
                        msglog.fatal_error(format!(
                            "Error parsing TOML \"{}\" {err}",
                            pkg_manifest_filepath.display()
                        ));
                    }
                    return false;
                }
            }
        }
        None => PkgManifestBuild::default_when_absent(),
    };

    let pattern_matcher = match manifest_build.paths_exclude_pattern.as_deref() {
        Some(patterns) => match PathPatternMatch::new(patterns) {
            Ok(m) => Some(m),
            Err(err) => {
                msglog.fatal_error(format!("Error building path list \"{err}\""));
                return false;
            }
        },
        None => None,
    };

    let mut build_entries: Vec<BuildEntry> = Vec::new();

    if let Some(ref declared_paths) = manifest_build.paths {
        // Explicit `[build].paths` mode: manifest first, then user paths, then extra wheels.
        build_entries.push(expand_declared_entry(
            &options.source_dir,
            PKG_MANIFEST_FILENAME_TOML,
            false,
        ));
        let user_path_count = declared_paths.len().saturating_sub(wheels.len());
        for (idx, rel) in declared_paths.iter().enumerate() {
            let is_wheel = idx >= user_path_count;
            build_entries.push(expand_declared_entry(&options.source_dir, rel, is_wheel));
        }
    } else {
        // Scan mode: manifest + wheels first, then recursive directory scan excluding duplicates.
        build_entries.push(expand_declared_entry(
            &options.source_dir,
            PKG_MANIFEST_FILENAME_TOML,
            false,
        ));
        for w in &wheels {
            build_entries.push(expand_declared_entry(&options.source_dir, w, true));
        }

        let mut extra_canonical_lower: HashSet<String> = HashSet::new();
        extra_canonical_lower
            .insert(normpath_posix(PKG_MANIFEST_FILENAME_TOML).to_ascii_lowercase());
        for w in &wheels {
            extra_canonical_lower.insert(normpath_posix(w).to_ascii_lowercase());
        }

        if let Err(err) = scan_dir_recursive(
            &options.source_dir,
            &options.source_dir,
            pattern_matcher.as_ref(),
            &extra_canonical_lower,
            &mut build_entries,
        ) {
            msglog.fatal_error(format!("Error building path list \"{err}\""));
            return false;
        }
    }

    if manifest.ext_type == "add-on" {
        let has_init = build_entries
            .iter()
            .any(|e| e.rel_path.starts_with("__init__."));
        if !has_init {
            msglog.fatal_error(
                "Not a Python package: missing \"__init__.*\" file, typically \"__init__.py\"",
            );
            return false;
        }
    }

    let targets: Vec<Option<String>> = if options.split_platforms {
        manifest
            .platforms
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(Some)
            .collect()
    } else {
        vec![None]
    };

    let mut last_outfile: Option<PathBuf> = None;

    for target_platform in &targets {
        let filtered_entries: Vec<&BuildEntry> = build_entries
            .iter()
            .filter(|entry| match target_platform {
                Some(plat) if entry.is_wheel => {
                    blender_platform_compatible_with_wheel_filepath(plat, &entry.rel_path)
                }
                _ => true,
            })
            .collect();

        let (outfile, outfile_temp, pkg_filename) = compute_output_paths(
            options,
            &manifest.id,
            &manifest.version,
            target_platform.as_deref(),
        );

        if msglog.status(format!("building: {pkg_filename}")) {
            return false;
        }

        let write_ok = write_platform_archive(
            msglog,
            &outfile_temp,
            &filtered_entries,
            target_platform.as_deref(),
            &wheels,
            options.verbose,
        );
        if !write_ok {
            let _ = fs::remove_file(&outfile_temp);
            return false;
        }

        if outfile.exists()
            && let Err(err) = fs::remove_file(&outfile)
        {
            let _ = fs::remove_file(&outfile_temp);
            msglog.fatal_error(format!("Error replacing archive \"{err}\""));
            return false;
        }
        if let Err(err) = fs::rename(&outfile_temp, &outfile) {
            let _ = fs::remove_file(&outfile_temp);
            msglog.fatal_error(format!("Error creating archive \"{err}\""));
            return false;
        }

        last_outfile = Some(outfile);
    }

    if let Some(final_path) = last_outfile {
        let size = fs::metadata(&final_path).map_or(0, |m| m.len());
        msglog.status(format!("created: \"{}\", {size}", final_path.display()));
    }

    true
}

fn compute_output_paths(
    options: &BuildOptions,
    id: &str,
    version: &str,
    platform: Option<&str>,
) -> (PathBuf, PathBuf, String) {
    if let Some(ref out_fp) = options.output_filepath {
        let parent = out_fp.parent().unwrap_or_else(|| Path::new(""));
        let base_name = out_fp
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("extension.zip");

        let pkg_filename = if let Some(plat) = platform {
            let (stem, ext) = match base_name.rfind('.') {
                Some(dot) => (&base_name[..dot], &base_name[dot..]),
                None => (base_name, ""),
            };
            format!("{stem}-{}{ext}", plat.replace('-', "_"))
        } else {
            base_name.to_string()
        };

        let outfile = if parent.as_os_str().is_empty() {
            PathBuf::from(&pkg_filename)
        } else {
            parent.join(&pkg_filename)
        };
        let outfile_temp = if parent.as_os_str().is_empty() {
            PathBuf::from(format!(".{pkg_filename}"))
        } else {
            parent.join(format!(".{pkg_filename}"))
        };
        (outfile, outfile_temp, pkg_filename)
    } else {
        let pkg_filename = match platform {
            Some(plat) => format!("{id}-{version}-{}{PKG_EXT}", plat.replace('-', "_")),
            None => format!("{id}-{version}{PKG_EXT}"),
        };
        let outfile = options.output_dir.join(&pkg_filename);
        let outfile_temp = options.output_dir.join(format!(".{pkg_filename}"));
        (outfile, outfile_temp, pkg_filename)
    }
}

fn format_build_generated_footer(platform: &str, all_wheels: &[String]) -> Vec<u8> {
    let matched_wheels = filter_wheels_by_platform(all_wheels, platform);
    let wheels_toml = matched_wheels
        .iter()
        .map(|w| toml_repr_string(w))
        .collect::<Vec<_>>()
        .join(", ");

    let footer = format!(
        "\n\n# BEGIN GENERATED CONTENT.\n\
         # This must not be included in source manifests.\n\
         [build.generated]\n\
         platforms = [{}]\n\
         wheels = [{wheels_toml}]\n\
         # END GENERATED CONTENT.\n",
        toml_repr_string(platform)
    );
    footer.into_bytes()
}

fn write_platform_archive(
    msglog: &mut MessageLogger<'_>,
    outfile_temp: &Path,
    entries: &[&BuildEntry],
    platform: Option<&str>,
    all_wheels: &[String],
    verbose: bool,
) -> bool {
    let file = match File::create(outfile_temp) {
        Ok(f) => f,
        Err(err) => {
            msglog.fatal_error(format!("Error creating archive \"{err}\""));
            return false;
        }
    };

    let mut zip_writer = zip::ZipWriter::new(file);

    for entry in entries {
        let method = if filepath_skip_compress(&entry.rel_path) {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };

        let mut file_opts = SimpleFileOptions::default().compression_method(method);
        if method == CompressionMethod::Deflated {
            file_opts = file_opts.compression_level(Some(9));
        }

        let is_manifest_override =
            platform.is_some() && entry.rel_path == PKG_MANIFEST_FILENAME_TOML;

        let data = match fs::read(&entry.abs_path) {
            Ok(mut bytes) => {
                if let Some(plat) = platform
                    && is_manifest_override
                {
                    bytes.extend_from_slice(&format_build_generated_footer(plat, all_wheels));
                }
                bytes
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                msglog.fatal_error(format!(
                    "Error adding to archive, file not found: \"{}\"",
                    entry.rel_path
                ));
                return false;
            }
            Err(err) => {
                if is_manifest_override {
                    msglog.fatal_error(format!("Error overriding manifest \"{err}\""));
                } else {
                    msglog.fatal_error(format!("Error adding to archive \"{err}\""));
                }
                return false;
            }
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::metadata(&entry.abs_path) {
                file_opts = file_opts.unix_permissions(meta.permissions().mode() & 0o777);
            }
        }

        if let Err(err) = zip_writer.start_file(&entry.rel_path, file_opts) {
            msglog.fatal_error(format!("Error adding to archive \"{err}\""));
            return false;
        }
        if let Err(err) = zip_writer.write_all(&data) {
            msglog.fatal_error(format!("Error adding to archive \"{err}\""));
            return false;
        }

        if verbose {
            msglog.status(format!("add: {}", entry.rel_path));
        }
    }

    if let Err(err) = zip_writer.finish() {
        msglog.fatal_error(format!("Error creating archive \"{err}\""));
        return false;
    }

    !msglog.status("complete")
}

fn scan_dir_recursive(
    base_dir: &Path,
    cur_dir: &Path,
    pattern_matcher: Option<&PathPatternMatch>,
    extra_canonical_lower: &HashSet<String>,
    out: &mut Vec<BuildEntry>,
) -> Result<(), String> {
    let mut dir_entries: Vec<fs::DirEntry> = fs::read_dir(cur_dir)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    // Sort deterministically by filename for reproducible archives.
    dir_entries.sort_by_key(|e| e.file_name());

    for entry in dir_entries {
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_symlink() {
            continue;
        }

        let abs_path = entry.path();
        let rel_os = abs_path.strip_prefix(base_dir).map_err(|e| e.to_string())?;
        let rel_posix = rel_os
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");

        let is_dir = file_type.is_dir();

        let include = if let Some(matcher) = pattern_matcher {
            let test_str = if is_dir {
                format!("{rel_posix}/")
            } else {
                rel_posix.clone()
            };
            let mut keep = !matcher.test_path(&test_str);
            if keep && !is_dir && extra_canonical_lower.contains(&rel_posix.to_ascii_lowercase()) {
                keep = false;
            }
            keep
        } else {
            let basename = entry.file_name();
            let mut keep = !basename.to_string_lossy().starts_with('.');
            if keep
                && !is_dir
                && extra_canonical_lower.contains(&normpath_posix(&rel_posix).to_ascii_lowercase())
            {
                keep = false;
            }
            keep
        };

        if !include {
            continue;
        }

        if is_dir {
            scan_dir_recursive(
                base_dir,
                &abs_path,
                pattern_matcher,
                extra_canonical_lower,
                out,
            )?;
        } else if file_type.is_file() {
            out.push(BuildEntry {
                abs_path,
                rel_path: rel_posix,
                is_wheel: false,
            });
        }
    }

    Ok(())
}
