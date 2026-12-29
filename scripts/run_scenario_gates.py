#!/usr/bin/env python3
"""Scenario gates for G-22 / G-20.

Validates `regression/scripts/scenario_gates.json` against the test sources (every
listed test must exist in the file and be wired into the aggregated
`e2e_core` binary), and optionally runs the selected scenarios through the
`e2e_core` test target.

Usage:
    python3 scripts/run_scenario_gates.py --self-test
    python3 scripts/run_scenario_gates.py --check-manifest
    python3 scripts/run_scenario_gates.py --run [--scenario dtmf] [--json]
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_MANIFEST = ROOT / "regression" / "scripts" / "scenario_gates.json"
E2E_CORE = ROOT / "tests" / "e2e_core.rs"


def load_manifest(path: Path) -> dict:
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("manifest root must be an object")
    scenarios = data.get("scenarios")
    if not isinstance(scenarios, list) or not scenarios:
        raise ValueError("manifest must contain a non-empty 'scenarios' list")
    return data


def normalize_test_name(name: str, binary: str) -> str:
    prefix = f"{binary}::"
    if name.startswith(prefix):
        return name[len(prefix):]
    return name


def validate_manifest(manifest: dict, root: Path = ROOT) -> list[str]:
    """Return a list of problems; empty means the manifest is valid."""
    problems: list[str] = []
    binary = manifest.get("test_binary", "e2e_core")
    scenarios = manifest.get("scenarios", [])
    if not isinstance(scenarios, list) or not scenarios:
        return ["manifest has no scenarios"]

    seen_ids: set[str] = set()
    seen_tests: set[str] = set()
    binary_source = root / "tests" / f"{binary}.rs"
    binary_text = binary_source.read_text(encoding="utf-8") if binary_source.exists() else ""
    if not binary_text:
        problems.append(f"aggregated test target source missing: {binary_source}")

    for scenario in scenarios:
        sid = scenario.get("id", "")
        if not sid:
            problems.append("scenario without id")
        elif sid in seen_ids:
            problems.append(f"duplicate scenario id: {sid}")
        seen_ids.add(sid)
        tests = scenario.get("tests")
        if not isinstance(tests, list) or not tests:
            problems.append(f"scenario {sid}: no tests")
            continue
        for entry in tests:
            raw_name = entry.get("name", "")
            rel_file = entry.get("file", "")
            if not raw_name or not rel_file:
                problems.append(f"scenario {sid}: entry missing name/file: {entry}")
                continue
            name = normalize_test_name(raw_name, binary)
            if name in seen_tests:
                problems.append(f"scenario {sid}: duplicate test {name}")
                seen_tests.add(name)

            test_file = root / rel_file
            if not test_file.exists():
                problems.append(f"scenario {sid}: file not found: {rel_file}")
                continue

            parts = name.split("::")
            if len(parts) < 2:
                problems.append(f"scenario {sid}: test name must include module path: {raw_name}")
                continue
            fn_name = parts[-1]
            source = test_file.read_text(encoding="utf-8")
            if not re.search(rf"\b(?:async\s+)?fn\s+{re.escape(fn_name)}\s*\(", source):
                problems.append(f"scenario {sid}: `{fn_name}` not defined in {rel_file}")

            # Expect `suite::module::fn`: verify the suite root declares the
            # module with a #[path] that resolves to the listed file, and that
            # the aggregated binary embeds the suite root.
            if len(parts) >= 3:
                suite, module = parts[0], parts[1]
                suite_file = root / "tests" / f"{suite}.rs"
                if not suite_file.exists():
                    problems.append(f"scenario {sid}: suite file missing: tests/{suite}.rs")
                else:
                    suite_text = suite_file.read_text(encoding="utf-8")
                    mod_decl = re.search(
                        rf"#\[path\s*=\s*\"[^\"]*{re.escape(module)}\.rs\"\]\s*mod\s+{re.escape(module)}\s*;|"
                        rf"\bmod\s+{re.escape(module)}\s*;",
                        suite_text,
                    )
                    if not mod_decl:
                        problems.append(
                            f"scenario {sid}: tests/{suite}.rs does not declare mod {module}"
                        )
                    if f'mod {suite};' not in binary_text and f'#[path = "{suite}.rs"]\nmod {suite};' not in binary_text:
                        if f"mod {suite};" not in binary_text:
                            problems.append(
                                f"scenario {sid}: tests/{binary}.rs does not include suite {suite}"
                            )
            expected_rel = f"tests/{parts[0]}/{parts[1]}.rs" if len(parts) >= 3 else None
            if expected_rel and expected_rel != rel_file:
                problems.append(
                    f"scenario {sid}: file `{rel_file}` does not match test path `{raw_name}` (expected {expected_rel})"
                )
    return problems


def flatten_tests(manifest: dict, scenario_ids: list[str] | None = None) -> list[tuple[str, str, str]]:
    binary = manifest.get("test_binary", "e2e_core")
    selected = []
    for scenario in manifest.get("scenarios", []):
        if scenario_ids and scenario["id"] not in scenario_ids:
            continue
        for entry in scenario.get("tests", []):
            name = normalize_test_name(entry["name"], binary)
            selected.append((scenario["id"], name, entry.get("file", "")))
    return selected


def self_test(manifest_path: Path) -> int:
    manifest = load_manifest(manifest_path)
    problems = validate_manifest(manifest)
    if problems:
        for problem in problems:
            print(f"ERROR: {problem}", file=sys.stderr)
        return 1
    # Ensure the validator catches a missing function.
    broken = json.loads(json.dumps(manifest))
    broken["scenarios"][0]["tests"][0]["name"] = "proxy_flow::test_dtmf_e2e::does_not_exist"
    assert validate_manifest(broken), "validator failed to detect a missing test function"
    broken_file = json.loads(json.dumps(manifest))
    broken_file["scenarios"][0]["tests"][0]["file"] = "tests/proxy_flow/missing.rs"
    assert validate_manifest(broken_file), "validator failed to detect a missing file"
    print(
        f"OK: scenario manifest self-test passed "
        f"({len(manifest['scenarios'])} scenarios, {len(flatten_tests(manifest))} tests)"
    )
    return 0


def run_scenario(
    scenario_id: str,
    tests: list[tuple[str, str, str]],
    manifest: dict,
    binary_path: Path | None,
    cargo_target: str,
) -> dict:
    binary = manifest.get("test_binary", "e2e_core")
    results = []
    for _, test_name, _ in tests:
        if binary_path is not None:
            cmd = [str(binary_path), "--exact", test_name, "--test-threads=1", "--nocapture"]
        else:
            cmd = [
                "cargo",
                "test",
                "--offline",
                "--test",
                binary,
                "--",
                "--exact",
                test_name,
                "--test-threads=1",
                "--nocapture",
            ]
        print(f"RUN [{scenario_id}] {test_name}", file=sys.stderr)
        proc = subprocess.run(cmd, cwd=cargo_target)
        results.append(
            {
                "name": test_name,
                "returncode": proc.returncode,
                "passed": proc.returncode == 0,
            }
        )
    return {"id": scenario_id, "tests": results, "passed": all(r["passed"] for r in results)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--check-manifest", action="store_true")
    parser.add_argument("--run", action="store_true")
    parser.add_argument("--scenario", action="append", default=[])
    parser.add_argument("--binary", type=Path, help="prebuilt e2e_core test binary")
    parser.add_argument("--cargo-root", type=Path, default=ROOT)
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    if args.self_test:
        return self_test(args.manifest)

    manifest = load_manifest(args.manifest)
    problems = validate_manifest(manifest)
    if problems:
        for problem in problems:
            print(f"ERROR: {problem}", file=sys.stderr)
        return 1
    if args.check_manifest or not args.run:
        if args.json:
            print(
                json.dumps(
                    {
                        "manifest": str(args.manifest),
                        "scenarios": [
                            {"id": s["id"], "tests": len(s["tests"])}
                            for s in manifest["scenarios"]
                        ],
                        "ok": True,
                    },
                    indent=2,
                )
            )
        else:
            print(
                f"OK: manifest valid "
                f"({len(manifest['scenarios'])} scenarios, {len(flatten_tests(manifest))} tests)"
            )
        return 0

    selected_ids = args.scenario or [s["id"] for s in manifest["scenarios"]]
    known_ids = {s["id"] for s in manifest["scenarios"]}
    unknown = [sid for sid in selected_ids if sid not in known_ids]
    if unknown:
        print(f"ERROR: unknown scenario id(s): {', '.join(unknown)}", file=sys.stderr)
        return 2

    outcomes = []
    for sid in selected_ids:
        tests = flatten_tests(manifest, [sid])
        outcomes.append(run_scenario(sid, tests, manifest, args.binary, str(args.cargo_root)))

    report = {
        "manifest": str(args.manifest),
        "scenarios": outcomes,
        "passed": all(outcome["passed"] for outcome in outcomes),
    }
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2), encoding="utf-8")
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        for outcome in outcomes:
            status = "PASS" if outcome["passed"] else "FAIL"
            print(f"{status} {outcome['id']}")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
