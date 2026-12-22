#!/usr/bin/env python3
"""Static architectural guardrails for bext-rs (< 0.5s, stdlib only)."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

ALLOWED_PUB_MOD: dict[str, set[str]] = {}

INTERNAL_DEP_WHITELIST: dict[str, set[str]] = {
    "bext-core": set(),
    "bext-fetch": {"bext-core"},
    "bext-cli": {"bext-core", "bext-fetch"},
}

UNWRAP_WHITELIST: set[str] = set()


def _iter_prod_lines(path: Path) -> list[tuple[int, str]]:
    """Yield (lineno, line) for non-test, non-comment code before #[cfg(test)]."""
    lines = path.read_text(encoding="utf-8").splitlines()
    out: list[tuple[int, str]] = []
    for idx, line in enumerate(lines, start=1):
        stripped = line.strip()
        if stripped.startswith("#[cfg(test)]") or stripped.startswith("#[cfg(all(test"):
            break
        if stripped.startswith("//"):
            continue
        out.append((idx, line))
    return out


def check_pub_mod() -> list[str]:
    violations: list[str] = []
    for lib_rs in sorted(ROOT.glob("crates/*/src/lib.rs")):
        crate_dir = lib_rs.parent.parent.name
        allowed = ALLOWED_PUB_MOD.get(crate_dir, set())
        for lineno, line in _iter_prod_lines(lib_rs):
            m = re.match(r"^\s*pub\s+mod\s+([A-Za-z0-9_]+)\s*;", line)
            if m and m.group(1) not in allowed:
                rel = lib_rs.relative_to(ROOT)
                violations.append(
                    f"{rel}:{lineno}: disallowed `pub mod {m.group(1)};` (keep internal modules private)"
                )
    return violations


def check_internal_dependency_layering() -> list[str]:
    violations: list[str] = []
    proc = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return [f"Cargo.toml:1: cargo metadata failed: {proc.stderr.strip()}"]

    meta = json.loads(proc.stdout)
    workspace_pkgs = {pkg["name"] for pkg in meta.get("packages", [])}
    for pkg in meta.get("packages", []):
        name = pkg["name"]
        if name not in INTERNAL_DEP_WHITELIST:
            violations.append(f"Cargo.toml:1: crate `{name}` missing from INTERNAL_DEP_WHITELIST")
            continue
        allowed = INTERNAL_DEP_WHITELIST[name]
        for dep in pkg.get("dependencies", []):
            if dep.get("kind") is not None:
                continue
            dep_name = dep["name"]
            if dep_name in workspace_pkgs and dep_name not in allowed:
                violations.append(
                    f"{pkg['manifest_path']}:1: crate `{name}` may not depend on `{dep_name}`"
                )
    return violations


def check_unwrap_expect() -> list[str]:
    violations: list[str] = []
    for rs_file in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        rel = str(rs_file.relative_to(ROOT))
        if rel in UNWRAP_WHITELIST or rel.endswith("_tests.rs") or rs_file.name == "tests.rs":
            continue
        for lineno, line in _iter_prod_lines(rs_file):
            if ".unwrap(" in line or ".expect(" in line:
                violations.append(
                    f"{rel}:{lineno}: disallowed `.unwrap(` / `.expect(` in production code"
                )
    return violations


def check_core_no_env_var() -> list[str]:
    violations: list[str] = []
    for rs_file in sorted((ROOT / "crates" / "bext-core" / "src").glob("**/*.rs")):
        rel = str(rs_file.relative_to(ROOT))
        for lineno, line in _iter_prod_lines(rs_file):
            if "env::var(" in line or "env::var_os(" in line:
                violations.append(
                    f"{rel}:{lineno}: core crate must not read host environment variables"
                )
    return violations


def check_no_unsafe() -> list[str]:
    violations: list[str] = []
    for rs_file in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        rel = str(rs_file.relative_to(ROOT))
        for lineno, line in _iter_prod_lines(rs_file):
            if re.search(r"\bunsafe\s*\{", line):
                violations.append(f"{rel}:{lineno}: `unsafe` block is forbidden in bext-rs")
    return violations


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true", help="Emit machine-readable JSON output")
    args = parser.parse_args()

    violations: list[str] = []
    violations.extend(check_pub_mod())
    violations.extend(check_internal_dependency_layering())
    violations.extend(check_unwrap_expect())
    violations.extend(check_core_no_env_var())
    violations.extend(check_no_unsafe())

    if args.json:
        print(json.dumps({"ok": not violations, "violations": violations}, indent=2))
    else:
        if violations:
            for item in violations:
                print(item)
            print(f"\nGuardrails failed with {len(violations)} violation(s).")
        else:
            print("All architectural guardrails passed.")
    return 1 if violations else 0


if __name__ == "__main__":
    sys.exit(main())
