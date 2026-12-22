use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;

/// Standard 6 Blender extension platforms.
pub const SUPPORTED_BLENDER_PLATFORMS: &[&str] = &[
    "linux-x64",
    "linux-arm64",
    "windows-x64",
    "windows-arm64",
    "macos-x64",
    "macos-arm64",
];

/// Detect the Blender platform identifier for the current compile target.
#[must_use]
pub fn current_blender_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "x86_64") => Some("macos-x64"),
        ("macos", "aarch64") => Some("macos-arm64"),
        ("windows", "x86_64") => Some("windows-x64"),
        ("windows", "aarch64") => Some("windows-arm64"),
        _ => None,
    }
}

/// Normalize a Python distribution name per PEP 503 (`[-_.]+` -> `_`, lowercase).
#[must_use]
pub fn normalize_dist_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_sep = false;
    for ch in name.trim().chars() {
        if matches!(ch, '-' | '_' | '.') {
            if !prev_sep && !out.is_empty() {
                out.push('_');
            }
            prev_sep = true;
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

/// Extract the normalized distribution name from a PEP 427 wheel filename.
#[must_use]
pub fn wheel_dist_name(wheel_filepath: &str) -> Option<String> {
    let base = wheel_basename(wheel_filepath);
    let (dist, _) = base.split_once('-')?;
    if dist.is_empty() {
        return None;
    }
    Some(normalize_dist_name(dist))
}

/// Check whether a wheel filename is compatible with a target Python version string (e.g. `"3.11"`, `"3.13"`, `"3"`).
#[must_use]
pub fn wheel_compatible_with_python_version(wheel_filepath: &str, target_py: &str) -> bool {
    let base = wheel_basename(wheel_filepath);
    let Ok(versions) = python_versions_from_wheel(base) else {
        return false;
    };
    let mut parts = target_py.trim().split('.');
    let Some(major) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return false;
    };
    let minor = parts.next().and_then(|s| s.parse::<u32>().ok());
    versions.iter().any(|v| match (*v, minor) {
        (PythonVersion::Major(m), _) => m == major,
        (PythonVersion::MajorMinor(m, min), Some(t_min)) => m == major && min == t_min,
        (PythonVersion::MajorMinor(m, _), None) => m == major,
    })
}

/// PEP 427 binary distribution filename specification used by Blender error messages.
pub const WHEEL_FILENAME_SPEC: &str =
    "{distribution}-{version}(-{build tag})?-{python tag}-{abi tag}-{platform tag}.whl";

const PLATFORM_SYSTEM_REPLACE_FOR_WHEELS: &[(&str, &str)] = &[
    ("macosx", "macos"),
    ("manylinux", "linux"),
    ("musllinux", "linux"),
    ("win", "windows"),
];

const PLATFORM_MACHINE_REPLACE: &[(&str, &str)] = &[
    ("x86_64", "x64"),
    ("amd64", "x64"),
    ("aarch64", "arm64"),
    ("aarch32", "arm32"),
];

/// Python version extracted from wheel tags, ordered identically to Python tuples `(major,)` / `(major, minor)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PythonVersion {
    Major(u32),
    MajorMinor(u32, u32),
}

impl PythonVersion {
    #[must_use]
    pub const fn major(self) -> u32 {
        match self {
            Self::Major(m) | Self::MajorMinor(m, _) => m,
        }
    }

    #[must_use]
    pub const fn minor(self) -> Option<u32> {
        match self {
            Self::Major(_) => None,
            Self::MajorMinor(_, minor) => Some(minor),
        }
    }
}

impl Ord for PythonVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major()
            .cmp(&other.major())
            .then_with(|| self.minor().cmp(&other.minor()))
    }
}

impl PartialOrd for PythonVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PythonVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Major(m) => write!(f, "{m}"),
            Self::MajorMinor(m, minor) => write!(f, "{m}.{minor}"),
        }
    }
}

/// Extract basename from a wheel path that uses forward slashes (or platform slashes).
#[must_use]
pub fn wheel_basename(filepath: &str) -> &str {
    filepath.rsplit(['/', '\\']).next().unwrap_or(filepath)
}

/// Convert a Python wheel platform tag into Blender platform identifier(s).
/// 1:1 port of `blender_platforms_from_wheel_platform`.
#[must_use]
pub fn blender_platforms_from_wheel_platform(wheel_platform: &str) -> Vec<String> {
    let Some((raw_head, raw_tail)) = wheel_platform.split_once('_') else {
        return vec![wheel_platform.to_string()];
    };

    let mut head = raw_head;
    for &(wheel_src, blender_dst) in PLATFORM_SYSTEM_REPLACE_FOR_WHEELS {
        if head == wheel_src {
            head = blender_dst;
            break;
        }
        if let Some(rest) = head.strip_prefix(wheel_src)
            && !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_digit())
        {
            head = blender_dst;
            break;
        }
    }

    let mut matched_machine = None;
    for &(wheel_src, blender_dst) in PLATFORM_MACHINE_REPLACE {
        if raw_tail == wheel_src
            || raw_tail
                .strip_suffix(wheel_src)
                .is_some_and(|prefix| prefix.ends_with('_'))
        {
            matched_machine = Some(blender_dst);
            break;
        }
    }

    let tail = match matched_machine {
        Some(m) => m,
        None => raw_tail.rsplit_once('_').map_or(raw_tail, |(_, r)| r),
    };

    if head == "macos" && tail == "universal2" {
        vec!["macos-x64".to_string(), "macos-arm64".to_string()]
    } else {
        vec![format!("{head}-{tail}")]
    }
}

