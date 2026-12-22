use std::fs::File;
use std::path::{Path, PathBuf};

use crate::manifest::{
    PKG_MANIFEST_FILENAME_TOML, PkgManifest, detect_zip_subdir, manifest_from_toml_path,
    manifest_from_zip_and_validate,
};
use crate::message::MessageLogger;
use crate::tags::{ValidTagsMap, ValidTagsSource};

/// Configuration for `bext validate`.
#[derive(Debug, Clone)]
pub struct ValidateOptions {
    pub source_path: PathBuf,
    pub valid_tags: ValidTagsSource,
}

/// Validate manifest tags against [`ValidTagsSource`].
/// 1:1 port of `subcmd_author._validate_tags`.
pub(crate) fn validate_manifest_tags(
    msglog: &mut MessageLogger<'_>,
    manifest: &PkgManifest,
    pkg_manifest_display_path: &str,
    valid_tags: &ValidTagsSource,
) -> bool {
    let Some(manifest_tags) = manifest.tags.as_deref() else {
        return true;
    };

    let tags_map = match valid_tags {
        ValidTagsSource::Disabled => return true,
        ValidTagsSource::Builtin => ValidTagsMap::builtin(),
        ValidTagsSource::File(path) => match ValidTagsMap::load_from_path(path) {
            Ok(map) => map,
            Err(err) => {
                msglog.fatal_error(format!(
                    "Error in TAGS \"{}\" loading tags: {err}",
                    path.display()
                ));
                return false;
            }
        },
    };

    if let Err(err) = tags_map.validate(&manifest.ext_type, manifest_tags) {
        msglog.fatal_error(format!(
            "Error in TOML \"{pkg_manifest_display_path}\" loading tags: {err}\n\
             Either correct the tag or disable validation using an empty tags argument --valid-tags=\"\", \
             see --help text for details."
        ));
        return false;
    }

    true
}

/// Validate either a source directory or a built `.zip` extension archive.
/// 1:1 port of `subcmd_author.validate`.
pub fn validate_package(msglog: &mut MessageLogger<'_>, options: &ValidateOptions) -> bool {
    if options.source_path.is_dir() {
        validate_directory(msglog, &options.source_path, &options.valid_tags)
    } else {
        validate_archive(msglog, &options.source_path, &options.valid_tags)
    }
}

fn validate_directory(
    msglog: &mut MessageLogger<'_>,
    pkg_source_dir: &Path,
    valid_tags: &ValidTagsSource,
) -> bool {
    let pkg_manifest_filepath = pkg_source_dir.join(PKG_MANIFEST_FILENAME_TOML);

    if !pkg_manifest_filepath.exists() {
        msglog.fatal_error(format!(
            "Error, file \"{}\" not found!",
            pkg_manifest_filepath.display()
        ));
        return false;
    }

    let manifest = match manifest_from_toml_path(&pkg_manifest_filepath, true) {
        Ok(m) => m,
        Err(errors) => {
            msglog.status(format!(
                "Error parsing TOML \"{}\"",
                pkg_manifest_filepath.display()
            ));
            for err in errors {
                msglog.status(err);
            }
            return false;
        }
    };

    if manifest.ext_type == "add-on" && !pkg_source_dir.join("__init__.py").exists() {
        msglog.status(format!(
            "Error, file missing from {}: \"__init__.py\"",
            manifest.ext_type
        ));
        return false;
    }

    let display_path = pkg_manifest_filepath.display().to_string();
    if !validate_manifest_tags(msglog, &manifest, &display_path, valid_tags) {
        return false;
    }

    msglog.status(format!(
        "Success parsing TOML in \"{}\"",
        pkg_source_dir.display()
    ));
    true
}

fn validate_archive(
    msglog: &mut MessageLogger<'_>,
    pkg_source_archive: &Path,
    valid_tags: &ValidTagsSource,
) -> bool {
    let file = match File::open(pkg_source_archive) {
        Ok(f) => f,
        Err(err) => {
            msglog.status(format!("Error extracting archive \"{err}\""));
            return false;
        }
    };

    let mut archive = match zip::ZipArchive::new(file) {
        Ok(z) => z,
        Err(err) => {
            msglog.status(format!("Error extracting archive \"{err}\""));
            return false;
        }
    };

    let Some(archive_subdir) = detect_zip_subdir(&archive) else {
        msglog.fatal_error(format!(
            "Error, archive has no manifest: \"{PKG_MANIFEST_FILENAME_TOML}\""
        ));
        return false;
    };

    let manifest = match manifest_from_zip_and_validate(&mut archive, &archive_subdir, true, true) {
        Ok(m) => m,
        Err(errors) => {
            msglog.fatal_error(format!(
                "Error parsing TOML in \"{}\"",
                pkg_source_archive.display()
            ));
            for err in errors {
                msglog.fatal_error(err);
            }
            return false;
        }
    };

    let manifest_in_zip = if archive_subdir.is_empty() {
        PKG_MANIFEST_FILENAME_TOML.to_string()
    } else {
        format!(
            "{}/{PKG_MANIFEST_FILENAME_TOML}",
            archive_subdir.trim_end_matches('/')
        )
    };
    if !validate_manifest_tags(msglog, &manifest, &manifest_in_zip, valid_tags) {
        return false;
    }

    if manifest.ext_type == "add-on" {
        let expected = format!("{archive_subdir}__init__.py");
        if archive.index_for_name(&expected).is_none() {
            msglog.fatal_error(format!(
                "Error, file missing from {}: \"{expected}\"",
                manifest.ext_type
            ));
            return false;
        }
    }

    msglog.status(format!(
        "Success parsing TOML in \"{}\"",
        pkg_source_archive.display()
    ));
    true
}
