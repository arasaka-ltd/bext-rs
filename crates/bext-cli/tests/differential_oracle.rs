use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zip::CompressionMethod;

fn bext_bin() -> &'static str {
    env!("CARGO_BIN_EXE_bext")
}

fn oracle_paths() -> Option<(PathBuf, PathBuf)> {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let blender_ext = repo_root.join("../blender/scripts/addons_core/bl_pkg/cli/blender_ext.py");
    let tags_py = repo_root.join("../blender/scripts/modules/_bpy_internal/extensions/tags.py");
    if blender_ext.is_file() && tags_py.is_file() {
        Some((blender_ext, tags_py))
    } else if std::env::var("BEXT_REQUIRE_BLENDER_ORACLE").ok().as_deref() == Some("1") {
        panic!(
            "BEXT_REQUIRE_BLENDER_ORACLE=1 is set, but Blender oracle files were not found at {:?}",
            blender_ext
        );
    } else {
        eprintln!(
            "SKIP: Blender oracle not present at {:?} (set BEXT_REQUIRE_BLENDER_ORACLE=1 to require)",
            blender_ext
        );
        None
    }
}

fn run_bext(args: &[&str], cwd: Option<&Path>) -> Output {
    let mut cmd = Command::new(bext_bin());
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.output().expect("spawn bext")
}

fn run_oracle(blender_ext: &Path, args: &[&str], cwd: Option<&Path>) -> Output {
    let mut cmd = Command::new("python3");
    cmd.arg(blender_ext);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.output().expect("spawn python3 blender_ext.py")
}

fn parse_json_lines(stdout: &[u8]) -> Vec<(String, serde_json::Value)> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).expect("valid JSON line");
            let arr = v.as_array().expect("JSON array [type, data]");
            assert_eq!(arr.len(), 2);
            (
                arr[0].as_str().expect("string message type").to_string(),
                arr[1].clone(),
            )
        })
        .collect()
}

fn parse_json_0(stdout: &[u8]) -> Vec<(String, serde_json::Value)> {
    stdout
        .split(|&b| b == 0)
        .filter(|chunk| !chunk.is_empty())
        .map(|chunk| {
            let v: serde_json::Value = serde_json::from_slice(chunk).expect("valid JSON_0 record");
            let arr = v.as_array().expect("JSON array [type, data]");
            assert_eq!(arr.len(), 2);
            (
                arr[0].as_str().expect("string message type").to_string(),
                arr[1].clone(),
            )
        })
        .collect()
}

fn inspect_zip(path: &Path) -> BTreeMap<String, (CompressionMethod, Vec<u8>)> {
    let file = File::open(path).expect("open zip");
    let mut archive = zip::ZipArchive::new(file).expect("read zip");
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("zip entry");
        let name = entry.name().to_string();
        let method = entry.compression();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).expect("read entry");
        out.insert(name, (method, data));
    }
    out
}