/// Check whether `platform` is compatible with a wheel's platform tag.
/// 1:1 port of `blender_platform_compatible_with_wheel_platform`.
#[must_use]
pub fn blender_platform_compatible_with_wheel_platform(
    platform: &str,
    wheel_platform: &str,
) -> bool {
    if wheel_platform == "any" {
        return true;
    }
    blender_platforms_from_wheel_platform(wheel_platform)
        .iter()
        .any(|p| p == platform)
}

/// Check whether `platform` is compatible with a wheel filepath.
/// 1:1 port of `blender_platform_compatible_with_wheel_platform_from_filepath`.
#[must_use]
pub fn blender_platform_compatible_with_wheel_filepath(
    platform: &str,
    wheel_filepath: &str,
) -> bool {
    let basename = wheel_basename(wheel_filepath);
    let stem = match basename.rfind('.') {
        Some(dot) => &basename[..dot],
        None => basename,
    };
    let parts: Vec<&str> = stem.split('-').collect();
    if parts.len() < 5 {
        return false;
    }
    let wheel_platform = parts[parts.len() - 1];
    blender_platform_compatible_with_wheel_platform(platform, wheel_platform)
}

/// Filter a list of manifest wheel paths to those compatible with `platform`.
/// 1:1 port of `paths_filter_wheels_by_platform`.
#[must_use]
pub fn filter_wheels_by_platform(wheels: &[String], platform: &str) -> Vec<String> {
    wheels
        .iter()
        .filter(|w| blender_platform_compatible_with_wheel_filepath(platform, w))
        .cloned()
        .collect()
}

/// Parse Python versions from a wheel's `python_tag` (e.g. `cp311`, `py2.py3`).
/// 1:1 port of `python_versions_from_wheel_python_tag`.
pub fn python_versions_from_wheel_python_tag(
    python_tag: &str,
) -> Result<BTreeSet<PythonVersion>, String> {
    let mut versions = BTreeSet::new();

    for tag in python_tag.split('.') {
        let letter_end = tag.bytes().take_while(u8::is_ascii_alphabetic).count();
        let digit_end = letter_end
            + tag.as_bytes()[letter_end..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();

        if letter_end == 0 || digit_end == letter_end {
            return Err(format!(
                "wheel filename version could not be extracted from: \"{tag}\""
            ));
        }

        let version_prefix = tag[..letter_end].to_ascii_lowercase();
        let version_number = &tag[letter_end..digit_end];

        if version_prefix == "py" || version_prefix == "cp" {
            let parsed = if version_number.len() > 1 {
                let major = version_number[..1].parse::<u32>().map_err(|_| {
                    format!("wheel filename version could not be extracted from: \"{tag}\"")
                })?;
                let minor = version_number[1..].parse::<u32>().map_err(|_| {
                    format!("wheel filename version could not be extracted from: \"{tag}\"")
                })?;
                PythonVersion::MajorMinor(major, minor)
            } else {
                let major = version_number.parse::<u32>().map_err(|_| {
                    format!("wheel filename version could not be extracted from: \"{tag}\"")
                })?;
                PythonVersion::Major(major)
            };
            versions.insert(parsed);
        } else {
            return Err(format!(
                "wheel filename version prefix not recognized, found \"{version_prefix}\" in \"{python_tag}\", expected a value in (cp, py)"
            ));
        }
    }

    Ok(versions)
}

/// Parse stable ABI versions from a wheel's `abi_tag` (e.g. `abi3` -> `Major(3)`).
/// 1:1 port of `python_versions_from_wheel_abi_tag(..., stable_only=True)`.
#[must_use]
pub fn python_versions_from_wheel_abi_tag_stable(abi_tag: &str) -> BTreeSet<PythonVersion> {
    let mut versions = BTreeSet::new();
    for tag in abi_tag.split('.') {
        if let Some(rest) = tag.strip_prefix("abi")
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && let Ok(major) = rest.parse::<u32>()
        {
            versions.insert(PythonVersion::Major(major));
        }
    }
    versions
}

/// Extract Python versions from a single wheel filename.
/// 1:1 port of `python_versions_from_wheel`.
pub fn python_versions_from_wheel(wheel_filename: &str) -> Result<BTreeSet<PythonVersion>, String> {
    let parts: Vec<&str> = wheel_filename.split('-').collect();
    if !(5..=6).contains(&parts.len()) {
        return Err(format!(
            "wheel filename must follow the spec \"{WHEEL_FILENAME_SPEC}\", found '{wheel_filename}'"
        ));
    }

    let python_tag = parts[parts.len() - 3];
    let abi_tag = parts[parts.len() - 2];

    let from_abi = python_versions_from_wheel_abi_tag_stable(abi_tag);
    if !from_abi.is_empty() {
        return Ok(from_abi);
    }

    python_versions_from_wheel_python_tag(python_tag)
}

/// Extract combined, normalized Python versions across all wheels in a package.
/// 1:1 port of `python_versions_from_wheels`.
pub fn python_versions_from_wheels(
    wheel_files: &[String],
) -> Result<BTreeSet<PythonVersion>, String> {
    let mut version_major_only = BTreeSet::new();
    let mut version_major_minor = BTreeSet::new();

    for filepath in wheel_files {
        let parsed = python_versions_from_wheel(wheel_basename(filepath))?;
        for v in parsed {
            if v.major() <= 2 {
                continue;
            }
            match v {
                PythonVersion::Major(_) => {
                    version_major_only.insert(v);
                }
                PythonVersion::MajorMinor(_, _) => {
                    version_major_minor.insert(v);
                }
            }
        }
    }

    // Exclude `(3,)` when `(3, 11)` is present.
    for v in &version_major_minor {
        version_major_only.remove(&PythonVersion::Major(v.major()));
    }

    let mut combined = version_major_only;
    combined.extend(version_major_minor);
    Ok(combined)
}
