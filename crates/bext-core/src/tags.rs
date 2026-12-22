use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Official Blender extension tags for `add-on` extensions.
/// Source of truth: `blender/scripts/modules/_bpy_internal/extensions/tags.py`.
pub const BUILTIN_ADDON_TAGS: &[&str] = &[
    "3D View",
    "Add Curve",
    "Add Mesh",
    "All",
    "Animation",
    "Bake",
    "Camera",
    "Compositing",
    "Development",
    "Game Engine",
    "Geometry Nodes",
    "Grease Pencil",
    "Import-Export",
    "Lighting",
    "Material",
    "Mesh",
    "Modeling",
    "Node",
    "Object",
    "Paint",
    "Physics",
    "Pipeline",
    "Render",
    "Rigging",
    "Scene",
    "Sculpt",
    "Sequencer",
    "System",
    "Text Editor",
    "Tracking",
    "UV",
    "User Interface",
];

/// Official Blender extension tags for `theme` extensions.
/// Source of truth: `blender/scripts/modules/_bpy_internal/extensions/tags.py`.
pub const BUILTIN_THEME_TAGS: &[&str] = &[
    "Accessibility",
    "Colorful",
    "Dark",
    "High Contrast",
    "Inspired By",
    "Light",
    "Print",
];

/// Controls how `tags` in `blender_manifest.toml` are validated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ValidTagsSource {
    /// Enforce Blender's built-in official tags (default when running `blender --command extension`).
    #[default]
    Builtin,
    /// Disable tag validation (`--valid-tags=""`).
    Disabled,
    /// Load custom valid tags from a `.json` or `.py` file (`--valid-tags=<path>`).
    File(PathBuf),
}

impl ValidTagsSource {
    /// Parse a CLI `--valid-tags` option:
    /// - `None` -> [`Self::Builtin`]
    /// - `Some("")` -> [`Self::Disabled`]
    /// - `Some(path)` -> [`Self::File`]
    #[must_use]
    pub fn from_cli_opt(opt: Option<String>) -> Self {
        match opt {
            None => Self::Builtin,
            Some(s) if s.is_empty() => Self::Disabled,
            Some(s) => Self::File(PathBuf::from(s)),
        }
    }
}

/// Resolved map of extension type (`"add-on"`, `"theme"`) -> allowed tag names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidTagsMap {
    map: BTreeMap<String, BTreeSet<String>>,
}

impl ValidTagsMap {
    /// Return Blender's built-in official tag sets.
    #[must_use]
    pub fn builtin() -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "add-on".to_string(),
            BUILTIN_ADDON_TAGS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        );
        map.insert(
            "theme".to_string(),
            BUILTIN_THEME_TAGS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        );
        Self { map }
    }

    /// Load valid tags from a `.json` or `.py` file, matching `pkg_manifest_tags_load_valid_map`.
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let is_py = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("py"));
        if is_py {
            Self::load_from_python(path)
        } else {
            Self::load_from_json(path)
        }
    }

    fn load_from_json(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("JSON evaluation error ({e})"))?;
        let data: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("JSON evaluation error ({e})"))?;

        let Some(obj) = data.as_object() else {
            return Err(format!(
                "JSON must contain a dict not a {}",
                json_type_name(&data)
            ));
        };

        let mut map = BTreeMap::new();
        for key in ["add-on", "theme"] {
            let Some(val) = obj.get(key) else {
                return Err(format!("missing key \"{key}\""));
            };
            let Some(arr) = val.as_array() else {
                return Err(format!(
                    "key \"{key}\" must be a list, not a {}",
                    json_type_name(val)
                ));
            };
            let mut tags = BTreeSet::new();
            for item in arr {
                let Some(tag) = item.as_str() else {
                    return Err(format!(
                        "key \"{key}\" must contain strings, found a {}",
                        json_type_name(item)
                    ));
                };
                tags.insert(tag.to_string());
            }
            map.insert(key.to_string(), tags);
        }

        Ok(Self { map })
    }

    /// Parse Blender's Python `tags.py` format (`addons = { ... }`, `themes = { ... }`)
    /// without invoking a Python interpreter.
    fn load_from_python(path: &Path) -> Result<Self, String> {
        let text =
            fs::read_to_string(path).map_err(|e| format!("Python evaluation error ({e})"))?;
        let mut map = BTreeMap::new();
        for (py_key, ext_type) in [("addons", "add-on"), ("themes", "theme")] {
            let tags = parse_python_string_set(&text, py_key)?;
            map.insert(ext_type.to_string(), tags);
        }
        Ok(Self { map })
    }

    /// Validate all tags for `manifest_type`, matching `pkg_manifest_tags_valid_or_error`.
    pub fn validate(&self, manifest_type: &str, manifest_tags: &[String]) -> Result<(), String> {
        let Some(valid_tags) = self.map.get(manifest_type) else {
            return Err(format!("unknown extension type \"{manifest_type}\""));
        };
        for tag in manifest_tags {
            if !valid_tags.contains(tag) {
                let mut sorted: Vec<&str> = valid_tags.iter().map(String::as_str).collect();
                sorted.sort_unstable();
                return Err(format!(
                    "found invalid tag \"{tag}\" not found in:\n({})",
                    sorted.join(", ")
                ));
            }
        }
        Ok(())
    }
}

