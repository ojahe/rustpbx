#!/usr/bin/env python3
"""C-02 loopback outbound end-to-end check: SIPp UAS + real rustpbx process.

What it does (repeatable, no fixed 5060 ports):

1. Picks free ports (HTTP, SIP UDP, a contiguous RTP range, SIPp UAS + media).
2. Writes a temporary SQLite config: `[proxy]`, `[outbound]` enabled,
   `[campaign]` enabled with its own SQLite DB, an `outbound` trunk named
   `loopback` pointing at the local SIPp UAS, AMI/console token allow-listing
   `127.0.0.1`.
3. Starts a SIPp UAS (native `sipp` when available, otherwise the SIPp Docker
   image with published UDP ports) that answers 180/200 (PCMU SDP) and plays
   `tests/sipp-bench/g711u_5s.pcap` after ACK, then answers the BYE.
4. Starts `rustpbx --conf <config>` and waits for `GET /ami/v1/health`.
5. Creates a billing rate rule on the campaign API, then dials through
   `POST /ami/v1/outbound/dial` with `on_answer = webhook` (the local hook
   answers `{"action": "hangup"}`) and records the SSE event stream.
6. Asserts: `call_answered` + `call_hangup` SSE events, the sync webhook was
   called, a CDR row exists in `/api/call-records`, and a billing row exists
   in `/campaign/v1/billing/cdrs` (rated against the loopback trunk rule).
7. Writes `target/campaign-outbound-loopback/report.json` plus per-run logs and
   exits 0 only when every assertion passed.

Run through `scripts/campaign_outbound_loopback.sh`; see `--help` for options.
"""

from __future__ import annotations

import argparse
import http.client
import http.server
import json
import os
import platform
import shutil
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONSOLE_TOKEN = "loopback-console-token"
CAMPAIGN_TOKEN = "tnt_loopback_1"
CALLED_NUMBER = "13800138000"
DEFAULT_IMAGE = "sipp/sipp:3.8.0"

_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


# ── port helpers ──────────────────────────────────────────────────────────


def pick_tcp_port() -> int:
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]
    finally:
        sock.close()


def pick_udp_port() -> int:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]
    finally:
        sock.close()


def pick_rtp_range(count: int = 40) -> int:
    """Find an even base port with `count` consecutive free UDP ports."""
    for base in range(20000, 29000, count):
        socks = []
        ok = True
        for port in range(base, base + count):
            sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                sock.bind(("0.0.0.0", port))
                socks.append(sock)
            except OSError:
                sock.close()
                ok = False
                break
        for sock in socks:
            sock.close()
        if ok:
            return base
    raise RuntimeError("no free contiguous RTP port range in 20000-29000")


def detect_host_ip() -> str:
    """Address the host is reachable at (LAN/default-route IP, else loopback)."""
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            sock.connect(("8.8.8.8", 80))
            ip = sock.getsockname()[0]
        finally:
            sock.close()
        if ip and not ip.startswith(("127.", "0.")):
            return ip
    except OSError:
        pass
    try:
        for ip in socket.gethostbyname_ex(socket.gethostname())[2]:
            if not ip.startswith("127."):
                return ip
    except OSError:
        pass
    return "127.0.0.1"


# ── HTTP helpers ──────────────────────────────────────────────────────────


def http_json(method: str, url: str, headers=None, body=None, timeout: float = 10.0):
    hdrs = dict(headers or {})
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with _OPENER.open(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", "replace")
            return resp.status, raw
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", "replace")
        return err.code, raw


def parse_json(raw: str):
    try:
        return json.loads(raw)
    except (TypeError, ValueError):
        return None


# ── post-answer sync webhook ──────────────────────────────────────────────


class AnswerHook:
    """Local HTTP server that answers every post-answer webhook with hangup.

    The response is deliberately delayed by ``hold_secs`` so the answered call
    stays up long enough to accrue at least one billable second before the
    webhook-requested hangup tears it down.
    """

    def __init__(self, hold_secs: float = 1.5) -> None:
        self.posts: list[dict] = []
        self.hold_secs = max(0.0, hold_secs)
        self._lock = threading.Lock()
        parent = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length).decode("utf-8", "replace")
                payload = parse_json(raw)
                with parent._lock:
                    parent.posts.append({"path": self.path, "payload": payload})
                if parent.hold_secs > 0:
                    time.sleep(parent.hold_secs)
                body = json.dumps({"action": "hangup"}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_args):
                return

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self) -> None:
        self._thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()


