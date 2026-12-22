use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use crate::wheel::{WHEEL_FILENAME_SPEC, wheel_basename};

pub const PKG_EXT: &str = ".zip";
pub const PKG_MANIFEST_FILENAME_TOML: &str = "blender_manifest.toml";
pub const PKG_REPO_LIST_FILENAME: &str = "index.json";
pub const PKG_MANIFEST_TYPE_SUPPORTED: &[&str] = &["add-on", "theme"];
pub const TERSE_DESCRIPTION_MAX_LENGTH: usize = 64;

const VALID_PERMISSION_KEYS: &[&str] = &["files", "network", "clipboard", "camera", "microphone"];

/// Extension permissions field: modern TOML table or legacy beta string list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PkgPermissions {
    Table(BTreeMap<String, String>),
    LegacyList(Vec<String>),
}

/// Validated extension manifest matching Blender's `PkgManifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PkgManifest {
    pub schema_version: String,
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub version: String,
    #[serde(rename = "type")]
    pub ext_type: String,
    pub maintainer: String,
    pub license: Vec<String>,
    pub blender_version_min: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blender_version_max: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PkgPermissions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wheels: Option<Vec<String>>,
}

/// Validated `[build]` table matching Blender's `PkgManifest_Build`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgManifestBuild {
    pub paths: Option<Vec<String>>,
    pub paths_exclude_pattern: Option<Vec<String>>,
}

impl PkgManifestBuild {
    /// Default `[build]` configuration when `[build]` is absent from `blender_manifest.toml`.
    #[must_use]
    pub fn default_when_absent() -> Self {
        Self {
            paths: None,
            paths_exclude_pattern: Some(vec![
                "__pycache__/".to_string(),
                ".*".to_string(),
                "/*.zip".to_string(),
                "*.blend[1-9]".to_string(),
            ]),
        }
    }

    /// Parse and validate `[build]` table, returning all errors.
    /// 1:1 port of `PkgManifest_Build.from_dict_all_errors`.
    pub fn from_table_all_errors(
        table: &toml::map::Map<String, toml::Value>,
        extra_paths: &[String],
    ) -> Result<Self, Vec<String>> {
        let mut errors = Vec::new();

        let paths = match table.get("paths") {
            Some(val) if is_toml_truthy(val) => match val.as_array() {
                Some(arr) => {
                    let mut combined: Vec<toml::Value> = arr.clone();
                    for extra in extra_paths {
                        combined.push(toml::Value::String(extra.clone()));
                    }
                    if let Err(err) = validate_field_build_path_list(&combined) {
                        errors.push(err);
                        None
                    } else {
                        Some(
                            combined
                                .into_iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect(),
                        )
                    }
                }
                None => {
                    errors.push(format!(
                        "[build]: \"paths\" must be a list, not a {}",
                        toml_py_type_repr(val)
                    ));
                    None
                }
            },
            _ => None,
        };

        let paths_exclude_pattern = match table.get("paths_exclude_pattern") {
            Some(val) if is_toml_truthy(val) => match val.as_array() {
                Some(arr) => {
                    if let Err(err) = validate_field_any_list_of_non_empty_strings(arr) {
                        errors.push(err);
                        None
                    } else {
                        Some(
                            arr.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect(),
                        )
                    }
                }
                None => {
                    errors.push(format!(
                        "[build]: \"paths_exclude_pattern\" must be a list, not a {}",
                        toml_py_type_repr(val)
                    ));
                    None
                }
            },
            _ => None,
        };

        if paths.is_some() && paths_exclude_pattern.is_some() {
            errors.push(
                "[build]: declaring both \"paths\" and \"paths_exclude_pattern\" is not supported"
                    .to_string(),
            );
        }

        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(Self {
            paths,
            paths_exclude_pattern,
        })
    }
}

/// Server repository configuration (`blender_repo.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgServerRepoConfig {
    pub schema_version: String,
    pub blocklist: Vec<serde_json::Value>,
}

