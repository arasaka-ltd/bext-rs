use std::collections::BTreeSet;
use std::path::Path;

use bext_core::{
    BUILTIN_ADDON_TAGS, BUILTIN_THEME_TAGS, PathPatternMatch, PkgManifest, PythonVersion,
    ValidTagsMap, blender_platform_compatible_with_wheel_filepath,
    blender_platforms_from_wheel_platform, detect_duplicates, filepath_skip_compress,
    manifest_from_table_and_validate, python_versions_from_wheels, toml_repr_string,
    validate_idname, validate_terse_description,
};

fn assert_pattern_cases(patterns: &[&str], cases: &[(bool, &str)]) {
    let matcher = PathPatternMatch::new(patterns).expect("valid pattern");
    for &(expected, path) in cases {
        assert_eq!(
            matcher.test_path(path),
            expected,
            "patterns={patterns:?}, path={path:?}"
        );
    }
}

// -----------------------------------------------------------------------------
// 1:1 Port of `blender/scripts/addons_core/bl_pkg/tests/test_path_pattern_match.py`
// -----------------------------------------------------------------------------

#[test]
fn pattern_directory() {
    assert_pattern_cases(
        &["__pycache__/"],
        &[
            (true, "__pycache__/"),
            (true, "a/__pycache__/"),
            (true, "a/__pycache__/any"),
            (false, "__pycache__"),
            (false, "__pycache_/"),
            (false, "__pycache___/"),
            (false, "___pycache__/"),
            (false, "_pycache__/"),
            (false, "a/__pycache_/"),
            (false, "a/__pycache___/"),
            (false, "a/___pycache__/"),
            (false, "a/_pycache__/"),
        ],
    );
}

#[test]
fn pattern_file_extension() {
    assert_pattern_cases(
        &["*.pyc"],
        &[
            (true, ".pyc"),
            (true, "a.pyc"),
            (true, "a/.pyc"),
            (true, "a/a.pyc"),
            (false, ".pycx"),
            (false, "a.pycx"),
            (false, ".pyc/x"),
            (false, "a.pyc/x"),
            (false, "a/.pycx"),
            (false, "a/a.pycx"),
            (false, "a/.pyc/x"),
            (false, "a/a.pyc/x"),
        ],
    );
}

#[test]
fn pattern_double_star() {
    assert_pattern_cases(
        &["a/**/b"],
        &[
            (true, "a/x/b"),
            (true, "a/x/y/z/b"),
            (true, "a/b"),
            (false, "a_/x/b"),
            (false, "a_/x/y/z/b"),
            (false, "a_/b"),
            (false, "a/x/_b"),
            (false, "a/x/y/z/_b"),
            (false, "a/_b"),
        ],
    );

    assert_pattern_cases(
        &["a/**/b/"],
        &[(true, "a/x/b/"), (true, "a/x/y/z/b/"), (true, "a/b/")],
    );
}

#[test]
fn pattern_root_anchoring_and_negation() {
    assert_pattern_cases(
        &["/build"],
        &[
            (true, "build/"),
            (true, "build"),
            (false, "a/build/"),
            (false, "a/build"),
            (false, "build_/"),
            (false, "build_"),
        ],
    );

    assert_pattern_cases(
        &["/a/build.txt"],
        &[(true, "a/build.txt"), (false, "b/a/build.txt")],
    );

    assert_pattern_cases(
        &["/test/*.txt"],
        &[
            (true, "test/a.txt"),
            (false, "test/b/c.txt"),
            (false, "b/test/c.txt"),
        ],
    );

    assert_pattern_cases(
        &["data.*", "!data.csv"],
        &[(true, "test/data.txt"), (false, "test/data.csv")],
    );

    assert_pattern_cases(
        &["data.*", "!/test/data.csv"],
        &[
            (true, "other/data.csv"),
            (true, "other/data.txt"),
            (false, "test/data.csv"),
        ],
    );

    // Escaped literal `!`
    assert_pattern_cases(&["\\!important.txt"], &[(true, "!important.txt")]);

    // Default blend backup pattern
    assert_pattern_cases(
        &["*.blend[1-9]"],
        &[
            (true, "scene.blend1"),
            (true, "sub/scene.blend9"),
            (false, "scene.blend"),
            (false, "scene.blend0"),
        ],
    );
}

// -----------------------------------------------------------------------------
// Manifest & Field Validation
// -----------------------------------------------------------------------------

