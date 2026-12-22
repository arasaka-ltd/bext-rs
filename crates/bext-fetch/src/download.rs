use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

pub const USER_AGENT: &str = concat!("bext-rs/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadOutcome {
    Cached(u64),
    Downloaded(u64),
}

/// Create a pure-Rust TLS HTTP client agent (using `rustls` + `ring` + `webpki-roots`
/// for clean 6-platform cross-compilation without OpenSSL or CMake/aws-lc-sys).
#[must_use]
pub fn build_http_agent() -> ureq::Agent {
    // `ring` avoids `aws-lc-sys` (CMake/NASM) cross-compilation traps on windows-arm64/macos-x64
    // and keeps the 6-platform release binary self-contained without dynamic OpenSSL.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .timeout_connect(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

/// Compute lowercase hex SHA-256 digest and byte size of a local file.
pub fn file_sha256_and_size(path: &Path) -> Result<(u64, String), String> {
    let mut file =
        File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex_lower(&hasher.finalize())))
}

/// Download a file atomically with optional cache-hit check, bearer token, and SHA-256 verification.
pub fn download_file_verified(
    agent: &ureq::Agent,
    url: &str,
    dest_path: &Path,
    token: Option<&str>,
    expected_sha256: Option<&str>,
    expected_size: Option<u64>,
) -> Result<DownloadOutcome, String> {
    if dest_path.is_file() {
        if let Some(exp_hash) = expected_sha256 {
            if let Ok((size, actual_hash)) = file_sha256_and_size(dest_path)
                && actual_hash.eq_ignore_ascii_case(exp_hash)
            {
                return Ok(DownloadOutcome::Cached(size));
            }
        } else if let Some(exp_size) = expected_size
            && let Ok(meta) = fs::metadata(dest_path)
            && meta.len() == exp_size
        {
            return Ok(DownloadOutcome::Cached(meta.len()));
        }
    }

    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }

    let mut req = agent.get(url).header("User-Agent", USER_AGENT);
    if let Some(tok) = token
        && !tok.is_empty()
    {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }

    let mut resp = req
        .call()
        .map_err(|e| format!("HTTP request failed for {url}: {e}"))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} while downloading {url}"));
    }

    let tmp_name = format!(
        ".{}.tmp",
        dest_path.file_name().map_or_else(
            || "download".to_string(),
            |n| n.to_string_lossy().into_owned()
        )
    );
    let tmp_path = dest_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);

    let result = (|| -> Result<u64, String> {
        let mut out = File::create(&tmp_path)
            .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
        let mut reader = resp.body_mut().as_reader();
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("error reading stream from {url}: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("error writing {}: {e}", tmp_path.display()))?;
            hasher.update(&buf[..n]);
            total += n as u64;
        }
        out.flush()
            .map_err(|e| format!("error flushing {}: {e}", tmp_path.display()))?;
        drop(out);

        if let Some(exp_hash) = expected_sha256 {
            let actual = hex_lower(&hasher.finalize());
            if !actual.eq_ignore_ascii_case(exp_hash) {
                return Err(format!(
                    "SHA-256 mismatch for {}: expected {exp_hash}, got {actual}",
                    dest_path.display()
                ));
            }
        }
        Ok(total)
    })();

    let total = match result {
        Ok(n) => n,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    if let Err(err) = fs::rename(&tmp_path, dest_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to move {} -> {}: {err}",
            tmp_path.display(),
            dest_path.display()
        ));
    }

    Ok(DownloadOutcome::Downloaded(total))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