fn json_type_name(val: &serde_json::Value) -> &'static str {
    match val {
        serde_json::Value::Null => "<class 'NoneType'>",
        serde_json::Value::Bool(_) => "<class 'bool'>",
        serde_json::Value::Number(_) => "<class 'int'>",
        serde_json::Value::String(_) => "<class 'str'>",
        serde_json::Value::Array(_) => "<class 'list'>",
        serde_json::Value::Object(_) => "<class 'dict'>",
    }
}

fn parse_python_string_set(source: &str, var_name: &str) -> Result<BTreeSet<String>, String> {
    // Strip comments outside string literals and find `<var_name> = { ... }`.
    let bytes = source.as_bytes();
    let mut pos = 0usize;
    let mut found_brace: Option<usize> = None;

    while pos < bytes.len() {
        // Skip leading whitespace on line.
        let line_start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let line = &source[line_start..pos];
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix(var_name) {
            let after_name = rest.trim_start();
            if let Some(after_eq) = after_name.strip_prefix('=') {
                let after_eq_trim = after_eq.trim_start();
                if after_eq_trim.starts_with('{') {
                    let offset_in_line = line.len() - after_eq_trim.len();
                    found_brace = Some(line_start + offset_in_line + 1);
                    break;
                }
                return Err(format!("key \"{var_name}\" must be a set"));
            }
        }
        if pos < bytes.len() {
            pos += 1;
        }
    }

    let Some(mut i) = found_brace else {
        return Err(format!("missing key \"{var_name}\""));
    };

    let mut result = BTreeSet::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || b == b',' {
            i += 1;
            continue;
        }
        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'}' {
            return Ok(result);
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let cur = bytes[i];
                if cur == b'\\' && i + 1 < bytes.len() {
                    let next = bytes[i + 1];
                    match next {
                        b'n' => s.push('\n'),
                        b't' => s.push('\t'),
                        b'r' => s.push('\r'),
                        b'\\' => s.push('\\'),
                        b'"' => s.push('"'),
                        b'\'' => s.push('\''),
                        other => {
                            s.push('\\');
                            s.push(other as char);
                        }
                    }
                    i += 2;
                    continue;
                }
                if cur == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                // Decode UTF-8 char cleanly.
                let ch = source[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| "Python evaluation error (unexpected EOF)".to_string())?;
                s.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err("Python evaluation error (unterminated string literal)".to_string());
            }
            result.insert(s);
            continue;
        }
        return Err(format!(
            "key \"{var_name}\" must contain strings, found unexpected token at offset {i}"
        ));
    }

    Err(format!(
        "Python evaluation error (unclosed set for \"{var_name}\")"
    ))
}