#[test]
fn idname_and_terse_description_rules() {
    assert!(validate_idname("mozitoolkit").is_ok());
    assert!(validate_idname("my_ext_2").is_ok());
    assert!(validate_idname("_leading").is_err());
    assert!(validate_idname("trailing_").is_err());
    assert!(validate_idname("double__under").is_err());
    assert!(validate_idname("123bad").is_err());
    assert!(validate_idname("has-dash").is_err());

    assert!(validate_terse_description("Valid short tagline").is_ok());
    assert!(validate_terse_description("Supports formats (OBJ/FBX)").is_ok());
    assert!(validate_terse_description("Ends with period.").is_err());
    assert!(validate_terse_description(" Leading space").is_err());
    assert!(validate_terse_description("Has\ttab").is_err());
    assert!(validate_terse_description(&"a".repeat(65)).is_err());
    assert!(validate_terse_description(&"a".repeat(64)).is_ok());
}

#[test]
fn manifest_strict_vs_non_strict() {
    let raw = r#"
schema_version = "1.0.0"
id = "sample_ext"
version = "1.2.3-beta.1"
name = "Sample Extension"
tagline = "Ends with period."
maintainer = "Mozi"
type = "add-on"
blender_version_min = "4.2"
license = ["SPDX:GPL-3.0-or-later"]
copyright = ["NoYear Author"]
[permissions]
files = "Read files."
unknown_key = "Not allowed"
"#;
    let table: toml::map::Map<String, toml::Value> = toml::from_str(raw).expect("valid toml");

    let strict_errs = manifest_from_table_and_validate(&table, true, true).unwrap_err();
    assert!(strict_errs.iter().any(|e| e.contains("tagline")));
    assert!(
        strict_errs
            .iter()
            .any(|e| e.contains("blender_version_min"))
    );
    assert!(strict_errs.iter().any(|e| e.contains("copyright")));
    assert!(strict_errs.iter().any(|e| e.contains("permissions")));

    // Non-strict mode accepts 2-part blender_version_min, trailing period tagline, freeform copyright/permissions.
    let loose = manifest_from_table_and_validate(&table, false, true);
    assert!(loose.is_ok(), "unexpected loose errors: {loose:?}");
}

#[test]
fn toml_repr_escaping_matches_blender() {
    assert_eq!(toml_repr_string("linux-x64"), "\"linux-x64\"");
    assert_eq!(
        toml_repr_string("./wheels/foo_1.0-py3-none-any.whl"),
        "\"./wheels/foo_1.0-py3-none-any.whl\""
    );
    assert_eq!(toml_repr_string("a\"b\\c"), "\"a\\u0022b\\u005cc\"");
}

// -----------------------------------------------------------------------------
// Wheel Platform & Python Version Parsing
// -----------------------------------------------------------------------------