fn create_multi_platform_fixture(root: &Path) {
    let wheels = [
        "my_portable_package-3.0.1-py3-none-any.whl",
        "my_platform_package_A-10.3.0-cp311-cp311-macosx_11_0_arm64.whl",
        "my_platform_package_A-10.3.0-cp311-cp311-macosx_11_0_x86_64.whl",
        "my_platform_package_B-10.3.0-cp311-cp311-macosx_11_0_universal2.whl",
        "my_platform_package_A-10.3.0-cp311-cp311-manylinux_2_28_aarch64.whl",
        "my_platform_package_B-10.3.0-cp311-cp311-manylinux_2_28_aarch64.whl",
        "my_platform_package_A-10.3.0-cp311-cp311-manylinux_2_28_x86_64.whl",
        "my_platform_package_B-10.3.0-cp311-cp311-manylinux_2_28_x86_64.whl",
        "my_platform_package_A-10.3.0-cp311-cp311-win_amd64.whl",
        "my_platform_package_B-10.3.0-cp311-cp311-win_amd64.whl",
        "my_platform_package_A-10.3.0-cp311-cp311-win_arm64.whl",
        "my_platform_package_B-10.3.0-cp311-cp311-win_arm64.whl",
    ];

    let wheels_toml = wheels
        .iter()
        .map(|w| format!("  \"./wheels/{w}\","))
        .collect::<Vec<_>>()
        .join("\n");

    let manifest = format!(
        r#"schema_version = "1.0.0"
id = "multi_platform_test"
version = "1.0.0"
name = "Multi Platform Test"
tagline = "This package has a tagline"
maintainer = "Mozi Arasaka"
type = "add-on"
tags = ["UV", "Modeling"]
blender_version_min = "4.2.0"
license = ["SPDX:GPL-3.0-or-later"]
copyright = ["2024-2026 Mozi"]
platforms = [
  "linux-arm64",
  "linux-x64",
  "macos-arm64",
  "macos-x64",
  "windows-arm64",
  "windows-x64",
]
wheels = [
{wheels_toml}
]

[permissions]
files = "Read project files"

[build]
paths_exclude_pattern = [
  "__pycache__/",
  "/.git/",
  "/*.zip",
  "tests/",
  "*.pyc",
  "data.*",
  "!/sub/data.csv",
]
"#
    );

    fs::write(root.join("blender_manifest.toml"), manifest).expect("write manifest");
    fs::write(root.join("__init__.py"), b"# add-on entry\n").expect("write init");

    fs::create_dir_all(root.join("wheels")).expect("mkdir wheels");
    for w in wheels {
        fs::write(root.join("wheels").join(w), format!("dummy wheel {w}")).expect("write wheel");
    }

    // Included & excluded files to exercise PathPatternMatch
    fs::create_dir_all(root.join("sub")).expect("mkdir sub");
    fs::write(root.join("sub/mod.py"), b"x = 1\n").expect("write sub/mod.py");
    fs::write(root.join("sub/data.csv"), b"keep,me\n").expect("write negated keep");
    fs::write(root.join("sub/data.txt"), b"exclude me\n").expect("write excluded data.txt");
    fs::create_dir_all(root.join("__pycache__")).expect("mkdir pycache");
    fs::write(root.join("__pycache__/mod.cpython-311.pyc"), b"pyc").expect("write pyc");
    fs::create_dir_all(root.join("tests")).expect("mkdir tests");
    fs::write(root.join("tests/test_a.py"), b"assert True\n").expect("write test file");
    fs::write(root.join("stale.zip"), b"PK").expect("write root zip");
}

// -----------------------------------------------------------------------------
// Standalone CLI Tests (run in every environment, including CI without ../blender)
// -----------------------------------------------------------------------------