# ── SIPp UAS ──────────────────────────────────────────────────────────────


def render_uas_scenario(host_ip: str, uas_port: int, media_port: int, pcap_path: str) -> str:
    return f"""<?xml version="1.0" encoding="ISO-8859-1" ?>
<!DOCTYPE scenario SYSTEM "sipp.dtd">
<scenario name="loopback_uas">
  <recv request="INVITE" crlf="true" />

  <send>
    <![CDATA[
SIP/2.0 180 Ringing
[last_Via:]
[last_From:]
[last_To:];tag=[pid]SIPpTag01[call_number]
[last_Call-ID:]
[last_CSeq:]
Contact: <sip:sipp@{host_ip}:{uas_port};transport=UDP>
Content-Length: 0

]]>
  </send>

  <send retrans="500">
    <![CDATA[
SIP/2.0 200 OK
[last_Via:]
[last_Record-Route:]
[last_From:]
[last_To:];tag=[pid]SIPpTag01[call_number]
[last_Call-ID:]
[last_CSeq:]
Contact: <sip:sipp@{host_ip}:{uas_port};transport=UDP>
Content-Type: application/sdp
Content-Length: [len]

v=0
o=sipp 53655765 2353687637 IN IP4 {host_ip}
s=-
c=IN IP4 {host_ip}
t=0 0
m=audio {media_port} RTP/AVP 0
a=rtpmap:0 PCMU/8000

]]>
  </send>

  <recv request="ACK" rtd="true" crlf="true">
    <action>
      <exec play_pcap_audio="{pcap_path}" />
    </action>
  </recv>

  <recv request="BYE" timeout="10000" crlf="true" />

  <send>
    <![CDATA[
SIP/2.0 200 OK
[last_Via:]
[last_From:]
[last_To:]
[last_Call-ID:]
[last_CSeq:]
Contact: <sip:sipp@{host_ip}:{uas_port};transport=UDP>
Content-Length: 0

]]>
  </send>

  <timewait milliseconds="600" />
  <ResponseTimeRepartition value="10, 20, 50, 100, 200" />
</scenario>
"""