#[test]
fn wheel_platform_mapping_matches_blender() {
    assert_eq!(
        blender_platforms_from_wheel_platform("linux_x86_64"),
        vec!["linux-x64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("manylinux_2_28_x86_64"),
        vec!["linux-x64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("manylinux2014_aarch64"),
        vec!["linux-arm64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("musllinux_1_2_x86_64"),
        vec!["linux-x64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("win_amd64"),
        vec!["windows-x64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("win_arm64"),
        vec!["windows-arm64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("macosx_11_0_arm64"),
        vec!["macos-arm64"]
    );
    assert_eq!(
        blender_platforms_from_wheel_platform("macosx_10_9_universal2"),
        vec!["macos-x64", "macos-arm64"]
    );

    assert!(blender_platform_compatible_with_wheel_filepath(
        "windows-x64",
        "./wheels/pkg-1.0-py3-none-any.whl"
    ));
    assert!(blender_platform_compatible_with_wheel_filepath(
        "macos-arm64",
        "./wheels/pkg-1.0-cp311-abi3-macosx_11_0_universal2.whl"
    ));
    assert!(!blender_platform_compatible_with_wheel_filepath(
        "linux-x64",
        "./wheels/pkg-1.0-cp311-cp311-win_amd64.whl"
    ));
}

#[test]
fn wheel_python_versions_inference() {
    let vers = python_versions_from_wheels(&[
        "./wheels/a-1.0-cp311-abi3-linux_x86_64.whl".to_string(),
        "./wheels/b-1.0-py2.py3-none-any.whl".to_string(),
    ])
    .expect("valid wheels");
    assert_eq!(vers, BTreeSet::from([PythonVersion::Major(3)]));

    // When a specific minor (3.11) is present alongside generic `3`, generic `3` is discarded.
    let vers_mixed = python_versions_from_wheels(&[
        "./wheels/a-1.0-py3-none-any.whl".to_string(),
        "./wheels/b-1.0-cp311-cp311-linux_x86_64.whl".to_string(),
    ])
    .expect("valid wheels");
    assert_eq!(
        vers_mixed,
        BTreeSet::from([PythonVersion::MajorMinor(3, 11)])
    );
}

#[test]
fn skip_compress_extensions() {
    assert!(filepath_skip_compress(
        "wheels/libmtk_py-2.0.0-cp311-abi3-linux_x86_64.whl"
    ));
    assert!(filepath_skip_compress("assets/data.ZIP"));
    assert!(filepath_skip_compress("assets/data.tar.zst"));
    assert!(!filepath_skip_compress("__init__.py"));
    assert!(!filepath_skip_compress("blender_manifest.toml"));
}

// -----------------------------------------------------------------------------
// Duplicate Package Conflict Detection
// -----------------------------------------------------------------------------

fn sample_manifest(bmin: &str, bmax: Option<&str>, platforms: Option<Vec<&str>>) -> PkgManifest {
    PkgManifest {
        schema_version: "1.0.0".to_string(),
        id: "dup_pkg".to_string(),
        name: "Dup Pkg".to_string(),
        tagline: "Test package".to_string(),
        version: "1.0.0".to_string(),
        ext_type: "add-on".to_string(),
        maintainer: "Mozi".to_string(),
        license: vec!["SPDX:GPL-3.0-or-later".to_string()],
        blender_version_min: bmin.to_string(),
        blender_version_max: bmax.map(str::to_string),
        website: None,
        copyright: None,
        permissions: None,
        tags: None,
        platforms: platforms.map(|p| p.into_iter().map(str::to_string).collect()),
        wheels: None,
    }
}

#[test]
fn duplicate_detection_rules() {
    // Disjoint platforms -> OK
    let ok_plats = detect_duplicates(&[
        (
            sample_manifest("4.2.0", None, Some(vec!["linux-x64"])),
            "pkg-linux_x64.zip".to_string(),
            vec![PythonVersion::Major(3)],
        ),
        (
            sample_manifest("4.2.0", None, Some(vec!["windows-x64"])),
            "pkg-windows_x64.zip".to_string(),
            vec![PythonVersion::Major(3)],
        ),
    ]);
    assert!(ok_plats.is_none());

    // Adjacent blender ranges [4.2.0 -> 4.5.0] and [4.5.0 -> ...] -> OK
    let ok_ranges = detect_duplicates(&[
        (
            sample_manifest("4.2.0", Some("4.5.0"), Some(vec!["linux-x64"])),
            "pkg-old.zip".to_string(),
            vec![PythonVersion::Major(3)],
        ),
        (
            sample_manifest("4.5.0", None, Some(vec!["linux-x64"])),
            "pkg-new.zip".to_string(),
            vec![PythonVersion::Major(3)],
        ),
    ]);
    assert!(ok_ranges.is_none());

    // Python major (3) overlaps Python minor (3.11) on same platform -> conflict
    let conflict = detect_duplicates(&[
        (
            sample_manifest("4.2.0", None, Some(vec!["linux-x64"])),
            "pkg-py3.zip".to_string(),
            vec![PythonVersion::Major(3)],
        ),
        (
            sample_manifest("4.2.0", None, Some(vec!["linux-x64"])),
            "pkg-py311.zip".to_string(),
            vec![PythonVersion::MajorMinor(3, 11)],
        ),
    ]);
    assert!(
        conflict
            .as_deref()
            .is_some_and(|s| s.contains("1 duplicate(s) found")),
        "expected duplicate conflict, got: {conflict:?}"
    );
}

#[test]
fn builtin_tags_match_upstream_blender_source_when_present() {
    let tags_py = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../blender/scripts/modules/_bpy_internal/extensions/tags.py");
    if !tags_py.is_file() {
        return;
    }
    let upstream = ValidTagsMap::load_from_path(&tags_py).expect("parse upstream tags.py");
    let builtin = ValidTagsMap::builtin();
    assert_eq!(
        builtin,
        upstream,
        "built-in tags drifted from ../blender tags.py (addon count={}, theme count={})",
        BUILTIN_ADDON_TAGS.len(),
        BUILTIN_THEME_TAGS.len()
    );
}