/// Parse and validate `blender_repo.toml`.
/// 1:1 port of `pkg_server_repo_config_from_toml_and_validate`.
pub fn parse_server_repo_config(filepath: &Path) -> Result<PkgServerRepoConfig, String> {
    let raw = fs::read_to_string(filepath).map_err(|e| e.to_string())?;
    let table: toml::map::Map<String, toml::Value> =
        toml::from_str(&raw).map_err(|e| e.to_string())?;

    let schema_version = match table.get("schema_version") {
        Some(toml::Value::String(s)) if !s.is_empty() => s.clone(),
        _ => return Err("missing \"schema_version\" field".to_string()),
    };

    let blocklist_val = match table.get("blocklist") {
        Some(toml::Value::Array(arr)) if !arr.is_empty() => arr,
        _ => return Err("missing \"blocklist\" field".to_string()),
    };

    let mut blocklist = Vec::with_capacity(blocklist_val.len());
    for item in blocklist_val {
        let Some(item_table) = item.as_table() else {
            return Err(format!(
                "blocklist contains non dictionary item, found ({})",
                toml_py_type_repr(item)
            ));
        };
        match item_table.get("id") {
            Some(toml::Value::String(_)) => {}
            other => {
                return Err(format!(
                    "blocklist items must have a string typed \"id\" entry, found {}",
                    other.map_or("<class 'NoneType'>", toml_py_type_repr)
                ));
            }
        }
        match item_table.get("reason") {
            Some(toml::Value::String(_)) => {}
            other => {
                return Err(format!(
                    "blocklist items must have a string typed \"reason\" entry, found {}",
                    other.map_or("<class 'NoneType'>", toml_py_type_repr)
                ));
            }
        }
        let json_item = toml_to_json_value(item);
        blocklist.push(json_item);
    }

    Ok(PkgServerRepoConfig {
        schema_version,
        blocklist,
    })
}

fn semver_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Compile-time constant valid regex mirroring `RE_MANIFEST_SEMVER` in `blender_ext.py`.
        match Regex::new(
            r"^(?P<major>0|[1-9]\d*)\.(?P<minor>0|[1-9]\d*)\.(?P<patch>0|[1-9]\d*)(?:-(?P<prerelease>(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?(?:\+(?P<buildmetadata>[0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$",
        ) {
            Ok(re) => re,
            Err(_) => unreachable!("static semver regex is valid"),
        }
    })
}

#[must_use]
fn has_control_chars(value: &str) -> bool {
    value.chars().any(|c| {
        let code = c as u32;
        code <= 0x1f || (0x7f..=0x9f).contains(&code)
    })
}

/// Check if a string is a valid Python 3 identifier (XID_Start / XID_Continue + `_`).
#[must_use]
fn is_python_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || unicode_ident::is_xid_start(first)) {
        return false;
    }
    chars.all(unicode_ident::is_xid_continue)
}

/// 1:1 port of `pkg_idname_is_valid_or_error`.
pub fn validate_idname(value: &str) -> Result<(), String> {
    if !is_python_identifier(value) {
        return Err("Not a valid Python identifier".to_string());
    }
    if value.contains("__") {
        return Err("Only single separators are supported".to_string());
    }
    if value.starts_with('_') {
        return Err("Names must not start with a \"_\"".to_string());
    }
    if value.ends_with('_') {
        return Err("Names must not end with a \"_\"".to_string());
    }
    Ok(())
}

/// 1:1 port of `pkg_manifest_validate_field_any_non_empty_string_stripped_no_control_chars`.
fn validate_stripped_no_control_chars(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("a non-empty string expected".to_string());
    }
    if value != trimmed {
        return Err("text without leading/trailing white space expected".to_string());
    }
    if has_control_chars(value) {
        return Err("text without any control characters expected".to_string());
    }
    Ok(())
}

/// 1:1 port of `pkg_manifest_validate_terse_description_or_error`.
pub fn validate_terse_description(value: &str) -> Result<(), String> {
    let char_len = value.chars().count();
    if char_len > TERSE_DESCRIPTION_MAX_LENGTH {
        return Err(format!(
            "a value no longer than {TERSE_DESCRIPTION_MAX_LENGTH} characters expected, found {char_len}"
        ));
    }
    validate_stripped_no_control_chars(value)?;

    let Some(last) = value.chars().last() else {
        return Err("a non-empty string expected".to_string());
    };
    if last.is_alphanumeric() || matches!(last, ')' | ']' | '}') {
        Ok(())
    } else {
        Err("alphanumeric suffix expected, the string must not end with punctuation".to_string())
    }
}

