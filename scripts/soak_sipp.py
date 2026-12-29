#!/usr/bin/env python3
"""Short-to-medium soak test for rustpbx using real SIPp traffic.

Runs repeated batches of real INVITE/BYE calls (5 s held, PCMU RTP) against a
real `rustpbx` process and a mixed-mode SIPp UAS for a configurable duration
(default 15 minutes), while sampling the rustpbx process RSS / open file
descriptors / thread count and the `/ami/v1/health` endpoint.

Asserts: every batch completes with zero failed calls and full success count,
rustpbx stays alive and healthy for the whole run, and RSS growth after warmup
stays within the configured bound.

This is NOT a 72h/168h soak; it is a repeatable bounded soak gate that can be
run in CI / pre-release and extended via `--duration-secs`.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SIPP_DIR = ROOT / "tests" / "sipp-bench"
PCAP = SIPP_DIR / "g711u_5s.pcap"
PASSWORD = "123456"

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_perf_sipp as perf  # noqa: E402


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def http_health(host: str, port: int) -> bool:
    try:
        with urllib.request.urlopen(f"http://{host}:{port}/ami/v1/health", timeout=1.5) as response:
            return response.status == 200
    except Exception:
        return False


def read_proc_sample(pid: int) -> dict:
    sample: dict = {"pid": pid}
    try:
        status = Path(f"/proc/{pid}/status").read_text(encoding="utf-8", errors="replace")
        for line in status.splitlines():
            if line.startswith("VmRSS:"):
                sample["rss_kb"] = int(line.split()[1])
            elif line.startswith("Threads:"):
                sample["threads"] = int(line.split()[1])
    except OSError:
        pass
    try:
        sample["fds"] = len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        pass
    return sample


def parse_csv_cumulative(path: Path) -> dict[str, str]:
    lines = [line for line in path.read_text(encoding="utf-8", errors="replace").splitlines() if line.strip()]
    if len(lines) < 2:
        return {}
    header = lines[0].split(";")
    values = lines[-1].split(";")
    return dict(zip(header, values))


def parse_counter(csv_data: dict[str, str], key: str) -> int:
    raw = csv_data.get(key, "")
    try:
        return int(float(raw))
    except ValueError:
        return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", help="rustpbx binary (default target/release|debug/rustpbx)")
    parser.add_argument("--sipp", help="native sipp binary (default PATH / SIPP_BIN)")
    parser.add_argument("--duration-secs", type=int, default=900, help="soak duration seconds (default 900)")
    parser.add_argument("--batch-total", type=int, default=100, help="calls per batch (default 100)")
    parser.add_argument("--cps", type=int, default=20, help="offered calls per second per batch (default 20)")
    parser.add_argument("--rustpbx-ip", default="127.0.0.1")
    parser.add_argument("--alice-ip", default="127.0.0.2")
    parser.add_argument("--bob-ip", default="127.0.0.3")
    parser.add_argument("--sample-interval", type=float, default=2.0, help="proc sample interval seconds")
    parser.add_argument("--max-rss-growth-mb", type=float, default=128.0, help="max RSS growth after warmup")
    parser.add_argument("--timeout", type=float, default=180.0, help="per-batch timeout seconds")
    parser.add_argument("--workdir", help="run directory (default target/soak-sipp/run-<stamp>)")
    parser.add_argument("--report", help="report JSON path (default <workdir>/report.json)")
    args = parser.parse_args()

    if args.duration_secs < 10 or args.batch_total < 1 or args.cps < 1:
        raise SystemExit("--duration-secs >= 10, --batch-total >= 1, --cps >= 1")
    if not PCAP.is_file():
        raise SystemExit(f"missing pcap fixture: {PCAP}")

    stamp = time.strftime("%Y%m%d-%H%M%S")
    workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "soak-sipp" / f"run-{stamp}"
    workdir.mkdir(parents=True, exist_ok=True)
    report_path = Path(args.report).resolve() if args.report else workdir / "report.json"

    binary = perf.find_binary(args.bin)
    sipp = perf.find_sipp(args.sipp)
    http_port = perf.pick_tcp_port()
    sip_port = perf.pick_udp_port(args.rustpbx_ip)
    alice_port = perf.pick_udp_port(args.alice_ip)
    rtp_base = perf.pick_rtp_range()

    alice_uas_path = workdir / "alice_uas.xml"
    alice_uas_path.write_text(
        (SIPP_DIR / "alice_uas.xml")
        .read_text(encoding="utf-8")
        .replace("/scenarios/g711u_5s.pcap", str(PCAP)),
        encoding="utf-8",
    )
    config_path = workdir / "config.toml"
    # Alice's SIPp UAS registers once with Expires: 3600 (uas_register.xml).
    # The default max_registrar_expires (50s) would expire her locator binding
    # ~80s into the soak, making every later batch fail with callee_offline.
    config = perf.render_config(
        http_port=http_port, sip_port=sip_port, rtp_base=rtp_base, rustpbx_ip=args.rustpbx_ip
    ).replace("[proxy]\n", "[proxy]\nmax_registrar_expires = 3600\n", 1)
    config_path.write_text(config, encoding="utf-8")

    check = subprocess.run(
        [str(binary), "--conf", str(config_path), "check-config"],
        cwd=workdir, capture_output=True, text=True, timeout=60,
    )
    (workdir / "check-config.log").write_text(check.stdout + check.stderr, encoding="utf-8", errors="replace")
    if check.returncode != 0:
        log("FAIL check-config")
        return 1

    rustpbx_proc: subprocess.Popen | None = None
    alice_pid: int | None = None
    failures: list[str] = []
    batches: list[dict] = []
    health_samples: list[dict] = []
    proc_samples: list[dict] = []
    stop_sampler = threading.Event()
    sampler_thread: threading.Thread | None = None
    started_wall = time.time()
    log(f"soak plan: duration={args.duration_secs}s batch={args.batch_total} calls cps={args.cps}")
    log(f"rustpbx={binary} sipp={sipp} workdir={workdir}")

    try:
        log_handle = open(workdir / "rustpbx.log", "wb")
        rustpbx_proc = subprocess.Popen(
            [str(binary), "--conf", str(config_path)],
            cwd=workdir, stdout=log_handle, stderr=subprocess.STDOUT,
        )
        if not perf.wait_until(lambda: http_health(args.rustpbx_ip, http_port), timeout=30, interval=0.3):
            raise RuntimeError("rustpbx did not become healthy; see rustpbx.log")
        log(f"rustpbx healthy pid={rustpbx_proc.pid} http={http_port} sip=udp/{args.rustpbx_ip}:{sip_port}")

        alice_console = workdir / "alice_console.log"
        # uas_register.xml holds its single client call open for 120s; the
        # mixed-mode UAS exits when that call ends. Extend the pause to cover
        # the full soak window (plus shutdown margin).
        register_uas_path = workdir / "register_uas.xml"
        register_uas_path.write_text(
            (SIPP_DIR / "uas_register.xml")
            .read_text(encoding="utf-8")
            .replace('<pause milliseconds="120000" />', f'<pause milliseconds="{(args.duration_secs + 120) * 1000}" />'),
            encoding="utf-8",
        )
        with open(alice_console, "wb") as alice_out:
            alice_proc = subprocess.Popen(
                [
                    str(sipp),
                    "-sf", str(register_uas_path),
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
                cwd=workdir, stdout=alice_out, stderr=subprocess.STDOUT,
            )
        alice_proc.wait(timeout=10)
        pid_match = re.search(
            r"PID=\[(\d+)\]", alice_console.read_text(encoding="utf-8", errors="replace")
        )
        if not pid_match:
            raise RuntimeError("alice SIPp background PID not found")
        alice_pid = int(pid_match.group(1))
        log(f"alice UAS pid={alice_pid} addr=udp/{args.alice_ip}:{alice_port}")

        def registered() -> bool:
            for path in sorted(workdir.glob("register_uas_*_messages.log")):
                text = path.read_text(encoding="utf-8", errors="replace")
                if "SIP/2.0 200 OK" in text and "CSeq: 2 REGISTER" in text:
                    return True
            return False

        if not perf.wait_until(registered, timeout=15, interval=0.2):
            raise RuntimeError("alice REGISTER did not complete before soak")

        def sampler(pid: int) -> None:
            tick = 0
            while not stop_sampler.is_set():
                sample = read_proc_sample(pid)
                sample["t"] = round(time.time() - started_wall, 1)
                proc_samples.append(sample)
                if tick % 3 == 0:
                    health_samples.append(
                        {
                            "t": round(time.time() - started_wall, 1),
                            "ok": http_health(args.rustpbx_ip, http_port),
                            "alive": rustpbx_proc is not None and rustpbx_proc.poll() is None,
                        }
                    )
                tick += 1
                stop_sampler.wait(args.sample_interval)

        sampler_thread = threading.Thread(
            target=sampler, args=(rustpbx_proc.pid,), name="soak-sampler", daemon=True
        )
        sampler_thread.start()

        deadline = time.time() + args.duration_secs
        index = 0
        while time.time() < deadline:
            index += 1
            batch_dir = workdir / f"batch{index}"
            batch_dir.mkdir(parents=True, exist_ok=True)
            bob_port = perf.pick_udp_port(args.bob_ip)
            bob_cmd = [
                str(sipp),
                "-sf", str(SIPP_DIR / "uac_invite.xml"),
                "-i", args.bob_ip,
                "-p", str(bob_port),
                "-s", "alice",
                "-au", "bob",
                "-ap", PASSWORD,
                f"{args.rustpbx_ip}:{sip_port}",
                "-m", str(args.batch_total),
                "-r", str(args.cps),
                "-l", str(max(args.batch_total * 2, 200)),
                "-trace_msg",
                "-trace_err",
                "-trace_stat",
                "-fd", "1",
                "-trace_screen",
            ]
            batch_started = time.time()
            try:
                result = subprocess.run(
                    bob_cmd, cwd=batch_dir, capture_output=True, text=True, timeout=args.timeout
                )
                (batch_dir / "bob_console.log").write_text(
                    result.stdout + result.stderr, encoding="utf-8", errors="replace"
                )
                exit_code = result.returncode
            except subprocess.TimeoutExpired:
                exit_code = -999
                failures.append(f"batch {index}: timed out after {args.timeout}s")
            elapsed = round(time.time() - batch_started, 2)
            csv_files = sorted(batch_dir.glob("uac_invite_*_.csv"))
            csv_data = parse_csv_cumulative(csv_files[-1]) if csv_files else {}
            successful = parse_counter(csv_data, "SuccessfulCall(C)")
            failed = parse_counter(csv_data, "FailedCall(C)")
            call_ok = exit_code == 0 and successful >= args.batch_total and failed == 0
            if not call_ok:
                failures.append(
                    f"batch {index}: exit={exit_code} successful={successful}/{args.batch_total} failed={failed}"
                )
            health_ok = http_health(args.rustpbx_ip, http_port)
            alive = rustpbx_proc.poll() is None
            if not health_ok or not alive:
                failures.append(f"batch {index}: rustpbx unhealthy/alive={alive} health={health_ok}")
            batches.append(
                {
                    "batch": index,
                    "calls": args.batch_total,
                    "successful": successful,
                    "failed": failed,
                    "exit": exit_code,
                    "elapsed_secs": elapsed,
                    "health_ok": health_ok,
                    "alive": alive,
                }
            )
            log(
                f"batch {index}: ok={call_ok} successful={successful}/{args.batch_total} "
                f"failed={failed} elapsed={elapsed}s elapsed_total={round(time.time() - started_wall, 1)}s"
            )
            if not alive:
                break
    except Exception as exc:  # noqa: BLE001
        failures.append(f"{type(exc).__name__}: {exc}")
        log(f"ERROR: {exc}")
    finally:
        stop_sampler.set()
        if sampler_thread is not None:
            sampler_thread.join(timeout=3)
        if alice_pid:
            for sig in (signal.SIGUSR1, signal.SIGKILL):
                try:
                    os.kill(alice_pid, sig)
                except (ProcessLookupError, PermissionError, OSError):
                    pass
                time.sleep(0.5)
        perf.terminate_process(rustpbx_proc)

    if not batches:
        failures.append("no batches completed")

    # RSS growth after warmup: skip the first 10% of the run (at least 10s,
    # capped at 120s) so the initial working-set ramp is not counted as a leak.
    warmup_secs = max(10.0, min(120.0, args.duration_secs * 0.1))
    warm = [s for s in proc_samples if s.get("t", 0) >= warmup_secs]
    rss_values = [s["rss_kb"] for s in warm if "rss_kb" in s]
    rss_peak_kb = max(rss_values) if rss_values else 0
    rss_warmup_kb = rss_values[0] if rss_values else 0
    rss_end_kb = rss_values[-1] if rss_values else 0
    fd_values = [s["fds"] for s in warm if "fds" in s]
    fd_peak = max(fd_values) if fd_values else 0
    fd_end = fd_values[-1] if fd_values else 0
    rss_growth_mb = round((rss_peak_kb - rss_warmup_kb) / 1024.0, 2) if rss_values else 0.0
    if warm and rss_growth_mb > args.max_rss_growth_mb:
        failures.append(
            f"rss growth {rss_growth_mb} MiB exceeds {args.max_rss_growth_mb} MiB "
            f"(warmup={rss_warmup_kb} peak={rss_peak_kb} end={rss_end_kb} KiB)"
        )
    bad_health = [h for h in health_samples if not h.get("ok") or not h.get("alive")]
    if bad_health:
        failures.append(f"{len(bad_health)} unhealthy health samples (sample: {bad_health[0]})")

    # Coarse timeline (one point every ~30s) makes startup ramp vs. steady leak visible.
    rss_timeline = [
        {"t": s.get("t"), "rss_kb": s.get("rss_kb"), "fds": s.get("fds")}
        for s in proc_samples[:: max(1, int(30.0 / max(args.sample_interval, 0.1)))]
    ]
    if not rss_timeline or rss_timeline[-1]["t"] != proc_samples[-1].get("t"):
        rss_timeline.append(
            {
                "t": proc_samples[-1].get("t"),
                "rss_kb": proc_samples[-1].get("rss_kb"),
                "fds": proc_samples[-1].get("fds"),
            }
        ) if proc_samples else None
    settled = [s for s in proc_samples if s.get("t", 0) >= args.duration_secs * 0.1]
    settled_rss = [s["rss_kb"] for s in settled if "rss_kb" in s]
    memory_summary = {
        "samples": len(proc_samples),
        "rss_warmup_kb": rss_warmup_kb,
        "rss_peak_kb": rss_peak_kb,
        "rss_end_kb": rss_end_kb,
        "rss_growth_mb": rss_growth_mb,
        "rss_settled_growth_mb": (
            round((max(settled_rss) - settled_rss[0]) / 1024.0, 2) if settled_rss else 0.0
        ),
        "rss_timeline": rss_timeline,
        "fd_warmup": fd_values[0] if fd_values else 0,
        "fd_peak": fd_peak,
        "fd_end": fd_end,
        "health_samples": len(health_samples),
        "health_failed": len(bad_health),
    }
    report = {
        "tool": "soak_sipp",
        "started_at": stamp,
        "duration_secs": round(time.time() - started_wall, 2),
        "target_duration_secs": args.duration_secs,
        "passed": not failures,
        "failures": failures,
        "plan": {"batch_total": args.batch_total, "cps": args.cps},
        "totals": {
            "batches": len(batches),
            "calls": sum(b["calls"] for b in batches),
            "successful": sum(b["successful"] for b in batches),
            "failed": sum(b["failed"] for b in batches),
        },
        "memory": memory_summary,
        "batches": batches,
        "environment": {
            **perf.environment_info(),
            "rustpbx_bin": str(binary),
            "sipp_bin": str(sipp),
            "media": "media_proxy=all, PCMU G.711 pcap playback from UAS",
            "call_hold_secs": 5,
        },
        "workdir": str(workdir),
    }
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    log(f"report: {report_path}")
    if failures:
        log("SOAK FAILED")
        for failure in failures[:10]:
            print(f"   FAIL {failure}")
        return 1
    log("SOAK OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
