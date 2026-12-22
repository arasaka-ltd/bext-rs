use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

use bext_core::{MessageData, MessageKind, MessageLogger, VecMessageSink};
use bext_fetch::{
    GitHubReleaseFetchOptions, PyPiFetchOptions, PyPiPackageReq, fetch_github_release_wheels,
    fetch_pypi_wheels,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

struct MockServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(build_routes: impl FnOnce(&str) -> HashMap<String, (u16, String, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");
        let routes = build_routes(&base_url);
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).is_ok() {
                            // Drain headers
                            loop {
                                let mut hdr = String::new();
                                if reader.read_line(&mut hdr).unwrap_or(0) <= 2 {
                                    break;
                                }
                            }
                            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                            let (status, ct, body) =
                                routes.get(path).cloned().unwrap_or_else(|| {
                                    (
                                        404,
                                        "application/json".to_string(),
                                        b"{\"message\":\"Not Found\"}".to_vec(),
                                    )
                                });
                            let reason = match status {
                                200 => "OK",
                                404 => "Not Found",
                                _ => "Error",
                            };
                            let header = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[test]
fn github_release_fallback_recency_dedup_and_tag_prefix() {
    let linux_old = b"old-linux-wheel".to_vec();
    let linux_new = b"new-linux-wheel-payload".to_vec();
    let win_new = b"new-windows-wheel-payload".to_vec();

    let server = MockServer::start(|base| {
        let ci_latest_json = serde_json::json!({
            "tag_name": "ci-latest",
            "draft": false,
            "assets": [
                {
                    "id": 100,
                    "name": "libmtk_py-2.0.0.dev1-cp311-abi3-manylinux_2_28_x86_64.whl",
                    "size": linux_old.len(),
                    "created_at": "2026-12-01T00:00:00Z",
                    "browser_download_url": format!("{base}/dl/linux_old.whl")
                },
                {
                    "id": 200,
                    "name": "libmtk_py-2.0.0.dev2-cp311-abi3-manylinux_2_28_x86_64.whl",
                    "size": linux_new.len(),
                    "created_at": "2026-12-22T00:00:00Z",
                    "browser_download_url": format!("{base}/dl/linux_new.whl")
                },
                {
                    "id": 201,
                    "name": "libmtk_py-2.0.0.dev2-cp311-abi3-win_amd64.whl",
                    "size": win_new.len(),
                    "created_at": "2026-12-22T00:00:01Z",
                    "browser_download_url": format!("{base}/dl/win_new.whl")
                }
            ]
        });

        let releases_list_json = serde_json::json!([
            {
                "tag_name": "v2.0.0-beta.2",
                "draft": true,
                "assets": []
            },
            {
                "tag_name": "v2.0.0-beta.1",
                "draft": false,
                "assets": [
                    {
                        "id": 300,
                        "name": "libmtk_py-2.0.0b1-cp311-abi3-manylinux_2_28_x86_64.whl",
                        "size": linux_new.len(),
                        "created_at": "2026-12-20T00:00:00Z",
                        "browser_download_url": format!("{base}/dl/linux_new.whl")
                    }
                ]
            }
        ]);

        let mut routes: HashMap<String, (u16, String, Vec<u8>)> = HashMap::new();
        routes.insert(
            "/repos/MoziToolKit/libmozitoolkit/releases/tags/ci-latest".to_string(),
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&ci_latest_json).expect("json"),
            ),
        );
        routes.insert(
            "/repos/MoziToolKit/libmozitoolkit/releases?per_page=30".to_string(),
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&releases_list_json).expect("json"),
            ),
        );
        routes.insert(
            "/dl/linux_old.whl".to_string(),
            (200, "application/octet-stream".to_string(), linux_old),
        );
        routes.insert(
            "/dl/linux_new.whl".to_string(),
            (200, "application/octet-stream".to_string(), linux_new),
        );
        routes.insert(
            "/dl/win_new.whl".to_string(),
            (200, "application/octet-stream".to_string(), win_new),
        );
        routes
    });

    let tmp = TempDir::new().expect("tempdir");
    let out_dir = tmp.path().join("wheels");

    // 1. `latest` returns 404 -> falls back to `ci-latest` and picks newest dev2 wheels.
    let mut sink = VecMessageSink::default();
    let mut msglog = MessageLogger::new(&mut sink);
    let opts = GitHubReleaseFetchOptions {
        repo: "MoziToolKit/libmozitoolkit".to_string(),
        release: "latest".to_string(),
        fallback_release: Some("ci-latest".to_string()),
        distributions: vec!["libmtk_py".to_string()],
        platforms: vec!["linux-x64".to_string(), "windows-x64".to_string()],
        python_version: Some("3.11".to_string()),
        out_dir: out_dir.clone(),
        clean: true,
        token: None,
        api_base: server.base_url.clone(),
    };
    let fetched = fetch_github_release_wheels(&mut msglog, &opts).expect("fallback fetch ok");
    assert_eq!(fetched.len(), 2);
    assert!(
        sink.messages.iter().any(|(k, _)| *k == MessageKind::Warn),
        "expected fallback WARN event"
    );
    assert!(
        out_dir
            .join("libmtk_py-2.0.0.dev2-cp311-abi3-manylinux_2_28_x86_64.whl")
            .is_file()
    );
    assert!(
        !out_dir
            .join("libmtk_py-2.0.0.dev1-cp311-abi3-manylinux_2_28_x86_64.whl")
            .exists()
    );

    // 2. Second fetch hits cache cleanly.
    let mut sink2 = VecMessageSink::default();
    let mut msglog2 = MessageLogger::new(&mut sink2);
    let mut opts_cached = opts.clone();
    opts_cached.clean = false;
    fetch_github_release_wheels(&mut msglog2, &opts_cached).expect("cached fetch ok");
    assert!(sink2.messages.iter().any(|(k, d)| {
        *k == MessageKind::Status
            && matches!(d, MessageData::Text(t) if t.starts_with("cached: libmtk_py-2.0.0.dev2"))
    }));

    // 3. `tag-prefix:v2.0.0-beta.` skips draft beta.2 and selects non-draft beta.1.
    let out_beta = tmp.path().join("wheels_beta");
    let mut sink3 = VecMessageSink::default();
    let mut msglog3 = MessageLogger::new(&mut sink3);
    let beta_opts = GitHubReleaseFetchOptions {
        repo: "MoziToolKit/libmozitoolkit".to_string(),
        release: "tag-prefix:v2.0.0-beta.".to_string(),
        fallback_release: None,
        distributions: vec!["libmtk_py".to_string()],
        platforms: vec!["linux-x64".to_string()],
        python_version: None,
        out_dir: out_beta.clone(),
        clean: false,
        token: None,
        api_base: server.base_url.clone(),
    };
    let beta_files = fetch_github_release_wheels(&mut msglog3, &beta_opts).expect("beta prefix ok");
    assert_eq!(beta_files.len(), 1);
    assert!(
        out_beta
            .join("libmtk_py-2.0.0b1-cp311-abi3-manylinux_2_28_x86_64.whl")
            .is_file()
    );
}

