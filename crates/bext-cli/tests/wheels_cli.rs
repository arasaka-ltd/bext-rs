use std::fs;
use std::process::Command;

use tempfile::TempDir;

fn bext_bin() -> &'static str {
    env!("CARGO_BIN_EXE_bext")
}

#[test]
fn cli_sync_wheels_populates_and_clears_manifest() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let manifest_path = root.join("blender_manifest.toml");
    let wheels_dir = root.join("wheels");
    fs::create_dir_all(&wheels_dir).expect("mkdir wheels");

    fs::write(
        &manifest_path,
        r#"schema_version = "1.0.0"
id = "sync_demo"
version = "1.0.0"
name = "Sync Demo"
tagline = "Demo extension for sync wheels"
maintainer = "Mozi"
type = "add-on"
blender_version_min = "4.2.0"
license = ["SPDX:GPL-3.0-or-later"]
platforms = ["linux-x64", "windows-x64"]

# wheels = []
"#,
    )
    .expect("write manifest");
    fs::write(root.join("__init__.py"), b"# entry\n").expect("write init");

    fs::write(
        wheels_dir.join("demo-1.0.0-cp311-abi3-manylinux_2_28_x86_64.whl"),
        b"linux",
    )
    .expect("write linux wheel");
    fs::write(
        wheels_dir.join("demo-1.0.0-cp311-abi3-win_amd64.whl"),
        b"win",
    )
    .expect("write win wheel");

    let out = Command::new(bext_bin())
        .args([
            "sync-wheels",
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--wheels-dir",
            wheels_dir.to_str().expect("utf8"),
            "--output-type=JSON",
        ])
        .output()
        .expect("run sync-wheels");
    assert!(out.status.success());

    let updated = fs::read_to_string(&manifest_path).expect("read manifest");
    assert!(updated.contains("./wheels/demo-1.0.0-cp311-abi3-manylinux_2_28_x86_64.whl"));
    assert!(updated.contains("./wheels/demo-1.0.0-cp311-abi3-win_amd64.whl"));

    // Validate & split-build right after sync-wheels
    let dist = root.join("dist");
    fs::create_dir_all(&dist).expect("mkdir dist");
    let build = Command::new(bext_bin())
        .args([
            "build",
            "--source-dir",
            root.to_str().expect("utf8"),
            "--output-dir",
            dist.to_str().expect("utf8"),
            "--split-platforms",
        ])
        .output()
        .expect("run build");
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stdout)
    );
    assert!(dist.join("sync_demo-1.0.0-linux_x64.zip").is_file());
    assert!(dist.join("sync_demo-1.0.0-windows_x64.zip").is_file());

    // Removing all wheels reverts to `# wheels = []`
    for entry in fs::read_dir(&wheels_dir).expect("rd") {
        let _ = fs::remove_file(entry.expect("e").path());
    }
    let out_clear = Command::new(bext_bin())
        .args([
            "sync-wheels",
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--wheels-dir",
            wheels_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("run clear");
    assert!(out_clear.status.success());
    let cleared = fs::read_to_string(&manifest_path).expect("read");
    assert!(cleared.contains("# wheels = []"));
}