fn validate_field_any_list_of_non_empty_strings(arr: &[toml::Value]) -> Result<(), String> {
    for (i, item) in arr.iter().enumerate() {
        let Some(s) = item.as_str() else {
            return Err(format!(
                "at index {i} must be a string not a {}",
                toml_py_type_repr(item)
            ));
        };
        if s.trim().is_empty() {
            return Err(format!("at index {i} must be a non-empty string"));
        }
    }
    Ok(())
}

fn validate_field_any_non_empty_list_of_non_empty_strings(
    arr: &[toml::Value],
) -> Result<(), String> {
    if arr.is_empty() {
        return Err("list may not be empty".to_string());
    }
    validate_field_any_list_of_non_empty_strings(arr)
}

fn validate_semver(value: &str) -> Result<(), String> {
    if !semver_regex().is_match(value) {
        return Err(format!("to be a semantic-version, found '{value}'"));
    }
    Ok(())
}

fn validate_version_primitive(value: &str) -> Result<(), String> {
    for part in value.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!(
                "must be numbers separated by single \".\" characters, found \"{value}\""
            ));
        }
    }
    Ok(())
}

fn validate_blender_version(value: &str, strict: bool) -> Result<(), String> {
    validate_version_primitive(value)?;
    if strict && value.matches('.').count() != 2 {
        return Err(format!(
            "expected 3 numbers separated by \".\", found \"{value}\""
        ));
    }
    Ok(())
}

fn validate_copyright(arr: &[toml::Value], strict: bool) -> Result<(), String> {
    if !strict {
        return validate_field_any_list_of_non_empty_strings(arr);
    }

    for (i, item) in arr.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(format!(
                "at index {i} must be a string not a {}",
                toml_py_type_repr(item)
            ));
        };
        let (year, name) = match text.split_once(' ') {
            Some((y, n)) => (y, n),
            None => (text, ""),
        };
        let year_valid = match year.split_once('-') {
            Some((a, b)) => {
                !a.is_empty()
                    && !b.is_empty()
                    && a.chars().all(|c| c.is_ascii_digit())
                    && b.chars().all(|c| c.is_ascii_digit())
            }
            None => !year.is_empty() && year.chars().all(|c| c.is_ascii_digit()),
        };
        if !year_valid {
            return Err(format!(
                "at index {i} must be a number or two numbers separated by \"-\""
            ));
        }
        if name.trim().is_empty() {
            return Err(format!("at index {i} copyright name must be non-empty"));
        }
    }

    Ok(())
}

fn validate_permissions(val: &toml::Value, strict: bool) -> Result<PkgPermissions, String> {
    if strict {
        let Some(table) = val.as_table() else {
            return Err(format!(
                "permissions must be a table of strings, not a {}",
                toml_py_type_repr(val)
            ));
        };
        let mut map = BTreeMap::new();
        for (k, v) in table {
            if !VALID_PERMISSION_KEYS.contains(&k.as_str()) {
                return Err(format!(
                    "key \"{k}\" must be one of {:?}",
                    VALID_PERMISSION_KEYS
                ));
            }
            let Some(s) = v.as_str() else {
                return Err(format!(
                    "value of \"{k}\" must be a string not a {}",
                    toml_py_type_repr(v)
                ));
            };
            if let Err(err) = validate_terse_description(s) {
                return Err(format!("value of \"{k}\": {err}"));
            }
            map.insert(k.clone(), s.to_string());
        }
        Ok(PkgPermissions::Table(map))
    } else if let Some(table) = val.as_table() {
        let mut map = BTreeMap::new();
        for (k, v) in table {
            let Some(s) = v.as_str() else {
                return Err(format!(
                    "value of \"{k}\" must be a string not a {}",
                    toml_py_type_repr(v)
                ));
            };
            map.insert(k.clone(), s.to_string());
        }
        Ok(PkgPermissions::Table(map))
    } else if let Some(arr) = val.as_array() {
        let mut list = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let Some(s) = item.as_str() else {
                return Err(format!(
                    "Expected item at index {i} to be a string not a {}",
                    toml_py_type_repr(item)
                ));
            };
            list.push(s.to_string());
        }
        Ok(PkgPermissions::LegacyList(list))
    } else {
        Err(format!(
            "\"permissions\" must be a [dict, list], not a {}",
            toml_py_type_name(val)
        ))
    }
}

