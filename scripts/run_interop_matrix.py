#!/usr/bin/env python3
"""SIPp interop matrix run for the stable `rustpbx-testkit` interop cases.

What it does:

1. Generates a temporary `rustpbx` config (SQLite, memory users `bob`/`alice`
   with password `123456`, media relay `media_proxy = "all"`, RWI enabled) and
   starts the real `rustpbx` binary.
2. Starts alice's SIPp mixed-mode UAS (`tests/sipp-bench/uas_register.xml` +
   `alice_uas.xml`): Digest REGISTER (401 -> 200) and a PCMU 250-packet pcap
   playback on the answered call.
3. Runs bob's SIPp UAC (`tests/sipp-bench/uac_invite.xml`): 407 -> authenticated
   INVITE -> 180/200 -> ACK -> RTP echo -> BYE -> 200 and verifies the call.
4. Parses the SIPp message/screen/stat files into the `rustpbx-testkit`
   observation manifest (`sipp-digest-register`, `sipp-rtp-g711u`) and, when a
   testkit binary is supplied, runs `gate --manifest` against it.

The loopback addresses default to `127.0.0.1` for rustpbx and `127.0.0.2` /
`127.0.0.3` for the two SIPp endpoints (all of 127/8 is local on Linux).  Using
distinct endpoint IPs keeps the RTP relay fast path unambiguous; two SIPp
endpoints sharing one IP can bounce echoed RTP in a loop.
"""

from __future__ import annotations

import argparse
import json
import os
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
PCAP_NAME = "g711u_5s.pcap"
USER_NAME = "alice"
CALLER_NAME = "bob"
PASSWORD = "123456"


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def pick_tcp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def pick_udp_port(host: str = "0.0.0.0") -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind((host, 0))
        return sock.getsockname()[1]


def pick_rtp_range(width: int = 40) -> int:
    for _ in range(200):
        base = pick_udp_port()
        if base < 1024 or base + width >= 65000:
            continue
        sockets = []
        try:
            for port in range(base, base + width):
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.bind(("0.0.0.0", port))
                sockets.append(sock)
        except OSError:
            continue
        finally:
            for sock in sockets:
                sock.close()
        return base
    raise SystemExit("could not find a free contiguous RTP port range")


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
    raise SystemExit(
        "rustpbx binary not found; build it first or pass --bin <path>"
    )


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
    raise SystemExit(
        "sipp binary not found; pass --sipp <path> or set SIPP_BIN "
        "(the script uses native SIPp; run it inside the Docker test image if needed)"
    )


def render_config(
    *,
    http_port: int,
    sip_port: int,
    rtp_base: int,
    rustpbx_ip: str,
    alice_ip: str,
    bob_ip: str,
) -> str:
    return f'''http_addr = "{rustpbx_ip}:{http_port}"
database_url = "sqlite://pbx.db?mode=rwc"
log_level = "info"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 39}
instance_id = "interop-matrix"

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
    {{ username = "{CALLER_NAME}", password = "{PASSWORD}" }},
    {{ username = "{USER_NAME}", password = "{PASSWORD}" }},
]

[ami]
allows = ["127.0.0.1", "{rustpbx_ip}", "{alice_ip}", "{bob_ip}"]

[console]
session_secret = "interop-matrix-console-secret-0123456789"

[rwi]
'''


def http_healthy(host: str, port: int) -> bool:
    url = f"http://{host}:{port}/ami/v1/health"
    try:
        with urllib.request.urlopen(url, timeout=1.0) as response:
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


def parse_sip_blocks(text: str) -> list[tuple[str, str]]:
    """Return `(direction, message)` pairs from a SIPp `-trace_msg` log."""
    blocks = []
    pattern = re.compile(
        r"UDP message (sent|received) \[\d+\] bytes:\n\n(.*?)(?=\n-{5,}|\Z)",
        re.S,
    )
    for match in pattern.finditer(text):
        blocks.append((match.group(1), match.group(2)))
    return blocks


def has_register_200(text: str) -> bool:
    for direction, message in parse_sip_blocks(text):
        if direction != "received":
            continue
        if "SIP/2.0 200 OK" not in message:
            continue
        if re.search(r"^CSeq:\s*2\s+REGISTER\s*$", message, re.M):
            return True
    return False


