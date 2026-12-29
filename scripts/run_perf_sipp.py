#!/usr/bin/env python3
"""SIPp-based RFC 7501/7502 perf sample capture + baseline calibration helper.

Runs `rounds` independent SIPp UAC load rounds (`tests/sipp-bench/uac_invite.xml`,
Digest auth, 5 s held call) against a real `rustpbx` process and a mixed-mode
SIPp UAS (`uas_register.xml` + `alice_uas.xml` with PCMU pcap playback), then
converts each round's `-trace_msg` log into call-level JSONL via
`scripts/bench_to_perf_samples.py` and (optionally) evaluates it against
`scripts/perf_baseline.py` / `regression/scripts/perf_baseline.json`.

The load endpoints use distinct 127/8 loopback addresses (default
`127.0.0.2` for the UAS and `127.0.0.3` for the UAC) to avoid same-IP RTP relay
ambiguity.  Native SIPp is required.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SIPP_DIR = ROOT / "tests" / "sipp-bench"
PCAP = SIPP_DIR / "g711u_5s.pcap"
PASSWORD = "123456"

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bench_to_perf_samples import parse_log  # noqa: E402


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def pick_tcp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def pick_udp_port(host: str) -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind((host, 0))
        return sock.getsockname()[1]


def pick_rtp_range(width: int = 2000) -> int:
    for _ in range(200):
        base = pick_udp_port("0.0.0.0")
        if base < 1024 or base + width >= 65000:
            continue
        sockets = []
        try:
            for port in range(base, base + 200):
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.bind(("0.0.0.0", port))
                sockets.append(sock)
        except OSError:
            continue
        finally:
            for sock in sockets:
                sock.close()
        return base
    raise SystemExit("could not find a free RTP port range")


def find_binary(explicit: str | None) -> Path:
    candidates = []
    if explicit:
        candidates.append(Path(explicit))
    if os.environ.get("RUSTPBX_BIN"):
        candidates.append(Path(os.environ["RUSTPBX_BIN"]))
    for rel in (
        "target/release/rustpbx",
        "target/debug/rustpbx",
        "target/release/rustpbx.exe",
        "target/debug/rustpbx.exe",
    ):
        candidates.append(ROOT / rel)
    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve()
    raise SystemExit("rustpbx binary not found; pass --bin <path>")


def find_sipp(explicit: str | None) -> Path:
    candidates = []
    if explicit:
        candidates.append(Path(explicit))
    if os.environ.get("SIPP_BIN"):
        candidates.append(Path(os.environ["SIPP_BIN"]))
    found = shutil.which("sipp")
    if found:
        candidates.append(Path(found))
    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve()
    raise SystemExit("sipp binary not found; pass --sipp <path> or set SIPP_BIN")


def render_config(
    *, http_port: int, sip_port: int, rtp_base: int, rustpbx_ip: str
) -> str:
    return f'''http_addr = "{rustpbx_ip}:{http_port}"
database_url = "sqlite://pbx.db?mode=rwc"
log_level = "warn"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 1999}
instance_id = "perf-sipp"

[proxy]
addr = "{rustpbx_ip}"
udp_port = {sip_port}
media_proxy = "all"
enable_latching = false
ensure_user = false
modules = ["auth", "registrar", "call"]

[[proxy.user_backends]]
type = "memory"
users = [
    {{ username = "bob", password = "{PASSWORD}" }},
    {{ username = "alice", password = "{PASSWORD}" }},
]

[ami]
allows = ["127.0.0.1"]

[console]
session_secret = "perf-sipp-console-secret-0123456789"

[rwi]
'''


def http_healthy(host: str, port: int) -> bool:
    try:
        with urllib.request.urlopen(f"http://{host}:{port}/ami/v1/health", timeout=1.0) as response:
            return response.status == 200
    except (urllib.error.URLError, OSError, TimeoutError):
        return False


def wait_until(predicate, timeout: float, interval: float = 0.2) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if predicate():
            return True
        time.sleep(interval)
    return predicate()


def terminate_process(proc: subprocess.Popen | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=8)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


def environment_info() -> dict:
    memory_mb = None
    try:
        page_size = os.sysconf("SC_PAGE_SIZE")
        pages = os.sysconf("SC_PHYS_PAGES")
        memory_mb = int(page_size * pages / (1024 * 1024))
    except (ValueError, OSError, AttributeError):
        pass
    return {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "cpu_count": os.cpu_count(),
        "memory_mb": memory_mb,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", help="rustpbx binary (default target/release|debug/rustpbx)")
    parser.add_argument("--sipp", help="native sipp binary (default PATH / SIPP_BIN)")
    parser.add_argument("--rounds", type=int, default=3, help="load rounds (default 3)")
    parser.add_argument("--total", type=int, default=100, help="calls per round (default 100)")
    parser.add_argument("--cps", type=int, default=50, help="offered calls per second (default 50)")
    parser.add_argument("--rustpbx-ip", default="127.0.0.1")
    parser.add_argument("--alice-ip", default="127.0.0.2")
    parser.add_argument("--bob-ip", default="127.0.0.3")
    parser.add_argument("--timeout", type=float, default=180.0, help="per-round timeout seconds")
    parser.add_argument("--workdir", help="run directory (default target/perf-sipp/run-<stamp>)")
    parser.add_argument(
        "--baseline",
        help="baseline JSON; when provided, each round is checked with scripts/perf_baseline.py",
    )
    parser.add_argument("--report", help="report JSON path (default <workdir>/report.json)")
    args = parser.parse_args()

    if args.rounds < 1:
        raise SystemExit("--rounds must be >= 1")
    if args.total < 1 or args.cps < 1:
        raise SystemExit("--total and --cps must be >= 1")
    if not PCAP.is_file():
        raise SystemExit(f"missing pcap fixture: {PCAP}")

    stamp = time.strftime("%Y%m%d-%H%M%S")
    workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "perf-sipp" / f"run-{stamp}"
    workdir.mkdir(parents=True, exist_ok=True)
    report_path = Path(args.report).resolve() if args.report else workdir / "report.json"

    binary = find_binary(args.bin)
    sipp = find_sipp(args.sipp)
    baseline = Path(args.baseline).resolve() if args.baseline else None

    http_port = pick_tcp_port()
    sip_port = pick_udp_port(args.rustpbx_ip)
    alice_port = pick_udp_port(args.alice_ip)
    rtp_base = pick_rtp_range()

    alice_uas_path = workdir / "alice_uas.xml"
    alice_uas_path.write_text(
        (SIPP_DIR / "alice_uas.xml")
        .read_text(encoding="utf-8")
        .replace("/scenarios/g711u_5s.pcap", str(PCAP)),
        encoding="utf-8",
    )
    config_path = workdir / "config.toml"
    config_path.write_text(
        render_config(
            http_port=http_port,
            sip_port=sip_port,
            rtp_base=rtp_base,
            rustpbx_ip=args.rustpbx_ip,
        ),
        encoding="utf-8",
    )

    log(f"rustpbx binary: {binary}")
    log(f"sipp binary: {sipp}")
    log(f"workdir: {workdir}")
    log(f"plan: rounds={args.rounds} total={args.total} cps={args.cps}")

    check = subprocess.run(
        [str(binary), "--conf", str(config_path), "check-config"],
        cwd=workdir,
        capture_output=True,
        text=True,
        timeout=60,
    )
    (workdir / "check-config.log").write_text(
        check.stdout + check.stderr, encoding="utf-8", errors="replace"
    )
    if check.returncode != 0:
        log("FAIL check-config")
        print(check.stdout + check.stderr, file=sys.stderr)
        return 1

    rustpbx_proc: subprocess.Popen | None = None
    alice_pid: int | None = None
    rounds: list[dict] = []
    failures: list[str] = []
    started_wall = time.time()

    try:
        with open(workdir / "rustpbx.log", "wb") as log_handle:
            rustpbx_proc = subprocess.Popen(
                [str(binary), "--conf", str(config_path)],
                cwd=workdir,
                stdout=log_handle,
                stderr=subprocess.STDOUT,
            )
        if not wait_until(lambda: http_healthy(args.rustpbx_ip, http_port), timeout=30, interval=0.3):
            raise RuntimeError("rustpbx did not become healthy; see rustpbx.log")
        log(f"rustpbx healthy http={http_port} sip=udp/{args.rustpbx_ip}:{sip_port}")

        alice_console = workdir / "alice_console.log"
        with open(alice_console, "wb") as alice_out:
            alice_proc = subprocess.Popen(
                [
                    str(sipp),
                    "-sf", str(SIPP_DIR / "uas_register.xml"),
                    "-rxsf", str(alice_uas_path),
                    "-i", args.alice_ip,
                    "-p", str(alice_port),
                    "-au", "alice",
                    "-ap", PASSWORD,
                    "-m", "1",
                    "-l", "1000",
                    "-trace_msg",
                    "-trace_err",
                    "-bg",
                    "-trace_screen",
                    f"{args.rustpbx_ip}:{sip_port}",
                ],
                cwd=workdir,
                stdout=alice_out,
                stderr=subprocess.STDOUT,
            )
        alice_proc.wait(timeout=10)
        pid_match = re.search(r"PID=\[(\d+)\]", alice_console.read_text(encoding="utf-8", errors="replace"))
        if not pid_match:
            raise RuntimeError("alice SIPp background PID not found")
        alice_pid = int(pid_match.group(1))
        log(f"alice SIPp UAS started pid={alice_pid} addr=udp/{args.alice_ip}:{alice_port}")

        # Wait for the Digest REGISTER 200 before offering load.
        def registered() -> bool:
            for path in sorted(workdir.glob("uas_register_*_messages.log")):
                text = path.read_text(encoding="utf-8", errors="replace")
                if "SIP/2.0 200 OK" in text and "CSeq: 2 REGISTER" in text:
                    return True
            return False

        if not wait_until(registered, timeout=15, interval=0.2):
            raise RuntimeError("alice REGISTER did not complete before load")

        for index in range(1, args.rounds + 1):
            round_dir = workdir / f"round{index}"
            round_dir.mkdir(parents=True, exist_ok=True)
            bob_port = pick_udp_port(args.bob_ip)
            bob_console = round_dir / "bob_console.log"
            bob_cmd = [
                str(sipp),
                "-sf", str(SIPP_DIR / "uac_invite.xml"),
                "-i", args.bob_ip,
                "-p", str(bob_port),
                "-s", "alice",
                "-au", "bob",
                "-ap", PASSWORD,
                f"{args.rustpbx_ip}:{sip_port}",
                "-m", str(args.total),
                "-r", str(args.cps),
                "-l", str(max(args.total * 2, 200)),
                "-trace_msg",
                "-trace_err",
                "-trace_stat",
                "-fd", "1",
                "-trace_screen",
            ]
            log(f"round {index}/{args.rounds}: bob total={args.total} cps={args.cps} port={bob_port}")
            round_started = time.time()
            try:
                result = subprocess.run(
                    bob_cmd,
                    cwd=round_dir,
                    capture_output=True,
                    text=True,
                    timeout=args.timeout,
                )
                bob_console.write_text(
                    result.stdout + result.stderr,
                    encoding="utf-8",
                    errors="replace",
                )
                log(f"round {index}: bob exit={result.returncode} elapsed={time.time() - round_started:.2f}s")
                if result.returncode != 0:
                    failures.append(f"round {index}: bob SIPp exited {result.returncode}")
            except subprocess.TimeoutExpired as exc:
                failures.append(f"round {index}: bob SIPp timed out after {args.timeout}s")
                log(f"round {index}: TIMEOUT")
                continue

            message_logs = sorted(round_dir.glob("uac_invite_*_messages.log"))
            if not message_logs:
                failures.append(f"round {index}: no SIPp message log produced")
                continue
            samples = parse_log(message_logs[-1].read_text(encoding="utf-8", errors="replace"))
            if not samples:
                failures.append(f"round {index}: no call samples parsed from SIPp log")
                continue
            samples_path = round_dir / "samples.jsonl"
            samples_path.write_text(
                "".join(json.dumps(sample) + "\n" for sample in samples),
                encoding="utf-8",
            )
            round_info = {
                "round": index,
                "dir": str(round_dir),
                "samples": str(samples_path),
                "calls": len(samples),
                "elapsed_secs": round(time.time() - round_started, 2),
            }
            if baseline is not None:
                gate = subprocess.run(
                    [
                        sys.executable,
                        str(ROOT / "scripts" / "perf_baseline.py"),
                        "--input", str(samples_path),
                        "--baseline", str(baseline),
                        "--json",
                    ],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                    timeout=60,
                )
                (round_dir / "baseline.log").write_text(
                    gate.stdout + gate.stderr, encoding="utf-8", errors="replace"
                )
                round_info["baseline_exit"] = gate.returncode
                try:
                    parsed = json.loads(gate.stdout)
                    round_info["summary"] = parsed.get("summary")
                    round_info["baseline_failures"] = parsed.get("failures", [])
                except json.JSONDecodeError:
                    round_info["baseline_failures"] = [gate.stderr.strip() or gate.stdout.strip()]
                if gate.returncode != 0:
                    failures.append(f"round {index}: baseline check failed")
                log(f"round {index}: baseline exit={gate.returncode} summary={json.dumps(round_info.get('summary'))}")
            else:
                summary_proc = subprocess.run(
                    [
                        sys.executable,
                        str(ROOT / "scripts" / "perf_baseline.py"),
                        "--input", str(samples_path),
                        "--baseline", str(ROOT / "regression" / "scripts" / "perf_baseline.json"),
                        "--json",
                    ],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                    timeout=60,
                )
                try:
                    round_info["summary"] = json.loads(summary_proc.stdout).get("summary")
                except json.JSONDecodeError:
                    pass
                log(f"round {index}: summary={json.dumps(round_info.get('summary'))}")
            rounds.append(round_info)
    except Exception as exc:  # noqa: BLE001 - report in the JSON report
        failures.append(f"{type(exc).__name__}: {exc}")
        log(f"ERROR: {exc}")
    finally:
        if alice_pid:
            try:
                os.kill(alice_pid, signal.SIGUSR1)
            except (ProcessLookupError, PermissionError, OSError):
                pass
            time.sleep(1.0)
            try:
                os.kill(alice_pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError, OSError):
                pass
        terminate_process(rustpbx_proc)

    report = {
        "tool": "run_perf_sipp",
        "started_at": stamp,
        "duration_secs": round(time.time() - started_wall, 2),
        "passed": not failures,
        "failures": failures,
        "plan": {"rounds": args.rounds, "total": args.total, "cps": args.cps},
        "environment": {
            **environment_info(),
            "rustpbx_bin": str(binary),
            "sipp_bin": str(sipp),
            "rustpbx_ip": args.rustpbx_ip,
            "alice_ip": args.alice_ip,
            "bob_ip": args.bob_ip,
            "media": "media_proxy=all, PCMU G.711 pcap playback from UAS, no UAC echo",
            "call_hold_secs": 5,
        },
        "baseline": str(baseline) if baseline else None,
        "rounds": rounds,
        "workdir": str(workdir),
    }
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    log(f"report: {report_path}")

    if failures:
        log("PERF SIPp FAILED")
        for failure in failures:
            print(f"   FAIL {failure}")
        return 1
    log("PERF SIPp OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