fn validate_wheels(arr: &[toml::Value]) -> Result<(), String> {
    validate_field_any_list_of_non_empty_strings(arr)?;
    for item in arr {
        let Some(wheel) = item.as_str() else {
            continue;
        };
        if wheel.contains('"') {
            return Err(format!(
                "wheel paths must not contain quotes, found '{wheel}'"
            ));
        }
        if wheel.contains('\\') {
            return Err(format!(
                "wheel paths must use forward slashes, found '{wheel}'"
            ));
        }
        if let Err(err) = validate_stripped_no_control_chars(wheel) {
            return Err(format!("wheel path error: {err}, found '{wheel}'"));
        }
        let filename = wheel_basename(wheel);
        if !filename.to_ascii_lowercase().ends_with(".whl") {
            return Err(format!(
                "wheel paths must end with \".whl\", found '{wheel}'"
            ));
        }
        let split_len = filename.split('-').count();
        if !(5..=6).contains(&split_len) {
            return Err(format!(
                "wheel filename must follow the spec \"{WHEEL_FILENAME_SPEC}\", found '{filename}'"
            ));
        }
    }
    Ok(())
}

/// Normalize a relative forward-slash path like Python's `os.path.normpath`.
#[must_use]
pub fn normpath_posix(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut stack: Vec<&str> = Vec::new();
    let is_abs = normalized.starts_with('/');
    for comp in normalized.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if let Some(&last) = stack.last()
                    && last != ".."
                {
                    stack.pop();
                } else if !is_abs {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        if is_abs {
            "/".to_string()
        } else {
            ".".to_string()
        }
    } else if is_abs {
        format!("/{}", stack.join("/"))
    } else {
        stack.join("/")
    }
}

/// 1:1 port of `pkg_manifest_validate_field_build_path_list`.
fn validate_field_build_path_list(arr: &[toml::Value]) -> Result<(), String> {
    let mut seen_lower = HashSet::new();

    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(format!(
                "Expected \"paths\" to be a list of strings, found \"{}\"",
                toml_py_type_repr(item)
            ));
        };
        if s.is_empty() {
            return Err("Expected \"paths\" items to be a non-empty string".to_string());
        }
        if s.contains('\\') {
            return Err(format!(
                "Expected \"paths\" items to use \"/\" slashes, found: \"{s}\""
            ));
        }
        if s.contains('\n') {
            return Err(format!(
                "Expected \"paths\" items to contain single lines, found: \"{s}\""
            ));
        }
        if s.starts_with('/') {
            return Err(format!("Expected \"paths\" to be relative, found: \"{s}\""));
        }

        let norm = normpath_posix(s);
        if norm == ".." || norm.starts_with("../") {
            return Err(format!(
                "Expected \"paths\" items to reference paths within a directory, found: \"{s}\""
            ));
        }

        let lower = norm.to_ascii_lowercase();
        if !seen_lower.insert(lower) {
            return Err(format!(
                "Expected \"paths\" to contain unique paths, duplicate found: \"{s}\""
            ));
        }

        if norm == PKG_MANIFEST_FILENAME_TOML {
            return Err(format!(
                "Expected \"paths\" not to contain the manifest, found: \"{s}\""
            ));
        }
    }

    Ok(())
}

/// Swap in `platforms` and `wheels` from `[build.generated]` when reading a built package.
/// 1:1 port of `pkg_manifest_dict_apply_build_generated_table`.
pub fn apply_build_generated_table(table: &mut toml::map::Map<String, toml::Value>) {
    let generated = table
        .get("build")
        .and_then(toml::Value::as_table)
        .and_then(|b| b.get("generated"))
        .and_then(toml::Value::as_table)
        .cloned();

    let Some(gen_table) = generated else {
        return;
    };

    if let Some(platforms) = gen_table.get("platforms") {
        table.insert("platforms".to_string(), platforms.clone());
    }
    if let Some(wheels) = gen_table.get("wheels") {
        table.insert("wheels".to_string(), wheels.clone());
    }
}