def has_invite_200(text: str) -> bool:
    for direction, message in parse_sip_blocks(text):
        if direction != "received":
            continue
        if "SIP/2.0 200 OK" not in message:
            continue
        if re.search(r"^CSeq:\s*2\s+INVITE\s*$", message, re.M):
            return True
    return False


def has_bye_sent(text: str) -> bool:
    for direction, message in parse_sip_blocks(text):
        if direction == "sent" and re.search(r"^BYE\s", message, re.M):
            return True
    return False


def read_latest(workdir: Path, pattern: str, timeout: float) -> Path | None:
    found: list[Path] = []

    def check() -> bool:
        nonlocal found
        found = sorted(workdir.glob(pattern), key=lambda p: p.stat().st_mtime)
        return bool(found)

    wait_until(check, timeout, 0.2)
    return found[-1] if found else None


def parse_csv_cumulative(path: Path) -> dict[str, str]:
    lines = [line for line in path.read_text(encoding="utf-8", errors="replace").splitlines() if line.strip()]
    if len(lines) < 2:
        return {}
    header = lines[0].split(";")
    values = lines[-1].split(";")
    return dict(zip(header, values))


def parse_screen_counter(path: Path | None, pattern: str) -> int:
    if not path or not path.is_file():
        return 0
    text = path.read_text(encoding="utf-8", errors="replace")
    matches = re.findall(pattern, text, re.M)
    return max((int(value) for value in matches), default=0)


