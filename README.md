# bext-rs (`bext`)

Standalone, zero-runtime-dependency pure-Rust CLI, library, and reusable GitHub Action implementing Blender's offline extension pipeline **1:1** against Blender's official `bl_pkg/cli/blender_ext.py`, plus unified wheel fetching for multi-platform Blender extensions.

## Subcommands

- `bext validate` — Strict `blender_manifest.toml` validation (directory or `.zip` archive), built-in official Blender tags validation, and add-on structure checks.
- `bext build` — Reproducible extension packaging with full gitignore-compatible `PathPatternMatch`, `--split-platforms` wheel filtering, `[build.generated]` TOML injection, smart compression (`ZIP_STORED` for `.whl`/archives, `DEFLATED` level 9 for everything else), and atomic writes.
- `bext server-generate` — Static extension repository `index.json` (v1) and optional `index.html` generation with `sha256:` hashes, `python_versions` inference from bundled wheels, `blender_repo.toml` blocklist support, and duplicate platform/Blender/Python conflict detection.
- `bext fetch-wheels` — Unified wheel resolver & downloader for **GitHub Releases** (`latest`, `prerelease`, `tag-prefix:<prefix>`, exact/rolling tags like `ci-latest`, `--fallback-release`, recency deduplication) and **PyPI** (`pkg` / `pkg==version`, SHA-256 verified, glibc/manylinux preference), with optional `--sync-manifest`.
- `bext sync-wheels` — Deterministically synchronizes `wheels = [...]` in `blender_manifest.toml` from `wheels/*.whl` on disk.
- `--output-type TEXT|JSON|JSON_0` — Full compatibility with Blender's structured machine-readable event stream (`["STATUS", ...]`, `["WARN", ...]`, `["ERROR", ...]`, `["FATAL_ERROR", ...]`).

## CLI Usage

```bash
# Validate a source directory or built .zip archive
bext validate .
bext validate ./dist/my_ext-1.0.0-linux_x64.zip --output-type=JSON

# Fetch wheels from a GitHub Release (rolling or tagged) + PyPI and sync manifest
bext fetch-wheels \
  --github-repo MoziToolKit/libmozitoolkit \
  --release ci-latest \
  --dist libmtk_py,libmtk_blender_dna,libmtk_selector \
  --platforms manifest \
  --clean \
  --sync-manifest

bext fetch-wheels \
  --pypi pillow==11.1.0,numpy==2.2.3 \
  --python-version 3.11 \
  --platforms manifest \
  --sync-manifest

# Build per-platform split archives
bext build --source-dir . --output-dir dist --split-platforms --verbose

# Generate static repository index.json (and optional index.html)
bext server-generate --repo-dir dist --html --output-type=JSON
```

## Reusable GitHub Action

Reference `bext-rs` directly in any Blender extension repository — no Blender binary download required:

```yaml
# 1) Fetch wheels + sync manifest + split-platform build in one step
- uses: arasaka-ltd/bext-rs@v0.1.0
  with:
    command: build
    source-dir: .
    output-dir: dist
    split-platforms: "true"
    github-repo: MoziToolKit/libmozitoolkit
    github-release: ci-latest
    github-dists: libmtk_py,libmtk_blender_dna,libmtk_selector
    wheels-platforms: manifest
    clean-wheels: "true"
    sync-manifest: "true"
    token: ${{ github.token }}

# 2) Or just install `bext` onto PATH for custom scripts (`build.py` / `publish_cdn.py`)
- uses: arasaka-ltd/bext-rs@v0.1.0
  with:
    command: setup
```

## Verification

```bash
cargo fmt --all -- --check
python3 tools/ci_guardrails.py
cargo clippy --workspace --all-targets -- -D warnings
BEXT_REQUIRE_BLENDER_ORACLE=1 cargo test --workspace --no-fail-fast
```

## License

GPL-3.0-or-later
