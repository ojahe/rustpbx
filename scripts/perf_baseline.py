#!/usr/bin/env python3
"""RFC 7501 / RFC 7502 style SIP performance summary and baseline gate.

Computes CPS (calls per second), answer rate, setup-latency percentiles
(p50/p95/p99) and call-duration percentiles from call-level JSONL samples,
then compares them against a baseline JSON. The percentile method is
nearest-rank (matching RFC 7502 reporting conventions).

Sample JSONL line (one call attempt per line):
    {"start_ms": 1700000000000, "answered_ms": 1700000000420,
     "ended_ms": 1700000030000}

`answered_ms` may be null for unanswered attempts.

Usage:
    python3 scripts/perf_baseline.py --self-test
    python3 scripts/perf_baseline.py --input samples.jsonl --baseline regression/scripts/perf_baseline.json
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

DEFAULT_BASELINE = Path(__file__).resolve().parent.parent / "regression" / "scripts" / "perf_baseline.json"


def percentile(sorted_values: list[float], pct: float) -> float | None:
    """Nearest-rank percentile (pct in 0..=100)."""
    if not sorted_values:
        return None
    if pct <= 0:
        return sorted_values[0]
    if pct >= 100:
        return sorted_values[-1]
    rank = math.ceil((pct / 100.0) * len(sorted_values))
    rank = max(1, min(rank, len(sorted_values)))
    return sorted_values[rank - 1]


def summarize(samples: list[dict]) -> dict:
    if not samples:
        raise ValueError("no samples")
    offered = len(samples)
    answered_samples = [s for s in samples if s.get("answered_ms") is not None]
    setup_ms = sorted(float(s["answered_ms"]) - float(s["start_ms"]) for s in answered_samples)
    duration_s = sorted(
        (float(s["ended_ms"]) - float(s["start_ms"])) / 1000.0
        for s in samples
        if s.get("ended_ms") is not None
    )
    window_start = min(float(s["start_ms"]) for s in samples)
    window_end = max(float(s["start_ms"]) for s in samples)
    window_secs = max((window_end - window_start) / 1000.0, 0.001)
    answered = len(answered_samples)
    return {
        "offered": offered,
        "answered": answered,
        "answer_rate": answered / offered,
        "window_secs": round(window_secs, 3),
        "cps": round(offered / window_secs, 3),
        "setup_ms": {
            "p50": percentile(setup_ms, 50),
            "p95": percentile(setup_ms, 95),
            "p99": percentile(setup_ms, 99),
        },
        "duration_secs": {
            "p50": percentile(duration_s, 50),
            "p95": percentile(duration_s, 95),
            "p99": percentile(duration_s, 99),
        },
    }


def check_baseline(summary: dict, baseline: dict) -> list[str]:
    failures: list[str] = []
    if baseline.get("min_cps") is not None and summary["cps"] < baseline["min_cps"]:
        failures.append(f"cps {summary['cps']} < min_cps {baseline['min_cps']}")
    if (
        baseline.get("min_answer_rate") is not None
        and summary["answer_rate"] < baseline["min_answer_rate"]
    ):
        failures.append(
            f"answer_rate {summary['answer_rate']:.3f} < min_answer_rate {baseline['min_answer_rate']}"
        )
    for pct in ("p50", "p95", "p99"):
        limit = baseline.get(f"max_{pct}_setup_ms")
        value = summary["setup_ms"].get(pct)
        if limit is not None and (value is None or value > limit):
            failures.append(f"setup {pct} {value} > max_{pct}_setup_ms {limit}")
        limit = baseline.get(f"max_{pct}_duration_secs")
        value = summary["duration_secs"].get(pct)
        if limit is not None and (value is None or value > limit):
            failures.append(f"duration {pct} {value} > max_{pct}_duration_secs {limit}")
    return failures


def self_test(baseline_path: Path) -> int:
    # Percentile sanity: nearest-rank over 1..=100.
    ordered = [float(i) for i in range(1, 101)]
    assert percentile(ordered, 50) == 50.0
    assert percentile(ordered, 95) == 95.0
    assert percentile(ordered, 99) == 99.0
    assert percentile(ordered, 100) == 100.0
    assert percentile([], 50) is None

    # Synthetic run: 100 calls over 2 seconds (50 CPS), 400ms setup, 30s calls.
    samples = []
    base = 1_700_000_000_000
    for i in range(100):
        start = base + (i * 20)  # 100 calls spread over 2s window
        samples.append({"start_ms": start, "answered_ms": start + 400, "ended_ms": start + 30_000})
    summary = summarize(samples)
    assert summary["offered"] == 100
    assert summary["answered"] == 100
    assert abs(summary["cps"] - 50.5) < 0.1
    assert summary["setup_ms"]["p50"] == 400.0
    assert summary["setup_ms"]["p99"] == 400.0
    assert abs(summary["duration_secs"]["p50"] - 30.0) < 0.01

    # Unanswered calls only affect answer rate, not setup latency.
    mixed = [
        {"start_ms": 0, "answered_ms": 100, "ended_ms": 1000},
        {"start_ms": 0, "answered_ms": None, "ended_ms": 1000},
    ]
    mixed_summary = summarize(mixed)
    assert mixed_summary["answer_rate"] == 0.5
    assert mixed_summary["setup_ms"]["p50"] == 100.0

    failing = check_baseline(
        summary,
        {
            "min_cps": 60,
            "min_answer_rate": 0.99,
            "max_p50_setup_ms": 100,
            "max_p99_setup_ms": 200,
            "max_p50_duration_secs": 20,
        },
    )
    assert len(failing) == 4, failing
    assert check_baseline(summary, json.loads(baseline_path.read_text())) == []
    print("OK: perf_baseline self-test passed")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--input", type=Path)
    parser.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        return self_test(args.baseline)
    if args.input is None:
        parser.error("--input is required unless --self-test is used")

    samples = []
    for line_no, line in enumerate(args.input.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line:
            continue
        try:
            sample = json.loads(line)
            float(sample["start_ms"])
            float(sample["ended_ms"])
        except (json.JSONDecodeError, KeyError, TypeError, ValueError) as exc:
            print(f"{args.input}:{line_no}: invalid sample: {exc}", file=sys.stderr)
            return 2
        samples.append(sample)

    summary = summarize(samples)
    baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
    failures = check_baseline(summary, baseline)
    if args.json:
        print(json.dumps({"summary": summary, "failures": failures}, indent=2))
    else:
        print(json.dumps(summary, indent=2))
    if failures:
        print("BASELINE FAILURES:", file=sys.stderr)
        for failure in failures:
            print(f"  - {failure}", file=sys.stderr)
        return 1
    if not args.json:
        print("OK: within baseline")
    return 0


if __name__ == "__main__":
    sys.exit(main())