def docker_image_present(docker: str, image: str) -> bool:
    result = subprocess.run(
        [docker, "image", "inspect", image],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return result.returncode == 0


def resolve_sipp(mode: str, image_arg: str | None):
    native = os.environ.get("SIPP_BIN") or shutil.which("sipp")
    if mode in ("auto", "native") and native:
        return {"mode": "native", "bin": native, "image": None}
    if mode == "native":
        raise SystemExit("--sipp-mode native requested but no `sipp` binary on PATH (set SIPP_BIN)")
    docker = shutil.which("docker")
    if not docker:
        raise SystemExit(
            "no SIPp binary found and docker is unavailable; install SIPp or start Docker"
        )
    image = image_arg or os.environ.get("SIPP_IMAGE")
    if not image:
        listing = subprocess.run(
            [docker, "image", "ls", "--format", "{{.Repository}}:{{.Tag}}"],
            capture_output=True,
            text=True,
        )
        for line in listing.stdout.splitlines():
            candidate = line.strip()
            if "sipp" in candidate.lower() and "<none>" not in candidate:
                image = candidate
                break
    image = image or DEFAULT_IMAGE
    if not docker_image_present(docker, image):
        log(f"pulling SIPp image {image}")
        pull = subprocess.run([docker, "pull", image], capture_output=True, text=True)
        if pull.returncode != 0:
            raise SystemExit(
                f"SIPp image {image} is not available locally and pull failed: "
                f"{pull.stderr.strip()}"
            )
    return {"mode": "docker", "bin": docker, "image": image}


class SippProcess:
    def __init__(self) -> None:
        self.name: str | None = None
        self.docker: str | None = None
        self.proc: subprocess.Popen | None = None
        self.mode: str = "native"
        self.log_path: Path | None = None

    def start_native(self, bin_path: str, workdir: Path, scenario: Path,
                     uas_port: int, media_port: int) -> None:
        self.mode = "native"
        self.log_path = workdir / "sipp.log"
        args = [
            bin_path,
            "-sf", str(scenario),
            "-i", "127.0.0.1",
            "-p", str(uas_port),
            "-mi", "127.0.0.1",
            "-mp", str(media_port),
            "-m", "1",
            "-trace_err",
            "-trace_msg",
            "-trace_screen",
        ]
        handle = open(self.log_path, "wb")
        self.proc = subprocess.Popen(
            args, cwd=str(workdir), stdout=handle, stderr=subprocess.STDOUT
        )

    def start_docker(self, docker: str, image: str, name: str, workdir: Path,
                     scenario: Path, uas_port: int, media_port: int) -> None:
        self.mode = "docker"
        self.docker = docker
        self.name = name
        self.log_path = workdir / "sipp.log"
        subprocess.run([docker, "rm", "-f", name], capture_output=True)
        args = [
            docker, "run", "-d",
            "--name", name,
            "-w", "/work",
            "-v", f"{workdir}:/work",
            "-p", f"{uas_port}:{uas_port}/udp",
            "-p", f"{media_port}:{media_port}/udp",
            image,
            "sipp",
            "-sf", f"/work/{scenario.name}",
            "-i", "0.0.0.0",
            "-p", str(uas_port),
            "-mi", "0.0.0.0",
            "-mp", str(media_port),
            "-m", "1",
            "-trace_err",
            "-trace_msg",
            "-trace_screen",
        ]
        result = subprocess.run(args, capture_output=True, text=True)
        if result.returncode != 0:
            raise RuntimeError(
                f"failed to start SIPp container: {result.stderr.strip() or result.stdout.strip()}"
            )

    def is_running(self) -> bool:
        if self.mode == "docker":
            state = self._docker_state()
            return bool(state and state["running"])
        return bool(self.proc and self.proc.poll() is None)

    def wait(self, timeout: float) -> int | None:
        deadline = time.time() + timeout
        if self.mode == "native":
            while time.time() < deadline:
                code = self.proc.poll() if self.proc else None
                if code is not None:
                    return code
                time.sleep(0.2)
            return None
        while time.time() < deadline:
            state = self._docker_state()
            if state and not state["running"]:
                return state["exit_code"]
            time.sleep(0.2)
        return None

    def _docker_state(self):
        if not self.docker or not self.name:
            return None
        result = subprocess.run(
            [self.docker, "inspect", "-f", "{{.State.Running}} {{.State.ExitCode}}", self.name],
            capture_output=True,
            text=True,
        )
        if result.returncode != 0:
            return None
        parts = result.stdout.strip().split()
        if len(parts) != 2:
            return None
        return {"running": parts[0] == "true", "exit_code": int(parts[1])}

    def collect_logs(self) -> str:
        if self.mode == "docker" and self.docker and self.name:
            result = subprocess.run(
                [self.docker, "logs", self.name], capture_output=True, text=True
            )
            text = (result.stdout or "") + (result.stderr or "")
            if self.log_path:
                self.log_path.write_text(text, encoding="utf-8", errors="replace")
            return text
        if self.log_path and self.log_path.exists():
            return self.log_path.read_text(encoding="utf-8", errors="replace")
        return ""

    def stop(self) -> None:
        if self.mode == "docker" and self.docker and self.name:
            subprocess.run([self.docker, "rm", "-f", self.name], capture_output=True)
        elif self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()


# ── rustpbx config / process ──────────────────────────────────────────────


def render_config(http_port: int, sip_port: int, rtp_base: int, uas_port: int,
                  host_ip: str) -> str:
    return f'''http_addr = "127.0.0.1:{http_port}"
database_url = "sqlite://pbx.db?mode=rwc"
log_level = "info"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 39}

[proxy]
addr = "{host_ip}"
udp_port = {sip_port}
media_proxy = "all"
enable_latching = false
ensure_user = false
modules = ["auth", "registrar", "call"]

[proxy.trunks.loopback]
dest = "sip:{host_ip}:{uas_port}"

[outbound]
enabled = true
max_concurrent = 10
default_ring_timeout = 15
default_answer_timeout = 30
default_webhook_timeout = 5

# Required for outbound dial: the RWI gateway / call registry are created only
# when [rwi] (or [rwi_webhook]) is present, even for SSE-only callers.
[rwi]

[ami]
allows = ["127.0.0.1"]

[console]
session_secret = "loopback-console-secret"

[[console.api_tokens]]
token = "{CONSOLE_TOKEN}"
scopes = ["cdr:read", "recording"]

[campaign]
enabled = true
database_url = "sqlite://campaign.db?mode=rwc"
internal_token = "loopback-internal-token"
outbound_url = "http://127.0.0.1:{http_port}/ami/v1/outbound/dial"
max_concurrent_calls = 10
pbx_billing_tenant_id = 1

[[campaign.bootstrap_tokens]]
token = "{CAMPAIGN_TOKEN}"
tenant_id = 1
name = "loopback"
scopes = ["campaign:read", "campaign:write", "billing:read", "billing:write"]
'''


def find_binary(explicit: str | None) -> Path:
    candidates = []
    if explicit:
        candidates.append(Path(explicit))
    if os.environ.get("RUSTPBX_BIN"):
        candidates.append(Path(os.environ["RUSTPBX_BIN"]))
    for rel in (
        "target/debug/rustpbx",
        "target/debug/rustpbx.exe",
        "target/release/rustpbx",
        "target/release/rustpbx.exe",
    ):
        candidates.append(ROOT / rel)
    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve()
    raise SystemExit(
        "rustpbx binary not found; build it first or pass --bin <path> "
        "(checked target/debug/rustpbx[.exe] and target/release/rustpbx[.exe])"
    )


class RustpbxProcess:
    def __init__(self, binary: Path, config: Path, workdir: Path) -> None:
        self.binary = binary
        self.config = config
        self.workdir = workdir
        self.log_path = workdir / "rustpbx.log"
        self.proc: subprocess.Popen | None = None

    def start(self) -> None:
        handle = open(self.log_path, "wb")
        self.proc = subprocess.Popen(
            [str(self.binary), "--conf", str(self.config)],
            cwd=str(self.workdir),
            stdout=handle,
            stderr=subprocess.STDOUT,
        )

    def log_tail(self, lines: int = 40) -> str:
        try:
            content = self.log_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""
        return "\n".join(content.splitlines()[-lines:])

    def stop(self) -> None:
        if not self.proc:
            return
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                try:
                    self.proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass


# ── SSE dial client ───────────────────────────────────────────────────────


def dial_sse(http_port: int, payload: dict, timeout: float):
    conn = http.client.HTTPConnection("127.0.0.1", http_port, timeout=timeout)
    body = json.dumps(payload).encode("utf-8")
    try:
        conn.request(
            "POST",
            "/ami/v1/outbound/dial",
            body=body,
            headers={
                "Content-Type": "application/json",
                "Accept": "text/event-stream",
                "Connection": "close",
            },
        )
        resp = conn.getresponse()
    except Exception as exc:  # noqa: BLE001 - surfaced in the report
        conn.close()
        return 0, [], f"request failed: {exc}"

    status = resp.status
    if status != 200:
        raw = resp.read().decode("utf-8", "replace")
        conn.close()
        return status, [], raw

    events: list[dict] = []
    cur_event = None
    cur_data: list[str] = []
    deadline = time.time() + timeout
    try:
        while time.time() < deadline:
            raw_line = resp.readline()
            if not raw_line:
                break
            line = raw_line.decode("utf-8", "replace").rstrip("\r\n")
            if line == "":
                if cur_event is not None or cur_data:
                    events.append(
                        {
                            "event": cur_event or "message",
                            "data": "\n".join(cur_data),
                            "ts_ms": int(time.time() * 1000),
                        }
                    )
                cur_event = None
                cur_data = []
            elif line.startswith(":"):
                continue
            elif line.startswith("event:"):
                cur_event = line[len("event:"):].strip()
            elif line.startswith("data:"):
                cur_data.append(line[len("data:"):].strip())
    except (socket.timeout, TimeoutError, OSError):
        pass
    if cur_event is not None or cur_data:
        events.append(
            {
                "event": cur_event or "message",
                "data": "\n".join(cur_data),
                "ts_ms": int(time.time() * 1000),
            }
        )
    try:
        resp.read()
    except Exception:  # noqa: BLE001 - best-effort drain
        pass
    conn.close()
    for event in events:
        event["payload"] = parse_json(event["data"])
    return status, events, None


# ── main ──────────────────────────────────────────────────────────────────


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", help="rustpbx binary (default target/debug/rustpbx[.exe])")
    parser.add_argument(
        "--sipp-mode",
        choices=["auto", "native", "docker"],
        default=os.environ.get("SIPP_MODE", "auto"),
        help="how to run the SIPp UAS (default auto: native sipp if on PATH else docker)",
    )
    parser.add_argument("--sipp-image", help="SIPp docker image (default: local sipp image or sipp/sipp:3.8.0)")
    parser.add_argument("--report", help="report path (default target/campaign-outbound-loopback/report.json)")
    parser.add_argument("--workdir", help="run directory (default target/campaign-outbound-loopback/run-<ts>)")
    parser.add_argument("--timeout", type=float, default=30.0, help="dial/SSE timeout seconds (default 30)")
    parser.add_argument(
        "--answer-hold-secs",
        type=float,
        default=1.5,
        help="delay before the post-answer webhook answers hangup (default 1.5s)",
    )
    args = parser.parse_args()

    started_wall = time.time()
    started_at = utc_now()
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    base_dir = ROOT / "target" / "campaign-outbound-loopback"
    workdir = Path(args.workdir).resolve() if args.workdir else base_dir / f"run-{stamp}"
    workdir.mkdir(parents=True, exist_ok=True)
    report_path = Path(args.report).resolve() if args.report else base_dir / "report.json"
    report_path.parent.mkdir(parents=True, exist_ok=True)

    binary = find_binary(args.bin)
    sipp = resolve_sipp(args.sipp_mode, args.sipp_image)
    sipp_mode = sipp["mode"]
    host_ip = detect_host_ip() if sipp_mode == "docker" else "127.0.0.1"

    http_port = pick_tcp_port()
    sip_port = pick_udp_port()
    rtp_base = pick_rtp_range()
    uas_port = pick_udp_port()
    media_port = pick_udp_port()

    log(f"rustpbx binary: {binary}")
    log(f"sipp: mode={sipp_mode} source={sipp.get('image') or sipp.get('bin')}")
    log(
        f"ports: http={http_port} sip_udp={sip_port} rtp={rtp_base}-{rtp_base + 39} "
        f"sipp_uas={uas_port} sipp_media={media_port} host_ip={host_ip}"
    )
    log(f"workdir: {workdir}")

    pcap_dir = ROOT / "tests" / "sipp-bench"
    pcap_host = pcap_dir / "g711u_5s.pcap"
    if not pcap_host.is_file():
        raise SystemExit(f"missing SIPp pcap fixture: {pcap_host}")
    pcap_path = "/work/g711u_5s.pcap" if sipp_mode == "docker" else str(pcap_host)
    if sipp_mode == "docker":
        shutil.copyfile(pcap_host, workdir / "g711u_5s.pcap")

    scenario_path = workdir / "loopback_uas.xml"
    scenario_path.write_text(
        render_uas_scenario(host_ip, uas_port, media_port, pcap_path), encoding="utf-8"
    )
    config_path = workdir / "rustpbx.toml"
    config_path.write_text(
        render_config(http_port, sip_port, rtp_base, uas_port, host_ip), encoding="utf-8"
    )

    assertions: list[dict] = []

    def check(name: str, passed: bool, detail: str = "") -> bool:
        assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")
        return bool(passed)

    hook = AnswerHook(hold_secs=args.answer_hold_secs)
    hook.start()
    sipp_proc = SippProcess()
    server = RustpbxProcess(binary, config_path, workdir)
    call_id = f"loopback-{stamp}"
    sse_status = 0
    sse_events: list[dict] = []
    sse_error = None
    sipp_exit = None
    cdr_item = None
    billing_item = None
    rate_rule_status = None
    rate_rule_body = None
    health_ok = False

    try:
        # 1. SIPp UAS
        if sipp_mode == "docker":
            sipp_proc.start_docker(
                sipp["bin"], sipp["image"], f"rustpbx-loopback-sipp-{stamp}",
                workdir, scenario_path, uas_port, media_port,
            )
        else:
            sipp_proc.start_native(
                sipp["bin"], workdir, scenario_path, uas_port, media_port
            )
        time.sleep(0.5)
        check("sipp_started", sipp_proc.is_running(), f"mode={sipp_mode}")

        # 2. rustpbx startup
        server.start()
        health_deadline = time.time() + 40
        last_health_error = "not attempted"
        while time.time() < health_deadline:
            if server.proc and server.proc.poll() is not None:
                last_health_error = f"process exited with code {server.proc.returncode}"
                break
            try:
                status, _ = http_json(
                    "GET", f"http://127.0.0.1:{http_port}/ami/v1/health", timeout=5
                )
            except (urllib.error.URLError, OSError, http.client.HTTPException) as exc:
                last_health_error = str(exc)
                time.sleep(0.3)
                continue
            if status == 200:
                health_ok = True
                break
            last_health_error = f"status={status}"
            time.sleep(0.3)
        if not check(
            "health_ok",
            health_ok,
            f"GET /ami/v1/health 200 (port {http_port})"
            if health_ok
            else f"GET /ami/v1/health failed: {last_health_error}",
        ):
            raise RuntimeError(
                "rustpbx did not become healthy; log tail:\n" + server.log_tail()
            )

        # 3. Billing rate rule on the loopback trunk (campaign API)
        status, raw = http_json(
            "POST",
            f"http://127.0.0.1:{http_port}/campaign/v1/billing/rate-rules",
            headers={"Authorization": f"Bearer {CAMPAIGN_TOKEN}"},
            body={
                "trunk": "loopback",
                "called_prefix": "138",
                "rate_per_minute_micros": 1_000_000,
                "connection_fee_micros": 0,
                "billing_increment_secs": 1,
                "min_billable_secs": 1,
                "currency": "CNY",
                "timezone_offset_minutes": 0,
            },
        )
        rate_rule_status = status
        rate_rule_body = parse_json(raw)
        check(
            "rate_rule_created",
            status in (200, 201),
            f"POST /campaign/v1/billing/rate-rules -> {status}",
        )

        # 4. Trigger the outbound call through the AMI dial SSE endpoint.
        dial_payload = {
            "call_id": call_id,
            "caller_id": "sip:loopback@127.0.0.1",
            "destination": f"sip:{CALLED_NUMBER}@127.0.0.1:{uas_port}",
            "trunk": "loopback",
            "ring_timeout": 15,
            "on_answer": {
                "type": "webhook",
                "url": f"http://127.0.0.1:{hook.port}/answer",
                "timeout_secs": 5,
                "fallback": {"type": "hangup"},
            },
            "metadata": {"loopback": "c02", "tenant_id": "1"},
        }
        log(f"dial call_id={call_id} destination={dial_payload['destination']}")
        sse_status, sse_events, sse_error = dial_sse(http_port, dial_payload, args.timeout)
        check(
            "outbound_dial_sse_started",
            sse_status == 200,
            f"POST /ami/v1/outbound/dial -> {sse_status}"
            + (f" ({sse_error})" if sse_error else ""),
        )
        event_names = [event["event"] for event in sse_events]
        check(
            "sse_call_answered",
            "call_answered" in event_names,
            f"events={event_names}",
        )
        check(
            "sse_call_hangup",
            "call_hangup" in event_names,
            f"events={event_names}",
        )

        # 5. Webhook received the post-answer payload.
        with hook._lock:
            posts = list(hook.posts)
        hook_ok = any(
            isinstance(post.get("payload"), dict)
            and post["payload"].get("call_id") == call_id
            and post["payload"].get("answered_at")
            for post in posts
        )
        check(
            "answer_webhook_received",
            hook_ok,
            f"posts={len(posts)} call_id={call_id}",
        )

        # 6. SIPp scenario completed cleanly (INVITE -> ACK -> BYE answered).
        sipp_exit = sipp_proc.wait(15)
        check(
            "sipp_scenario_completed",
            sipp_exit == 0,
            f"exit_code={sipp_exit}",
        )
        sipp_log = sipp_proc.collect_logs()
        (workdir / "sipp_console.log").write_text(sipp_log, encoding="utf-8", errors="replace")
        sipp_errors = list(workdir.glob("*errors.log"))
        error_text = ""
        for path in sipp_errors:
            try:
                error_text += path.read_text(encoding="utf-8", errors="replace")
            except OSError:
                pass
        check(
            "sipp_no_unexpected_messages",
            not error_text.strip(),
            f"errors_log_bytes={len(error_text.strip())}",
        )

        # 7. CDR via console API (/api/call-records).
        cdr_deadline = time.time() + args.timeout
        last_cdr_detail = "no response"
        while time.time() < cdr_deadline:
            status, raw = http_json(
                "POST",
                f"http://127.0.0.1:{http_port}/api/call-records",
                headers={"Authorization": f"Bearer {CONSOLE_TOKEN}"},
                body={"filters": {"q": call_id}, "page": 1, "per_page": 5},
                timeout=5,
            )
            payload = parse_json(raw) if raw else None
            if status == 200 and isinstance(payload, dict):
                items = payload.get("items") or []
                if items:
                    cdr_item = items[0]
                    break
                last_cdr_detail = f"status=200 items=0 total={payload.get('total_items')}"
            else:
                last_cdr_detail = f"status={status} body={raw[:200] if raw else ''}"
            time.sleep(0.3)
        check(
            "cdr_recorded",
            cdr_item is not None,
            f"call_id={call_id} {last_cdr_detail}"
            if cdr_item is None
            else f"call_id={cdr_item.get('call_id')} status={cdr_item.get('status')} "
                 f"duration_secs={cdr_item.get('duration_secs')}",
        )
        if cdr_item is not None:
            check(
                "cdr_completed",
                str(cdr_item.get("status", "")).lower() in ("completed", "answered", "success")
                or cdr_item.get("ended_at") is not None,
                f"status={cdr_item.get('status')} ended_at={cdr_item.get('ended_at')}",
            )
            check(
                "cdr_trunk_attributed",
                cdr_item.get("outbound_trunk") == "loopback",
                f"outbound_trunk={cdr_item.get('outbound_trunk')} "
                f"outbound_trunk_dest={cdr_item.get('outbound_trunk_dest')} "
                f"duration_secs={cdr_item.get('duration_secs')}",
            )

        # 8. Billing ledger row via campaign API (/campaign/v1/billing/cdrs).
        billing_deadline = time.time() + args.timeout
        last_billing_detail = "no response"
        while time.time() < billing_deadline:
            status, raw = http_json(
                "GET",
                f"http://127.0.0.1:{http_port}/campaign/v1/billing/cdrs?limit=200",
                headers={"Authorization": f"Bearer {CAMPAIGN_TOKEN}"},
                timeout=5,
            )
            payload = parse_json(raw) if raw else None
            if status == 200 and isinstance(payload, dict):
                rows = payload.get("cdrs") or []
                for row in rows:
                    if row.get("rustpbx_call_id") == call_id:
                        billing_item = row
                        break
                if billing_item is not None:
                    break
                last_billing_detail = f"status=200 rows={len(rows)}"
            else:
                last_billing_detail = f"status={status} body={raw[:200] if raw else ''}"
            time.sleep(0.3)
        check(
            "billing_cdr_recorded",
            billing_item is not None,
            f"call_id={call_id} {last_billing_detail}"
            if billing_item is None
            else f"id={billing_item.get('id')} trunk={billing_item.get('trunk')} "
                 f"source={billing_item.get('source')} amount_micros={billing_item.get('amount_micros')}",
        )
        if billing_item is not None:
            check(
                "billing_cdr_rated",
                billing_item.get("trunk") == "loopback"
                and billing_item.get("source") == "pbx"
                and int(billing_item.get("amount_micros") or 0) > 0
                and int(billing_item.get("billable_secs") or 0) >= 1,
                f"trunk={billing_item.get('trunk')} source={billing_item.get('source')} "
                f"billable_secs={billing_item.get('billable_secs')} "
                f"amount_micros={billing_item.get('amount_micros')} "
                f"currency={billing_item.get('currency')}",
            )

    except Exception as exc:  # noqa: BLE001 - report, do not crash before cleanup
        check("run_completed", False, f"{type(exc).__name__}: {exc}")
        log(server.log_tail())
    finally:
        sipp_log = sipp_proc.collect_logs()
        if sipp_log and not (workdir / "sipp_console.log").exists():
            (workdir / "sipp_console.log").write_text(sipp_log, encoding="utf-8", errors="replace")
        sipp_proc.stop()
        server.stop()
        hook.stop()

    passed = bool(assertions) and all(item["passed"] for item in assertions)
    report = {
        "tool": "campaign_outbound_loopback",
        "started_at": started_at,
        "duration_secs": round(time.time() - started_wall, 2),
        "passed": passed,
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "rustpbx_bin": str(binary),
            "sipp_mode": sipp_mode,
            "sipp_binary": sipp.get("bin"),
            "sipp_image": sipp.get("image"),
            "host_ip": host_ip,
        },
        "ports": {
            "http": http_port,
            "sip_udp": sip_port,
            "rtp_start": rtp_base,
            "rtp_end": rtp_base + 39,
            "sipp_uas": uas_port,
            "sipp_media": media_port,
            "answer_webhook": hook.port,
        },
        "call_id": call_id,
        "assertions": assertions,
        "sse_status": sse_status,
        "sse_events": sse_events,
        "webhook_posts": posts if "posts" in locals() else [],
        "rate_rule": {"status": rate_rule_status, "body": rate_rule_body},
        "cdr": cdr_item,
        "billing_cdr": billing_item,
        "artifacts": {
            "workdir": str(workdir),
            "config": str(config_path),
            "scenario": str(scenario_path),
            "rustpbx_log": str(server.log_path),
            "sipp_log": str(workdir / "sipp_console.log"),
            "report": str(report_path),
        },
    }
    report_path.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")

    log(f"report: {report_path}")
    if passed:
        log("LOOPBACK OK")
        return 0
    log("LOOPBACK FAILED")
    return 1


if __name__ == "__main__":
    sys.exit(main())