/// Validate a parsed TOML manifest table and construct [`PkgManifest`].
/// 1:1 port of `pkg_manifest_from_dict_and_validate_impl`.
pub fn manifest_from_table_and_validate(
    data: &toml::map::Map<String, toml::Value>,
    strict: bool,
    all_errors: bool,
) -> Result<PkgManifest, Vec<String>> {
    let mut errors: Vec<String> = Vec::new();

    macro_rules! push_err {
        ($msg:expr) => {{
            errors.push($msg);
            if !all_errors {
                return Err(errors);
            }
        }};
    }

    let id = match validate_req_str(data, "id", validate_idname) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };
    let schema_version = match validate_req_str(data, "schema_version", validate_semver) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };
    let name = match validate_req_str(data, "name", validate_stripped_no_control_chars) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };
    let tagline = match validate_req_str(data, "tagline", |s| {
        if strict {
            validate_terse_description(s)
        } else if s.trim().is_empty() {
            Err("A non-empty string expected".to_string())
        } else {
            Ok(())
        }
    }) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };
    let version = match validate_req_str(data, "version", validate_semver) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };
    let ext_type = match validate_req_str(data, "type", |s| {
        if PKG_MANIFEST_TYPE_SUPPORTED.contains(&s) {
            Ok(())
        } else {
            Err(format!(
                "Expected to be one of [{}], found '{s}'",
                PKG_MANIFEST_TYPE_SUPPORTED.join(", ")
            ))
        }
    }) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };
    let maintainer = match validate_req_str(data, "maintainer", validate_stripped_no_control_chars)
    {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };

    let license = match data.get("license") {
        None => {
            push_err!("missing \"license\"".to_string());
            None
        }
        Some(toml::Value::Array(arr)) => {
            match validate_field_any_non_empty_list_of_non_empty_strings(arr) {
                Ok(()) => Some(
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect(),
                ),
                Err(e) => {
                    push_err!(format!("key \"license\" invalid: {e}"));
                    None
                }
            }
        }
        Some(other) => {
            push_err!(format!(
                "\"license\" must be a list, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let blender_version_min = match validate_req_str(data, "blender_version_min", |s| {
        validate_blender_version(s, strict)
    }) {
        Ok(v) => Some(v),
        Err(e) => {
            push_err!(e);
            None
        }
    };

    // Optional fields
    let blender_version_max = match data.get("blender_version_max") {
        None => None,
        Some(toml::Value::String(s)) => {
            if !s.is_empty()
                && let Err(e) = validate_blender_version(s, strict)
            {
                push_err!(format!("key \"blender_version_max\" invalid: {e}"));
            }
            Some(s.clone())
        }
        Some(other) => {
            push_err!(format!(
                "\"blender_version_max\" must be a str, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let website = match data.get("website") {
        None => None,
        Some(toml::Value::String(s)) => match validate_stripped_no_control_chars(s) {
            Ok(()) => Some(s.clone()),
            Err(e) => {
                push_err!(format!("key \"website\" invalid: {e}"));
                None
            }
        },
        Some(other) => {
            push_err!(format!(
                "\"website\" must be a str, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let copyright = match data.get("copyright") {
        None => None,
        Some(toml::Value::Array(arr)) => match validate_copyright(arr, strict) {
            Ok(()) => Some(
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
            ),
            Err(e) => {
                push_err!(format!("key \"copyright\" invalid: {e}"));
                None
            }
        },
        Some(other) => {
            push_err!(format!(
                "\"copyright\" must be a list, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let permissions = match data.get("permissions") {
        None => None,
        Some(val @ (toml::Value::Table(_) | toml::Value::Array(_))) => {
            match validate_permissions(val, strict) {
                Ok(p) => Some(p),
                Err(e) => {
                    push_err!(format!("key \"permissions\" invalid: {e}"));
                    None
                }
            }
        }
        Some(other) => {
            push_err!(format!(
                "\"permissions\" must be a [dict, list], not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let tags = match data.get("tags") {
        None => None,
        Some(toml::Value::Array(arr)) => {
            match validate_field_any_non_empty_list_of_non_empty_strings(arr) {
                Ok(()) => Some(
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect(),
                ),
                Err(e) => {
                    push_err!(format!("key \"tags\" invalid: {e}"));
                    None
                }
            }
        }
        Some(other) => {
            push_err!(format!(
                "\"tags\" must be a list, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let platforms = match data.get("platforms") {
        None => None,
        Some(toml::Value::Array(arr)) => {
            match validate_field_any_non_empty_list_of_non_empty_strings(arr) {
                Ok(()) => Some(
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect(),
                ),
                Err(e) => {
                    push_err!(format!("key \"platforms\" invalid: {e}"));
                    None
                }
            }
        }
        Some(other) => {
            push_err!(format!(
                "\"platforms\" must be a list, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    let wheels = match data.get("wheels") {
        None => None,
        Some(toml::Value::Array(arr)) => match validate_wheels(arr) {
            Ok(()) => Some(
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
            ),
            Err(e) => {
                push_err!(format!("key \"wheels\" invalid: {e}"));
                None
            }
        },
        Some(other) => {
            push_err!(format!(
                "\"wheels\" must be a list, not a {}",
                toml_py_type_name(other)
            ));
            None
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(PkgManifest {
        schema_version: schema_version.unwrap_or_default(),
        id: id.unwrap_or_default(),
        name: name.unwrap_or_default(),
        tagline: tagline.unwrap_or_default(),
        version: version.unwrap_or_default(),
        ext_type: ext_type.unwrap_or_default(),
        maintainer: maintainer.unwrap_or_default(),
        license: license.unwrap_or_default(),
        blender_version_min: blender_version_min.unwrap_or_default(),
        blender_version_max,
        website,
        copyright,
        permissions,
        tags,
        platforms,
        wheels,
    })
}

/// Parse a `blender_manifest.toml` file from disk and validate all errors.
pub fn manifest_from_toml_path(filepath: &Path, strict: bool) -> Result<PkgManifest, Vec<String>> {
    let raw = fs::read_to_string(filepath).map_err(|e| vec![e.to_string()])?;
    let table: toml::map::Map<String, toml::Value> =
        toml::from_str(&raw).map_err(|e| vec![e.to_string()])?;
    manifest_from_table_and_validate(&table, strict, true)
}

/// Detect the single root or top-level subdirectory containing `blender_manifest.toml` in a ZIP.
/// 1:1 port of `pkg_zipfile_detect_subdir_or_none`.
#[must_use]
pub fn detect_zip_subdir<R: Read + std::io::Seek>(archive: &zip::ZipArchive<R>) -> Option<String> {
    if archive.index_for_name(PKG_MANIFEST_FILENAME_TOML).is_some() {
        return Some(String::new());
    }

    let test_suffix = format!("/{PKG_MANIFEST_FILENAME_TOML}");
    let mut base_dir: Option<String> = None;

    for name in archive.file_names() {
        if name.starts_with('.') {
            continue;
        }
        if !name.ends_with(&test_suffix) {
            continue;
        }
        // Only allow a single top-level directory (`subdir/blender_manifest.toml`), matching
        // `filename.find("/", len(filename) - len(test_suffix)) == -1`?
        // Wait: in `blender_ext.py` line 842, if `filename = "a/b/blender_manifest.toml"`,
        // `len(filename) - len(test_suffix)` is the index of the second `/`, so `find` finds it;
        // whereas for `"a/blender_manifest.toml"` `find` also finds the first `/`!
        // Specifically `filename.find("/", len(filename) - len(test_suffix))` is NEVER -1 when
        // `filename.endswith("/blender_manifest.toml")` because `test_suffix[0] == '/'`.
        // Matching Blender's exact check:
        let prefix = &name[..name.len() - PKG_MANIFEST_FILENAME_TOML.len()];
        if base_dir.is_some() {
            return None;
        }
        base_dir = Some(prefix.to_string());
    }

    base_dir
}

/// Read and validate `blender_manifest.toml` from an open ZIP archive (applying `[build.generated]`).
/// 1:1 port of `pkg_manifest_from_zipfile_and_validate_impl`.
pub fn manifest_from_zip_and_validate<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    archive_subdir: &str,
    strict: bool,
    all_errors: bool,
) -> Result<PkgManifest, Vec<String>> {
    let manifest_member = format!("{archive_subdir}{PKG_MANIFEST_FILENAME_TOML}");
    let mut entry = archive
        .by_name(&manifest_member)
        .map_err(|_| vec!["Archive does not contain a manifest".to_string()])?;

    let mut content = String::new();
    entry.read_to_string(&mut content).map_err(|e| {
        vec![format!(
            "Archive contains a manifest that could not be parsed {e}"
        )]
    })?;

    let mut table: toml::map::Map<String, toml::Value> = toml::from_str(&content).map_err(|e| {
        vec![format!(
            "Archive contains a manifest that could not be parsed {e}"
        )]
    })?;

    apply_build_generated_table(&mut table);
    manifest_from_table_and_validate(&table, strict, all_errors)
}

/// Encode a string literal for TOML output identically to `toml_repr_string` in `blender_ext.py`.
#[must_use]
pub fn toml_repr_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.' | ' ') {
            out.push(c);
        } else {
            let scalar = c as u32;
            if scalar <= 0xffff {
                out.push_str(&format!("\\u{scalar:04x}"));
            } else {
                out.push_str(&format!("\\U{scalar:08x}"));
            }
        }
    }
    out.push('"');
    out
}

/// Parse a Blender version string (`"4.2.0"`, `"4.2"`, `"4"`) into a `(major, minor, patch)` triple.
/// 1:1 port of `blender_version_parse_or_error`.
pub fn parse_blender_version_triple(version: &str) -> Result<(u32, u32, u32), String> {
    let parts: Result<Vec<u32>, _> = version.split('.').map(str::parse::<u32>).collect();
    let parts = parts.map_err(|e| format!("unable to parse Blender version: {version}, {e}"))?;
    if parts.is_empty() {
        return Err(format!("unable to parse empty Blender version: {version}"));
    }
    let major = parts[0];
    let minor = parts.get(1).copied().unwrap_or(0);
    let patch = parts.get(2).copied().unwrap_or(0);
    Ok((major, minor, patch))
}

fn is_toml_truthy(val: &toml::Value) -> bool {
    match val {
        toml::Value::String(s) => !s.is_empty(),
        toml::Value::Integer(n) => *n != 0,
        toml::Value::Float(f) => *f != 0.0,
        toml::Value::Boolean(b) => *b,
        toml::Value::Array(a) => !a.is_empty(),
        toml::Value::Table(t) => !t.is_empty(),
        toml::Value::Datetime(_) => true,
    }
}

fn toml_py_type_name(val: &toml::Value) -> &'static str {
    match val {
        toml::Value::String(_) => "str",
        toml::Value::Integer(_) => "int",
        toml::Value::Float(_) => "float",
        toml::Value::Boolean(_) => "bool",
        toml::Value::Datetime(_) => "datetime",
        toml::Value::Array(_) => "list",
        toml::Value::Table(_) => "dict",
    }
}

fn validate_req_str(
    data: &toml::map::Map<String, toml::Value>,
    key: &str,
    check: impl Fn(&str) -> Result<(), String>,
) -> Result<String, String> {
    match data.get(key) {
        None => Err(format!("missing \"{key}\"")),
        Some(toml::Value::String(s)) => match check(s) {
            Ok(()) => Ok(s.clone()),
            Err(e) => Err(format!("key \"{key}\" invalid: {e}")),
        },
        Some(other) => Err(format!(
            "\"{key}\" must be a str, not a {}",
            toml_py_type_name(other)
        )),
    }
}

fn toml_py_type_repr(val: &toml::Value) -> &'static str {
    match val {
        toml::Value::String(_) => "<class 'str'>",
        toml::Value::Integer(_) => "<class 'int'>",
        toml::Value::Float(_) => "<class 'float'>",
        toml::Value::Boolean(_) => "<class 'bool'>",
        toml::Value::Datetime(_) => "<class 'datetime'>",
        toml::Value::Array(_) => "<class 'list'>",
        toml::Value::Table(_) => "<class 'dict'>",
    }
}

fn toml_to_json_value(val: &toml::Value) -> serde_json::Value {
    match val {
        toml::Value::String(s) => serde_json::Value::String(s.clone()),
        toml::Value::Integer(n) => serde_json::Value::Number((*n).into()),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        toml::Value::Boolean(b) => serde_json::Value::Bool(*b),
        toml::Value::Datetime(dt) => serde_json::Value::String(dt.to_string()),
        toml::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(toml_to_json_value).collect())
        }
        toml::Value::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t {
                map.insert(k.clone(), toml_to_json_value(v));
            }
            serde_json::Value::Object(map)
        }
    }
}
