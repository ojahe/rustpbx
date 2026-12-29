#!/usr/bin/env python3
"""SIPREC SIPp UAS mock check (guide item 10 / G-14).

Starts a SIPp UAS acting as a Session Recording Server (RFC 7866 multipart
INVITE -> 200 OK + SDP -> ACK -> BYE -> 200 OK) on a free UDP port and runs the
ignored `call::siprec::tests::siprec_session_against_external_sipp_uas` test
against it. Asserts the SIPp message trace captured a `multipart/mixed` INVITE
with the `application/rs-metadata+xml` part and the RFC 7865 `recording`
namespace, and that the SIPREC session completed INVITE/ACK/BYE cleanly.

Usage:
  scripts/siprec_sipp_mock.sh [--sipp-mode auto|native|docker]
                              [--sipp-image docker.1ms.run/sipp/sipp:3.8.0]
                              [--srs-addr host:port] [--timeout 120]

Env: SIPP_BIN, SIPP_IMAGE, SIPP_MODE, CARGO.
Writes target/siprec-sipp-mock/report.json.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_IMAGE = "docker.1ms.run/sipp/sipp:3.8.0"
DEFAULT_SIPP_MODE = "auto"
CONTAINER_NAME = "rustpbx-siprec-sipp"


def free_udp_port() -> int:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])
    finally:
        sock.close()


def render_scenario(host_ip: str, port: int) -> str:
    return f"""<?xml version="1.0" encoding="ISO-8859-1" ?>
<!DOCTYPE scenario SYSTEM "sipp.dtd">
<scenario name="siprec_srs_uas">
  <recv request="INVITE" crlf="true" />

  <send>
    <![CDATA[
SIP/2.0 200 OK
[last_Via:]
[last_Record-Route:]
[last_From:]
[last_To:];tag=[pid]SIPpTag01[call_number]
[last_Call-ID:]
[last_CSeq:]
Contact: <sip:sipp@{host_ip}:{port};transport=UDP>
Content-Type: application/sdp
Content-Length: [len]

v=0
o=srs 53655765 2353687637 IN IP4 {host_ip}
s=-
c=IN IP4 {host_ip}
t=0 0
m=audio 40000 RTP/AVP 0
a=rtpmap:0 PCMU/8000

]]>
  </send>

  <recv request="ACK" crlf="true" />

  <recv request="BYE" timeout="15000" crlf="true" />

  <send>
    <![CDATA[
SIP/2.0 200 OK
[last_Via:]
[last_From:]
[last_To:]
[last_Call-ID:]
[last_CSeq:]
Contact: <sip:sipp@{host_ip}:{port};transport=UDP>
Content-Length: 0

]]>
  </send>

  <timewait milliseconds="200" />