#[test]
fn cli_validate_build_and_server_generate_json_protocol() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    let dist = tmp.path().join("dist");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::create_dir_all(&dist).expect("mkdir dist");
    create_multi_platform_fixture(&src);

    // 1. validate --output-type=JSON
    let val_out = run_bext(
        &[
            "validate",
            src.to_str().expect("utf8"),
            "--output-type=JSON",
        ],
        None,
    );
    assert!(
        val_out.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&val_out.stdout)
    );
    let val_events = parse_json_lines(&val_out.stdout);
    assert_eq!(val_events.len(), 1);
    assert_eq!(val_events[0].0, "STATUS");
    assert!(
        val_events[0]
            .1
            .as_str()
            .expect("str")
            .starts_with("Success parsing TOML in ")
    );

    // 2. build --split-platforms --verbose --output-type=JSON_0
    let build_out = run_bext(
        &[
            "build",
            "--source-dir",
            src.to_str().expect("utf8"),
            "--output-dir",
            dist.to_str().expect("utf8"),
            "--split-platforms",
            "--verbose",
            "--output-type=JSON_0",
        ],
        None,
    );
    assert!(
        build_out.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build_out.stdout)
    );
    let build_events = parse_json_0(&build_out.stdout);
    assert!(build_events.iter().any(|(k, v)| k == "STATUS"
        && v.as_str() == Some("building: multi_platform_test-1.0.0-linux_x64.zip")));

    // Inspect one split package
    let linux_zip = dist.join("multi_platform_test-1.0.0-linux_x64.zip");
    assert!(linux_zip.is_file());
    let members = inspect_zip(&linux_zip);
    assert!(members.contains_key("blender_manifest.toml"));
    assert!(members.contains_key("__init__.py"));
    assert!(members.contains_key("sub/mod.py"));
    assert!(members.contains_key("sub/data.csv"));
    assert!(!members.contains_key("sub/data.txt"));
    assert!(!members.contains_key("tests/test_a.py"));
    assert!(!members.contains_key("stale.zip"));

    // Verify smart compression: .whl is STORED, .py is DEFLATED
    assert_eq!(
        members["wheels/my_portable_package-3.0.1-py3-none-any.whl"].0,
        CompressionMethod::Stored
    );
    assert_eq!(members["__init__.py"].0, CompressionMethod::Deflated);

    // Verify validate on built archive succeeds
    let val_zip = run_bext(&["validate", linux_zip.to_str().expect("utf8")], None);
    assert!(val_zip.status.success());

    // 3. server-generate --html --output-type=JSON
    fs::write(
        dist.join("blender_repo.toml"),
        "schema_version = \"1.0.0\"\n\n[[blocklist]]\nid = \"bad_ext\"\nreason = \"Broken\"\n",
    )
    .expect("write blender_repo.toml");

    let srv_out = run_bext(
        &[
            "server-generate",
            "--repo-dir",
            dist.to_str().expect("utf8"),
            "--html",
            "--output-type=JSON",
        ],
        None,
    );
    assert!(
        srv_out.status.success(),
        "server-generate failed: {}",
        String::from_utf8_lossy(&srv_out.stdout)
    );
    let srv_events = parse_json_lines(&srv_out.stdout);
    assert_eq!(
        srv_events,
        vec![("STATUS".to_string(), serde_json::json!("found 6 packages."))]
    );

    let index_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dist.join("index.json")).expect("read index"))
            .expect("parse index");
    assert_eq!(index_json["version"], "v1");
    assert_eq!(index_json["blocklist"][0]["id"], "bad_ext");
    assert_eq!(index_json["data"].as_array().expect("data array").len(), 6);
    assert!(dist.join("index.html").is_file());
}

#[test]
fn cli_build_explicit_paths_error_cases() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(src.join("__init__.py"), b"# init\n").expect("write init");

    // Duplicate path error
    fs::write(
        src.join("blender_manifest.toml"),
        r#"schema_version = "1.0.0"
id = "paths_test"
version = "1.0.0"
name = "Paths Test"
tagline = "Valid tagline"
maintainer = "Mozi"
type = "add-on"
blender_version_min = "4.2.0"
license = ["SPDX:GPL-3.0-or-later"]
[build]
paths = ["__init__.py", "__init__.py"]
"#,
    )
    .expect("write manifest");

    let out = run_bext(
        &[
            "build",
            "--source-dir",
            ".",
            "--output-filepath",
            tmp.path().join("out.zip").to_str().expect("utf8"),
            "--output-type=JSON_0",
        ],
        Some(&src),
    );
    assert!(!out.status.success());
    let events = parse_json_0(&out.stdout);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "FATAL_ERROR");
    assert!(
        events[0]
            .1
            .as_str()
            .expect("str")
            .contains("duplicate found: \"__init__.py\"")
    );

    // Invalid tag rejected by default, accepted with `--valid-tags=""`
    fs::write(
        src.join("blender_manifest.toml"),
        r#"schema_version = "1.0.0"
id = "tags_test"
version = "1.0.0"
name = "Tags Test"
tagline = "Valid tagline"
maintainer = "Mozi"
type = "add-on"
tags = ["NonExistentCustomTag"]
blender_version_min = "4.2.0"
license = ["SPDX:GPL-3.0-or-later"]
"#,
    )
    .expect("write manifest");

    let rejected = run_bext(&["validate", src.to_str().expect("utf8")], None);
    assert!(!rejected.status.success());

    let accepted = run_bext(
        &["validate", src.to_str().expect("utf8"), "--valid-tags="],
        None,
    );
    assert!(accepted.status.success());
}