def terminate_process(proc: subprocess.Popen | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=8)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", help="rustpbx binary (default target/release|debug/rustpbx)")
    parser.add_argument("--sipp", help="native sipp binary (default PATH / SIPP_BIN)")
    parser.add_argument("--testkit", help="rustpbx-testkit binary; when present run gate on the manifest")
    parser.add_argument("--rustpbx-ip", default="127.0.0.1")
    parser.add_argument("--alice-ip", default="127.0.0.2")
    parser.add_argument("--bob-ip", default="127.0.0.3")
    parser.add_argument("--timeout", type=float, default=60.0, help="overall call/registration timeout seconds")
    parser.add_argument("--workdir", help="run directory (default target/interop/run-<stamp>)")
    parser.add_argument("--manifest", help="observations manifest path (default <workdir>/observations.json)")
    args = parser.parse_args()

    stamp = time.strftime("%Y%m%d-%H%M%S")
    workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "interop" / f"run-{stamp}"
    workdir.mkdir(parents=True, exist_ok=True)
    manifest_path = Path(args.manifest).resolve() if args.manifest else workdir / "observations.json"

    binary = find_binary(args.bin)
    sipp = find_sipp(args.sipp)
    pcap = SIPP_DIR / PCAP_NAME
    if not pcap.is_file():
        raise SystemExit(f"missing SIPp pcap fixture: {pcap}")

    log(f"rustpbx binary: {binary}")
    log(f"sipp binary: {sipp}")
    log(f"workdir: {workdir}")

    http_port = pick_tcp_port()
    sip_port = pick_udp_port(args.rustpbx_ip)
    alice_port = pick_udp_port(args.alice_ip)
    bob_port = pick_udp_port(args.bob_ip)
    rtp_base = pick_rtp_range()

    alice_uas_text = (SIPP_DIR / "alice_uas.xml").read_text(encoding="utf-8")
    alice_uas_text = alice_uas_text.replace(
        "/scenarios/g711u_5s.pcap", str(pcap)
    )
    alice_uas_path = workdir / "alice_uas.xml"
    alice_uas_path.write_text(alice_uas_text, encoding="utf-8")

    config_text = render_config(
        http_port=http_port,
        sip_port=sip_port,
        rtp_base=rtp_base,
        rustpbx_ip=args.rustpbx_ip,
        alice_ip=args.alice_ip,
        bob_ip=args.bob_ip,
    )
    config_path = workdir / "config.toml"
    config_path.write_text(config_text, encoding="utf-8")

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
    log("check-config OK")

    rustpbx_log = workdir / "rustpbx.log"
    rustpbx_proc: subprocess.Popen | None = None
    alice_proc: subprocess.Popen | None = None
    alice_pid: int | None = None
    failures: list[str] = []
    register_success = False
    invite_bye = False
    rtp_sent = 0
    rtp_received = 0

    try:
        with open(rustpbx_log, "wb") as log_handle:
            rustpbx_proc = subprocess.Popen(
                [str(binary), "--conf", str(config_path)],
                cwd=workdir,
                stdout=log_handle,
                stderr=subprocess.STDOUT,
            )
        if not wait_until(lambda: http_healthy(args.rustpbx_ip, http_port), timeout=30, interval=0.3):
            raise RuntimeError("rustpbx did not become healthy; see rustpbx.log")
        log(f"rustpbx healthy on http={http_port} sip=udp/{args.rustpbx_ip}:{sip_port}")

        alice_console = workdir / "alice_console.log"
        with open(alice_console, "wb") as alice_out:
            alice_proc = subprocess.Popen(
                [
                    str(sipp),
                    "-sf", str(SIPP_DIR / "uas_register.xml"),
                    "-rxsf", str(alice_uas_path),
                    "-i", args.alice_ip,
                    "-p", str(alice_port),
                    "-au", USER_NAME,
                    "-ap", PASSWORD,
                    "-m", "1",
                    "-l", "10",
                    "-trace_msg",
                    "-trace_err",
                    "-trace_stat",
                    "-fd", "1",
                    "-bg",
                    "-trace_screen",
                    f"{args.rustpbx_ip}:{sip_port}",
                ],
                cwd=workdir,
                stdout=alice_out,
                stderr=subprocess.STDOUT,
            )
        alice_proc.wait(timeout=10)
        console_text = alice_console.read_text(encoding="utf-8", errors="replace")
        pid_match = re.search(r"PID=\[(\d+)\]", console_text)
        if pid_match:
            alice_pid = int(pid_match.group(1))
            log(f"alice SIPp (register + UAS) started pid={alice_pid} port=udp/{args.alice_ip}:{alice_port}")
        else:
            log(f"alice SIPp started (background pid unknown); console={console_text.strip()!r}")

        def alice_registered() -> bool:
            messages = list(workdir.glob("uas_register_*_messages.log"))
            if not messages:
                return False
            return has_register_200(messages[-1].read_text(encoding="utf-8", errors="replace"))

        if not wait_until(alice_registered, timeout=15, interval=0.2):
            failures.append("alice REGISTER did not reach 200 OK within 15s")

        bob_console_path = workdir / "bob_console.log"
        bob_cmd = [
            str(sipp),
            "-sf", str(SIPP_DIR / "uac_invite.xml"),
            "-i", args.bob_ip,
            "-p", str(bob_port),
            "-s", USER_NAME,
            "-au", CALLER_NAME,
            "-ap", PASSWORD,
            f"{args.rustpbx_ip}:{sip_port}",
            "-m", "1",
            "-rtp_echo",
            "-trace_msg",
            "-trace_err",
            "-trace_stat",
            "-fd", "1",
            "-trace_screen",
        ]
        try:
            bob_result = subprocess.run(
                bob_cmd,
                cwd=workdir,
                capture_output=True,
                text=True,
                timeout=args.timeout,
            )
            bob_console_path.write_text(
                bob_result.stdout + bob_result.stderr,
                encoding="utf-8",
                errors="replace",
            )
            log(f"bob SIPp exit={bob_result.returncode}")
            if bob_result.returncode != 0:
                failures.append(f"bob SIPp exited {bob_result.returncode}")
        except subprocess.TimeoutExpired as exc:
            bob_console_path.write_text(
                (exc.stdout or b"") if isinstance(exc.stdout, bytes) else (exc.stdout or ""),
                encoding="utf-8",
                errors="replace",
            )
            failures.append(f"bob SIPp timed out after {args.timeout}s")

        time.sleep(0.5)
    except Exception as exc:  # noqa: BLE001 - report the real error in the manifest
        failures.append(f"{type(exc).__name__}: {exc}")
        log(f"ERROR: {exc}")
    finally:
        if alice_pid:
            try:
                os.kill(alice_pid, signal.SIGUSR1)
            except (ProcessLookupError, PermissionError, OSError):
                pass
            time.sleep(1.0)
        terminate_process(alice_proc)
        terminate_process(rustpbx_proc)
        if alice_pid:
            try:
                os.kill(alice_pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError, OSError):
                pass

    # Parse evidence after all SIPp processes exited (screen dumps flush on exit).
    alice_messages = read_latest(workdir, "uas_register_*_messages.log", 3)
    if alice_messages:
        register_success = has_register_200(
            alice_messages.read_text(encoding="utf-8", errors="replace")
        )
    bob_messages = read_latest(workdir, "uac_invite_*_messages.log", 3)
    bob_text = (
        bob_messages.read_text(encoding="utf-8", errors="replace")
        if bob_messages
        else ""
    )
    invite_ok = has_invite_200(bob_text)
    bye_sent = has_bye_sent(bob_text)
    bob_stats_ok = False
    bob_csvs = sorted(workdir.glob("uac_invite_*.csv"), key=lambda p: p.stat().st_mtime)
    if bob_csvs:
        stats = parse_csv_cumulative(bob_csvs[-1])
        successful = stats.get("SuccessfulCall(C)", "0").strip()
        failed = stats.get("FailedCall(C)", "0").strip()
        log(f"bob stats: SuccessfulCall={successful} FailedCall={failed}")
        bob_stats_ok = successful == "1" and failed == "0"
        if not bob_stats_ok:
            failures.append(
                f"bob SIPp call stats SuccessfulCall={successful} FailedCall={failed}"
            )
    # SIPp's `-trace_msg` sometimes misses the final BYE 200 block on exit;
    # a successful-bob call (SuccessfulCall=1, FailedCall=0) requires the whole
    # INVITE -> ACK -> BYE -> 200 scenario to have completed.
    invite_bye = invite_ok and bye_sent and bob_stats_ok

    bob_screens = sorted(workdir.glob("uac_invite_*_screen.log"), key=lambda p: p.stat().st_mtime)
    alice_screens = sorted(workdir.glob("uas_register_*_screen.log"), key=lambda p: p.stat().st_mtime)
    rtp_sent = parse_screen_counter(
        alice_screens[-1] if alice_screens else None,
        r"^\s*(\d+)\s+Total RTP pckts sent",
    )
    rtp_received = parse_screen_counter(
        bob_screens[-1] if bob_screens else None,
        r"^\s*(\d+)\s+Total echo RTP pckts 1st stream",
    )
    log(
        f"evidence: register_success={register_success} invite_200={invite_ok} "
        f"bye_sent={bye_sent} stats_ok={bob_stats_ok} "
        f"rtp_sent={rtp_sent} rtp_received={rtp_received}"
    )
    if not register_success:
        failures.append("alice REGISTER 200 OK not found in trace")
    if not invite_bye:
        failures.append("bob INVITE/BYE did not complete (trace or stats)")

    observations = {
        "register_success": bool(register_success),
        "invite_bye": bool(invite_bye),
        "rtp_sent": int(rtp_sent),
        "rtp_received": int(rtp_received),
    }
    manifest = {
        "cases": {
            "sipp-digest-register": observations,
            "sipp-rtp-g711u": observations,
        }
    }
    manifest_path.parent.mkdir(parents=True, exist_ok=True)
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    log(f"manifest: {manifest_path}")

    report = {
        "tool": "run_interop_matrix",
        "started_at": stamp,
        "passed": not failures and register_success and invite_bye and rtp_sent >= 250 and rtp_received >= 250,
        "failures": failures,
        "observations": observations,
        "environment": {
            "rustpbx_bin": str(binary),
            "sipp_bin": str(sipp),
            "rustpbx_ip": args.rustpbx_ip,
            "alice_ip": args.alice_ip,
            "bob_ip": args.bob_ip,
            "http_port": http_port,
            "sip_port": sip_port,
            "rtp_base": rtp_base,
        },
        "manifest": str(manifest_path),
        "workdir": str(workdir),
    }
    report_path = workdir / "report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    log(f"report: {report_path}")

    if failures:
        log("INTEROP SIPp FAILED")
        for failure in failures:
            print(f"   FAIL {failure}")
        return 1

    if args.testkit:
        gate = subprocess.run(
            [args.testkit, "gate", "--manifest", str(manifest_path), "--json"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=120,
        )
        (workdir / "gate.log").write_text(
            gate.stdout + gate.stderr, encoding="utf-8", errors="replace"
        )
        log(f"testkit gate exit={gate.returncode} (log: {workdir / 'gate.log'})")
        if gate.returncode != 0:
            log("INTEROP GATE FAILED")
            print(gate.stdout + gate.stderr, file=sys.stderr)
            return 1

    log("INTEROP SIPp OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