</scenario>
"""


def resolve_sipp(mode: str, image: str):
    if mode not in ("auto", "native", "docker"):
        raise SystemExit(f"invalid --sipp-mode: {mode}")
    native = os.environ.get("SIPP_BIN") or shutil.which("sipp")
    if mode == "native":
        if not native:
            raise SystemExit("--sipp-mode native requested but no `sipp` binary on PATH (set SIPP_BIN)")
        return {"mode": "native", "bin": native}
    docker = shutil.which("docker")
    if mode == "docker":
        if not docker:
            raise SystemExit("--sipp-mode docker requested but `docker` is unavailable")
        return {"mode": "docker", "bin": docker, "image": image}
    if native:
        return {"mode": "native", "bin": native}
    if docker:
        return {"mode": "docker", "bin": docker, "image": image}
    raise SystemExit("no SIPp binary found and docker is unavailable; install SIPp or start Docker")


def docker_image_present(docker: str, image: str) -> bool:
    result = subprocess.run([docker, "image", "inspect", image], capture_output=True, text=True)
    return result.returncode == 0


class SippProcess:
    def __init__(self, mode: str, bin_path: str, image: str | None, workdir: Path, scenario: Path, port: int):
        self.mode = mode
        self.bin = bin_path
        self.image = image
        self.workdir = workdir
        self.scenario = scenario
        self.port = port
        self.proc: subprocess.Popen | None = None
        self.stdout_path = workdir / "sipp_stdout.log"

    def start(self) -> None:
        if self.mode == "docker":
            subprocess.run([self.bin, "rm", "-f", CONTAINER_NAME], capture_output=True)
            args = [
                self.bin, "run", "-d",
                "--name", CONTAINER_NAME,
                "-w", "/work",
                "-v", f"{self.workdir}:/work",
                "-p", f"{self.port}:{self.port}/udp",
                self.image,
                "sipp",
                "-sf", f"/work/{self.scenario.name}",
                "-i", "0.0.0.0",
                "-p", str(self.port),
                "-m", "1",
                "-trace_msg",
                "-trace_err",
                "-trace_screen",
            ]
            result = subprocess.run(args, capture_output=True, text=True)
            if result.returncode != 0:
                raise RuntimeError(
                    f"failed to start SIPp container: {result.stderr.strip() or result.stdout.strip()}"
                )
        else:
            handle = open(self.stdout_path, "w", encoding="utf-8")
            args = [
                self.bin,
                "-sf", str(self.scenario),
                "-i", "127.0.0.1",
                "-p", str(self.port),
                "-m", "1",
                "-trace_msg",
                "-trace_err",
                "-trace_screen",
            ]
            self.proc = subprocess.Popen(args, cwd=str(self.workdir), stdout=handle, stderr=subprocess.STDOUT)

    def running(self) -> bool:
        if self.mode == "docker":
            result = subprocess.run(
                [self.bin, "inspect", "-f", "{{.State.Running}}", CONTAINER_NAME],
                capture_output=True, text=True,
            )
            return result.stdout.strip() == "true"
        return self.proc is not None and self.proc.poll() is None

    def wait_started(self) -> None:
        deadline = time.time() + 10
        # Docker container starts with SIPp listening almost immediately; give
        # it a moment and fail fast if it already exited.
        time.sleep(0.8)
        while time.time() < deadline:
            if self.running():
                return
            if self.mode == "native" and self.proc and self.proc.poll() is not None:
                raise RuntimeError(f"SIPp exited early (code {self.proc.returncode}); see {self.workdir}")
            time.sleep(0.2)
        if not self.running():
            raise RuntimeError("SIPp UAS did not start")

    def wait_exit(self, timeout: float = 15.0) -> None:
        deadline = time.time() + timeout
        while time.time() < deadline and self.running():
            time.sleep(0.2)

    def stop(self) -> None:
        if self.mode == "docker":
            subprocess.run([self.bin, "rm", "-f", CONTAINER_NAME], capture_output=True)
        elif self.proc and self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()


def find_messages_log(workdir: Path) -> Path | None:
    candidates = sorted(workdir.glob("*_messages.log"), key=lambda p: p.stat().st_mtime, reverse=True)
    for candidate in candidates:
        if candidate.stat().st_size > 0:
            return candidate
    return None


def run_cargo_test(target: str, timeout: int) -> tuple[int, str]:
    cargo = os.environ.get("CARGO") or shutil.which("cargo") or "cargo"
    env = os.environ.copy()
    env["SIPREC_SIPP_UAS_ADDR"] = target
    cmd = [
        cargo, "test", "--offline", "--lib",
        "call::siprec::tests::siprec_session_against_external_sipp_uas",
        "--", "--ignored", "--nocapture",
    ]
    try:
        result = subprocess.run(cmd, cwd=str(ROOT), env=env, capture_output=True, text=True, timeout=timeout)
        return result.returncode, (result.stdout + result.stderr)
    except subprocess.TimeoutExpired as exc:
        out = (exc.stdout or b"") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        if isinstance(out, bytes):
            out = out.decode("utf-8", "replace")
        return 124, f"cargo test timed out after {timeout}s\n{out}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sipp-mode", default=os.environ.get("SIPP_MODE", DEFAULT_SIPP_MODE))
    parser.add_argument("--sipp-image", default=os.environ.get("SIPP_IMAGE", DEFAULT_IMAGE))
    parser.add_argument("--srs-addr", default=os.environ.get("SIPREC_SIPP_UAS_ADDR"),
                        help="skip launching SIPp and test against this host:port (e.g. an SRS)")
    parser.add_argument("--timeout", type=int, default=120, help="cargo test timeout in seconds")
    args = parser.parse_args()

    workdir = ROOT / "target" / "siprec-sipp-mock"
    workdir.mkdir(parents=True, exist_ok=True)
    assertions: dict[str, bool] = {}
    report: dict = {"mode": None, "srs_addr": None, "assertions": assertions, "commands": []}

    sipp: SippProcess | None = None
    try:
        if args.srs_addr:
            target = args.srs_addr
            report["mode"] = "external"
        else:
            sipp_info = resolve_sipp(args.sipp_mode, args.sipp_image)
            if sipp_info["mode"] == "docker" and not docker_image_present(sipp_info["bin"], sipp_info["image"]):
                pull = subprocess.run([sipp_info["bin"], "pull", sipp_info["image"]], capture_output=True, text=True)
                if pull.returncode != 0:
                    raise RuntimeError(f"failed to pull SIPp image: {pull.stderr.strip()}")
            port = free_udp_port()
            scenario = workdir / "siprec_srs_uas.xml"
            scenario.write_text(render_scenario("127.0.0.1", port), encoding="utf-8")
            for old_log in workdir.glob("*_messages.log"):
                old_log.unlink(missing_ok=True)
            sipp = SippProcess(sipp_info["mode"], sipp_info["bin"], sipp_info.get("image"),
                               workdir, scenario, port)
            sipp.start()
            sipp.wait_started()
            target = f"127.0.0.1:{port}"
            report["mode"] = sipp_info["mode"]
        report["srs_addr"] = target

        code, output = run_cargo_test(target, args.timeout)
        report["cargo_exit"] = code
        report["cargo_output_tail"] = output[-4000:]
        assertions["cargo_test_exit_0"] = code == 0

        if sipp is not None:
            sipp.wait_exit(15.0)
            log_path = find_messages_log(workdir)
            report["sipp_messages_log"] = str(log_path) if log_path else None
            log_text = log_path.read_text(encoding="utf-8", errors="replace") if log_path else ""
            assertions["sipp_received_multipart_invite"] = (
                "Content-Type: multipart/mixed;boundary=rustpbx-siprec-boundary" in log_text
            )
            assertions["sipp_received_metadata_part"] = (
                "Content-Type: application/rs-metadata+xml" in log_text
                and 'xmlns="urn:ietf:params:xml:ns:recording:1"' in log_text
            )
            assertions["sipp_saw_ack"] = "ACK sip:" in log_text
            assertions["sipp_saw_bye"] = "BYE sip:" in log_text
            assertions["sipp_sent_200_ok"] = log_text.count("SIP/2.0 200 OK") >= 2
    except Exception as exc:  # noqa: BLE001 - report failure in JSON
        assertions["setup"] = False
        report["error"] = str(exc)
    finally:
        if sipp is not None:
            sipp.stop()

    report["passed"] = bool(assertions) and all(assertions.values())
    report_path = workdir / "report.json"
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"SIPREC SIPp mock report: {report_path}")
    for name, ok in assertions.items():
        print(f"  [{'PASS' if ok else 'FAIL'}] {name}")
    if not report["passed"]:
        if "error" in report:
            print(f"error: {report['error']}", file=sys.stderr)
        if report.get("cargo_exit", 0) != 0:
            print(report.get("cargo_output_tail", ""), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