// -----------------------------------------------------------------------------
// Differential Oracle Tests against `../blender/.../blender_ext.py`
// -----------------------------------------------------------------------------

#[test]
fn differential_oracle_build_split_and_server_generate() {
    let Some((blender_ext, tags_py)) = oracle_paths() else {
        return;
    };

    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    let out_bext = tmp.path().join("dist_bext");
    let out_oracle = tmp.path().join("dist_oracle");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::create_dir_all(&out_bext).expect("mkdir out_bext");
    fs::create_dir_all(&out_oracle).expect("mkdir out_oracle");
    create_multi_platform_fixture(&src);

    let src_s = src.to_str().expect("utf8");
    let out_bext_s = out_bext.to_str().expect("utf8");
    let out_oracle_s = out_oracle.to_str().expect("utf8");
    let tags_arg = format!("--valid-tags={}", tags_py.display());

    // 1. Validate parity
    let v_bext = run_bext(&["validate", src_s, "--output-type=JSON"], None);
    let v_oracle = run_oracle(
        &blender_ext,
        &["validate", src_s, &tags_arg, "--output-type=JSON"],
        None,
    );
    assert_eq!(v_bext.status.code(), v_oracle.status.code());
    assert!(v_bext.status.success());

    // 2. Build --split-platforms parity
    let b_bext = run_bext(
        &[
            "build",
            "--source-dir",
            src_s,
            "--output-dir",
            out_bext_s,
            "--split-platforms",
            "--verbose",
            "--output-type=JSON_0",
        ],
        None,
    );
    let b_oracle = run_oracle(
        &blender_ext,
        &[
            "build",
            "--source-dir",
            src_s,
            "--output-dir",
            out_oracle_s,
            &tags_arg,
            "--split-platforms",
            "--verbose",
            "--output-type=JSON_0",
        ],
        None,
    );
    assert!(
        b_bext.status.success() && b_oracle.status.success(),
        "bext={:?}, oracle={:?}",
        String::from_utf8_lossy(&b_bext.stdout),
        String::from_utf8_lossy(&b_oracle.stdout),
    );

    let bext_zips: BTreeSet<String> = fs::read_dir(&out_bext)
        .expect("read out_bext")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    let oracle_zips: BTreeSet<String> = fs::read_dir(&out_oracle)
        .expect("read out_oracle")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        bext_zips, oracle_zips,
        "split archive filenames must match 1:1"
    );

    for zip_name in &bext_zips {
        let m_bext = inspect_zip(&out_bext.join(zip_name));
        let m_oracle = inspect_zip(&out_oracle.join(zip_name));
        assert_eq!(
            m_bext.keys().collect::<Vec<_>>(),
            m_oracle.keys().collect::<Vec<_>>(),
            "member list mismatch in {zip_name}"
        );
        for (member, (method_b, bytes_b)) in &m_bext {
            let (method_o, bytes_o) = &m_oracle[member];
            assert_eq!(
                method_b, method_o,
                "compression method mismatch for {zip_name}:{member}"
            );
            assert_eq!(
                bytes_b, bytes_o,
                "byte content mismatch for {zip_name}:{member}"
            );
        }
    }

    // 3. server-generate parity on the EXACT SAME set of archives (oracle_zips copied into two dirs)
    let repo_bext = tmp.path().join("repo_bext");
    let repo_oracle = tmp.path().join("repo_oracle");
    fs::create_dir_all(&repo_bext).expect("mkdir");
    fs::create_dir_all(&repo_oracle).expect("mkdir");
    let repo_cfg = "schema_version = \"1.0.0\"\n\n[[blocklist]]\nid = \"blocked_pkg\"\nreason = \"Security\"\n";
    fs::write(repo_bext.join("blender_repo.toml"), repo_cfg).expect("write");
    fs::write(repo_oracle.join("blender_repo.toml"), repo_cfg).expect("write");
    for zip_name in &bext_zips {
        fs::copy(out_bext.join(zip_name), repo_bext.join(zip_name)).expect("copy");
        fs::copy(out_bext.join(zip_name), repo_oracle.join(zip_name)).expect("copy");
    }

    let s_bext = run_bext(
        &[
            "server-generate",
            "--repo-dir",
            repo_bext.to_str().expect("utf8"),
            "--html",
            "--output-type=JSON",
        ],
        None,
    );
    let s_oracle = run_oracle(
        &blender_ext,
        &[
            "server-generate",
            "--repo-dir",
            repo_oracle.to_str().expect("utf8"),
            "--html",
            "--output-type=JSON",
        ],
        None,
    );
    assert!(s_bext.status.success() && s_oracle.status.success());
    assert_eq!(
        parse_json_lines(&s_bext.stdout),
        parse_json_lines(&s_oracle.stdout)
    );

    let mut idx_bext: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(repo_bext.join("index.json")).expect("read"))
            .expect("json");
    let mut idx_oracle: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(repo_oracle.join("index.json")).expect("read"))
            .expect("json");

    for idx in [&mut idx_bext, &mut idx_oracle] {
        idx["data"]
            .as_array_mut()
            .expect("data array")
            .sort_by(|a, b| {
                a["archive_url"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["archive_url"].as_str().unwrap_or(""))
            });
    }
    assert_eq!(idx_bext, idx_oracle, "index.json must match Blender 1:1");
}