#[test]
fn pypi_wheel_selection_and_sha256_verification() {
    let manylinux_bytes = b"manylinux-wheel-bytes".to_vec();
    let musl_bytes = b"musl-wheel-bytes".to_vec();
    let any_bytes = b"pure-python-wheel-bytes".to_vec();

    let server = MockServer::start(|base| {
        let native_pkg_json = serde_json::json!({
            "info": { "name": "demo_native", "version": "1.2.3" },
            "urls": [
                {
                    "filename": "demo_native-1.2.3-cp311-cp311-musllinux_1_2_x86_64.whl",
                    "url": format!("{base}/files/musl.whl"),
                    "packagetype": "bdist_wheel",
                    "size": musl_bytes.len(),
                    "yanked": false,
                    "digests": { "sha256": sha256_hex(&musl_bytes) }
                },
                {
                    "filename": "demo_native-1.2.3-cp311-cp311-manylinux2014_x86_64.whl",
                    "url": format!("{base}/files/manylinux.whl"),
                    "packagetype": "bdist_wheel",
                    "size": manylinux_bytes.len(),
                    "yanked": false,
                    "digests": { "sha256": sha256_hex(&manylinux_bytes) }
                }
            ]
        });

        let pure_pkg_json = serde_json::json!({
            "info": { "name": "demo_pure", "version": "0.5.0" },
            "urls": [
                {
                    "filename": "demo_pure-0.5.0-py3-none-any.whl",
                    "url": format!("{base}/files/pure.whl"),
                    "packagetype": "bdist_wheel",
                    "size": any_bytes.len(),
                    "yanked": false,
                    "digests": { "sha256": sha256_hex(&any_bytes) }
                }
            ]
        });

        let bad_hash_json = serde_json::json!({
            "info": { "name": "corrupt_pkg", "version": "1.0.0" },
            "urls": [
                {
                    "filename": "corrupt_pkg-1.0.0-py3-none-any.whl",
                    "url": format!("{base}/files/pure.whl"),
                    "packagetype": "bdist_wheel",
                    "size": any_bytes.len(),
                    "yanked": false,
                    "digests": { "sha256": "0000000000000000000000000000000000000000000000000000000000000000" }
                }
            ]
        });

        let mut routes: HashMap<String, (u16, String, Vec<u8>)> = HashMap::new();
        routes.insert(
            "/pypi/demo_native/1.2.3/json".to_string(),
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&native_pkg_json).expect("json"),
            ),
        );
        routes.insert(
            "/pypi/demo_pure/json".to_string(),
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&pure_pkg_json).expect("json"),
            ),
        );
        routes.insert(
            "/pypi/corrupt_pkg/json".to_string(),
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&bad_hash_json).expect("json"),
            ),
        );
        routes.insert(
            "/files/manylinux.whl".to_string(),
            (200, "application/octet-stream".to_string(), manylinux_bytes),
        );
        routes.insert(
            "/files/musl.whl".to_string(),
            (200, "application/octet-stream".to_string(), musl_bytes),
        );
        routes.insert(
            "/files/pure.whl".to_string(),
            (200, "application/octet-stream".to_string(), any_bytes),
        );
        routes
    });

    let tmp = TempDir::new().expect("tempdir");
    let out_dir = tmp.path().join("wheels");

    let mut sink = VecMessageSink::default();
    let mut msglog = MessageLogger::new(&mut sink);
    let opts = PyPiFetchOptions {
        packages: vec![
            PyPiPackageReq::parse("demo_native==1.2.3").expect("parse"),
            PyPiPackageReq::parse("demo_pure").expect("parse"),
        ],
        platforms: vec!["linux-x64".to_string()],
        python_version: Some("3.11".to_string()),
        out_dir: out_dir.clone(),
        clean: false,
        index_base: server.base_url.clone(),
    };
    let fetched = fetch_pypi_wheels(&mut msglog, &opts).expect("pypi fetch ok");
    assert_eq!(fetched.len(), 2);
    // Must pick manylinux2014 over musllinux!
    assert!(
        out_dir
            .join("demo_native-1.2.3-cp311-cp311-manylinux2014_x86_64.whl")
            .is_file()
    );
    assert!(out_dir.join("demo_pure-0.5.0-py3-none-any.whl").is_file());

    // Corrupted SHA-256 must fail and leave no partial file behind.
    let mut sink_err = VecMessageSink::default();
    let mut msglog_err = MessageLogger::new(&mut sink_err);
    let bad_opts = PyPiFetchOptions {
        packages: vec![PyPiPackageReq::parse("corrupt_pkg").expect("parse")],
        platforms: vec!["linux-x64".to_string()],
        python_version: None,
        out_dir: out_dir.clone(),
        clean: false,
        index_base: server.base_url.clone(),
    };
    let err = fetch_pypi_wheels(&mut msglog_err, &bad_opts).unwrap_err();
    assert!(err.contains("SHA-256 mismatch"), "unexpected err: {err}");
    assert!(!out_dir.join("corrupt_pkg-1.0.0-py3-none-any.whl").exists());
}
