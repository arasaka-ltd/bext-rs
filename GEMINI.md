# GEMINI.md - bext-rs Architecture & Development Rules

`bext-rs` is a standalone, pure-Rust CLI, library, and reusable GitHub Action that implements Blender's offline extension tooling (`validate`, `build`, `server-generate`) 1:1 against Blender's authoritative source code, plus unified wheel resolution (`fetch-wheels` from GitHub Releases / PyPI and `sync-wheels`) so Blender extension CI/CD pipelines never need to download a full Blender binary just to validate, package, or index extensions.

---

## 1. Authoritative Reference (Source-as-SSOT)

Every validation rule, path pattern semantics, wheel platform mapping, `[build.generated]` TOML injection, ZIP compression policy, `index.json` schema, duplicate conflict detector, and `TEXT` / `JSON` / `JSON_0` message protocol MUST match Blender's upstream source 1:1:

- `../blender/scripts/addons_core/bl_pkg/cli/blender_ext.py`
- `../blender/scripts/addons_core/bl_pkg/bl_extension_cli.py`
- `../blender/scripts/modules/_bpy_internal/extensions/tags.py`
- `../blender/scripts/addons_core/bl_pkg/tests/test_path_pattern_match.py`
- `../blender/scripts/addons_core/bl_pkg/tests/test_cli.py`

Never guess Blender behavior. When `../blender` is present on disk, differential oracle tests execute `python3 ../blender/scripts/addons_core/bl_pkg/cli/blender_ext.py` side-by-side against `bext` and verify identical outputs. Set `BEXT_REQUIRE_BLENDER_ORACLE=1` to make missing oracle sources a hard failure.

---

## 2. Crate Layering

| Layer | Crate | Responsibility | Internal Deps |
| :--- | :--- | :--- | :--- |
| **L0** | `crates/bext-core` | 100% offline pure engine: manifest validation, `PathPatternMatch`, wheel platform/Python version parsing, `sync-wheels`, ZIP builder, `server-generate` index/HTML generator. Zero network, zero `std::env::var`, zero `unsafe`, zero stdout/stderr I/O. | none |
| **L1** | `crates/bext-fetch` | Pure-Rust TLS (`ureq` + `rustls`) wheel resolver for GitHub Releases (`latest`, `prerelease`, `tag-prefix:*`, exact/rolling tag, fallback, recency dedup) and PyPI (`pkg`, `pkg==ver`, SHA-256 verification). Zero `std::env::var`. | `bext-core` |
| **L2** | `crates/bext-cli` | Thin `bext` CLI binary (`clap`), `--output-type=TEXT|JSON|JSON_0` message renderer, env token wiring, exit code mapping. | `bext-core`, `bext-fetch` |

---

## 3. Coding & Safety Rules

- `#![deny(unsafe_code)]` across the entire workspace.
- No `.unwrap()` / `.expect()` in non-test production code (enforced by `tools/ci_guardrails.py`).
- No `pub mod` leaks in crate roots; re-export only intentional public contracts.
- Keep source files focused and under ~500 lines each.
- Use `jiff` for UTC timestamp formatting (never `chrono`).

---

## 4. Mandatory Pre-Push Gate

Run all checks before pushing:

```bash
cargo fmt --all -- --check
python3 tools/ci_guardrails.py
cargo clippy --workspace --all-targets -- -D warnings
BEXT_REQUIRE_BLENDER_ORACLE=1 cargo test --workspace --no-fail-fast
cargo test --workspace --doc --no-fail-fast
```
