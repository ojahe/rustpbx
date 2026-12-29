#!/usr/bin/env python3
"""Convert a SIPp `-trace_msg` log into call-level perf JSONL samples.

Output lines match `scripts/perf_baseline.py`:

    {"start_ms": <epoch ms>, "answered_ms": <epoch ms or null>, "ended_ms": <epoch ms>}

Per Call-ID:
- `start_ms`: timestamp of the first sent INVITE.
- `answered_ms`: timestamp of the first received `200 OK` for the INVITE
  (retransmissions ignored); `null` when the call was never answered.
- `ended_ms`: timestamp of the last message observed for the Call-ID (e.g. the
  `200 OK` for BYE, or the final failure response for an unanswered call).

Usage:
    python3 scripts/bench_to_perf_samples.py --input uac_invite_41_messages.log \
        --output samples.jsonl
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from datetime import datetime
from pathlib import Path

BLOCK_HEADER = re.compile(r"^-{5,}\s+(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?)\s*$")
DIRECTION = re.compile(r"^UDP message (sent|received) \[\d+\] bytes:\s*$")


def parse_timestamp_ms(raw: str) -> int:
    return int(datetime.fromisoformat(raw).timestamp() * 1000)


def parse_header(message: str, name: str) -> str | None:
    match = re.search(rf"^{re.escape(name)}:\s*(.+?)\s*$", message, re.M | re.I)
    return match.group(1) if match else None


def first_line(message: str) -> str:
    for line in message.splitlines():
        if line.strip():
            return line.strip()
    return ""


def parse_log(text: str) -> list[dict]:
    lines = text.splitlines()
    calls: dict[str, dict] = {}
    order: list[str] = []
    current_ts: int | None = None
    current_dir: str | None = None
    body: list[str] = []

    def flush() -> None:
        nonlocal body
        if current_ts is None or current_dir is None or not body:
            body = []
            return
        message = "\n".join(body)
        body = []
        call_id = parse_header(message, "Call-ID")
        cseq = parse_header(message, "CSeq")
        if not call_id or not cseq:
            return
        cseq_parts = cseq.split()
        method = cseq_parts[-1].upper() if cseq_parts else ""
        head = first_line(message)
        record = calls.get(call_id)
        if record is None:
            record = {
                "start_ms": None,
                "answered_ms": None,
                "ended_ms": None,
            }
            calls[call_id] = record
            order.append(call_id)
        if head.upper().startswith("INVITE ") and current_dir == "sent":
            if record["start_ms"] is None:
                record["start_ms"] = current_ts
        if (
            current_dir == "received"
            and head.startswith("SIP/2.0 200")
            and method == "INVITE"
            and record["answered_ms"] is None
        ):
            record["answered_ms"] = current_ts
        # Any later message for this call advances its end timestamp.
        if record["ended_ms"] is None or current_ts >= record["ended_ms"]:
            record["ended_ms"] = current_ts

    for line in lines:
        header = BLOCK_HEADER.match(line)
        if header:
            flush()
            current_ts = parse_timestamp_ms(header.group(1))
            current_dir = None
            continue
        direction = DIRECTION.match(line)
        if direction:
            current_dir = direction.group(1)
            continue
        if current_ts is not None and current_dir is not None:
            body.append(line)
    flush()

    samples = []
    for call_id in order:
        record = calls[call_id]
        if record["start_ms"] is None:
            continue
        ended_ms = record["ended_ms"]
        if ended_ms is None:
            ended_ms = record["answered_ms"] or record["start_ms"]
        samples.append(
            {
                "start_ms": record["start_ms"],
                "answered_ms": record["answered_ms"],
                "ended_ms": ended_ms,
            }
        )
    samples.sort(key=lambda sample: (sample["start_ms"], sample["ended_ms"]))
    return samples


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--input", type=Path, help="SIPp `-trace_msg` log file")
    parser.add_argument("--output", type=Path, help="output JSONL (default stdout)")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        fixture = """

----------------------------------------------- 2026-01-01T00:00:01.000000
UDP message sent [200] bytes:

INVITE sip:alice@127.0.0.1 SIP/2.0
Call-ID: call-1
CSeq: 1 INVITE

----------------------------------------------- 2026-01-01T00:00:01.050000
UDP message sent [220] bytes:

INVITE sip:alice@127.0.0.1 SIP/2.0
Call-ID: call-1
CSeq: 2 INVITE

----------------------------------------------- 2026-01-01T00:00:01.120000
UDP message received [300] bytes:

SIP/2.0 200 OK
Call-ID: call-1
CSeq: 2 INVITE

----------------------------------------------- 2026-01-01T00:00:06.120000
UDP message received [200] bytes:

SIP/2.0 200 OK
Call-ID: call-1
CSeq: 3 BYE

----------------------------------------------- 2026-01-01T00:00:02.000000
UDP message sent [200] bytes:

INVITE sip:alice@127.0.0.1 SIP/2.0
Call-ID: call-2
CSeq: 1 INVITE

----------------------------------------------- 2026-01-01T00:00:02.100000
UDP message received [200] bytes:

SIP/2.0 503 Service Unavailable
Call-ID: call-2
CSeq: 1 INVITE
"""
        samples = parse_log(fixture)
        assert len(samples) == 2, samples
        first, second = samples
        assert first["answered_ms"] - first["start_ms"] == 120, first
        assert first["ended_ms"] - first["start_ms"] == 5120, first
        assert second["answered_ms"] is None, second
        assert second["ended_ms"] - second["start_ms"] == 100, second
        print("OK: bench_to_perf_samples self-test passed")
        return 0

    if args.input is None:
        parser.error("--input is required unless --self-test is used")
    text = args.input.read_text(encoding="utf-8", errors="replace")
    samples = parse_log(text)
    if not samples:
        print(f"{args.input}: no calls found", file=sys.stderr)
        return 2
    payload = "".join(json.dumps(sample) + "\n" for sample in samples)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(payload, encoding="utf-8")
    else:
        sys.stdout.write(payload)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