#[test]
fn differential_oracle_real_mozitoolkit_validate_and_build() {
    let Some((blender_ext, tags_py)) = oracle_paths() else {
        return;
    };

    let mtk_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../MoziToolKit");
    if !mtk_dir.join("blender_manifest.toml").is_file() {
        return;
    }

    let mtk_s = mtk_dir.to_str().expect("utf8");
    let tags_arg = format!("--valid-tags={}", tags_py.display());

    // 1. Validate real MoziToolKit manifest
    let v_bext = run_bext(&["validate", mtk_s, "--output-type=JSON"], None);
    let v_oracle = run_oracle(
        &blender_ext,
        &["validate", mtk_s, &tags_arg, "--output-type=JSON"],
        None,
    );
    assert!(
        v_bext.status.success() && v_oracle.status.success(),
        "bext={}\noracle={}",
        String::from_utf8_lossy(&v_bext.stdout),
        String::from_utf8_lossy(&v_oracle.stdout)
    );

    // 2. Build real MoziToolKit into isolated temp dirs (without touching MoziToolKit!)
    let tmp = TempDir::new().expect("tempdir");
    let out_bext = tmp.path().join("mtk_bext.zip");
    let out_oracle = tmp.path().join("mtk_oracle.zip");

    let b_bext = run_bext(
        &[
            "build",
            "--source-dir",
            mtk_s,
            "--output-filepath",
            out_bext.to_str().expect("utf8"),
        ],
        None,
    );
    let b_oracle = run_oracle(
        &blender_ext,
        &[
            "build",
            "--source-dir",
            mtk_s,
            "--output-filepath",
            out_oracle.to_str().expect("utf8"),
            &tags_arg,
        ],
        None,
    );
    assert!(
        b_bext.status.success() && b_oracle.status.success(),
        "bext={}\noracle={}",
        String::from_utf8_lossy(&b_bext.stdout),
        String::from_utf8_lossy(&b_oracle.stdout)
    );

    let m_bext = inspect_zip(&out_bext);
    let m_oracle = inspect_zip(&out_oracle);
    assert_eq!(
        m_bext.keys().collect::<Vec<_>>(),
        m_oracle.keys().collect::<Vec<_>>(),
        "MoziToolKit packaged file list must match Blender 1:1"
    );
    for (member, (method_b, bytes_b)) in &m_bext {
        let (method_o, bytes_o) = &m_oracle[member];
        assert_eq!(method_b, method_o, "compression mismatch for {member}");
        assert_eq!(bytes_b, bytes_o, "content mismatch for {member}");
    }
}
