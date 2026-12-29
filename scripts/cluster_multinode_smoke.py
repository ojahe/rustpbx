#!/usr/bin/env python3
"""Shared-PostgreSQL multi-node cluster smoke test.

What it does (repeatable, random free ports, no fixed 5060 / 5432):

1. Prepares a shared database: `--db postgres://...` when supplied, otherwise
   starts a temporary `postgres:17-alpine` Docker container published on a
   random loopback port.  With `--session-backend redis` it also needs a shared
   Redis (`--redis-url` / `RUSTPBX_TEST_REDIS_URL`, default 127.0.0.1:6379/15;
   falls back to a temporary Docker `redis:7-alpine` container when local
   Redis is unreachable).
2. Generates one TOML per node: distinct HTTP/SIP/RTP ports, all nodes in
   `[[cluster.peers]]`, shared `database_url`, `session_registry_backend` =
   `db|redis`, AMI allowed on 127.0.0.1, outbound line (`[outbound]`, `[rwi]`,
   trunk `loopback`) pointing at a SIPp UAS.
3. Runs `rustpbx --conf <cfg> check-config` for every node, starts the nodes
   (waiting for `GET /ami/v1/health`), and verifies the commerce `/cluster/*`
   AMI routes exist (`--features commerce` build required).
4. Places a real call through node A (`POST /ami/v1/outbound/dial` SSE with a
   SIPp UAS answering and a held post-answer webhook), then asserts from node B
   that `GET /ami/v1/cluster/session_owner/{call_id}` resolves to node A and
   `GET /ami/v1/cluster/dialog_snapshots/{call_id}` carries node A's snapshot;
   node-local `/ami/v1/dialogs` and `/cluster/list_calls` are checked on the
   owner and shown not to contain the call on the non-owner node.
5. Ends the call through the webhook, asserting SSE `call_hangup`, registry
   unregister (404 from node B) and dialog snapshot cleanup.
6. Rolling restart: gracefully drains/stops node A (POSIX SIGTERM; on Windows
   the equivalent AMI `POST /ami/v1/shutdown` drain path), verifies the
   surviving node still answers calls and registers ownership, restarts node A.
7. Failure case: places a call on node A, `kill -9` (abrupt terminate) node A,
   verifies the survivor stays healthy and serves a new call, and that the
   dead node's registry row (after the configured TTL) and dialog snapshot are
   reclaimed by the sweeper (no residual session).
8. Writes `target/cluster-smoke/report.json` with every assertion, timing and
   log path; exits 0 only when every assertion passed.

Run through `scripts/cluster_multinode_smoke.sh`; see `--help` for options.
"""

from __future__ import annotations

import argparse
import http.client
import http.server
import json
import os
import platform
import shutil
import signal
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
CALLED_NUMBER = "13800138000"
DEFAULT_SIPP_IMAGE = "sipp/sipp:3.8.0"
POSTGRES_IMAGES = [
    "postgres:17-alpine",
    "docker.1ms.run/library/postgres:17-alpine",
    "postgres:16-alpine",
    "docker.1ms.run/library/postgres:16-alpine",
]
REDIS_IMAGES = [
    "redis:7-alpine",
    "docker.1ms.run/library/redis:7-alpine",
    "redis:7",
    "redis:6-alpine",
]

_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
# Host address the nodes bind their HTTP listener, SIP proxy and cluster peers
# to, and that the test client uses for AMI requests. Set in main() from
# detect_host_ip() when SIPp runs in Docker (a socket bound to 127.0.0.1
# cannot send SIP to a LAN address on Windows).
NODE_HOST = "127.0.0.1"


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def mask_url(url: str) -> str:
    """Hide credentials in a connection URL before writing it to the report."""
    if "://" not in url:
        return url
    scheme, rest = url.split("://", 1)
    if "@" not in rest:
        return url
    creds, tail = rest.rsplit("@", 1)
    user = creds.split(":", 1)[0]
    return f"{scheme}://{user}:***@{tail}"


# ── port helpers ──────────────────────────────────────────────────────────


def pick_tcp_port(used: set[int]) -> int:
    for _ in range(200):
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        finally:
            sock.close()
        if port not in used:
            used.add(port)
            return port
    raise RuntimeError("no free TCP port found")


def pick_udp_port(used: set[int]) -> int:
    for _ in range(200):
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        finally:
            sock.close()
        if port not in used:
            used.add(port)
            return port
    raise RuntimeError("no free UDP port found")


def pick_rtp_range(count: int, used: set[int]) -> int:
    """Find an even base port with `count` consecutive free UDP ports."""
    for base in range(20000, 29000, count):
        if any(port in used for port in range(base, base + count)):
            continue
        socks: list[socket.socket] = []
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
            used.update(range(base, base + count))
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
    except (urllib.error.URLError, OSError, http.client.HTTPException) as exc:
        # Surface transport failures with an HTTP-like status so callers can
        # assert on a single tuple shape.
        return 0, f"transport error: {exc}"


def parse_json(raw: str):
    try:
        return json.loads(raw)
    except (TypeError, ValueError):
        return None


# ── Redis helpers (minimal RESP client) ───────────────────────────────────


def parse_redis_url(url: str):
    if not url.startswith("redis://"):
        raise ValueError(f"unsupported redis URL (only redis://): {mask_url(url)}")
    rest = url[len("redis://"):]
    creds = None
    if "@" in rest:
        creds, rest = rest.split("@", 1)
    host_port, _, db_part = rest.partition("/")
    if ":" in host_port:
        host, port_str = host_port.rsplit(":", 1)
        port = int(port_str)
    else:
        host, port = host_port, 6379
    db = int(db_part) if db_part else 0
    user = None
    password = None
    if creds:
        if ":" in creds:
            user, password = creds.split(":", 1)
        else:
            password = creds
    return host, port, db, user, password


def redis_command(sock: socket.socket, *args: str) -> bytes:
    chunks = [f"*{len(args)}\r\n".encode()]
    for arg in args:
        data = arg.encode("utf-8")
        chunks.append(f"${len(data)}\r\n".encode() + data + b"\r\n")
    sock.sendall(b"".join(chunks))
    return redis_read_reply(sock)


def redis_read_line(sock: socket.socket) -> bytes:
    buf = bytearray()
    while not buf.endswith(b"\r\n"):
        ch = sock.recv(1)
        if not ch:
            raise ConnectionError("redis connection closed")
        buf.extend(ch)
    return bytes(buf[:-2])


def redis_read_reply(sock: socket.socket) -> bytes:
    """Only the reply shapes needed for AUTH/SELECT/PING/SCAN/DEL."""
    line = redis_read_line(sock)
    kind, payload = line[:1], line[1:]
    if kind in (b"+", b":", b"-"):
        return line
    if kind == b"$":
        length = int(payload)
        if length < 0:
            return b"$-1"
        data = b""
        while len(data) < length + 2:
            chunk = sock.recv(length + 2 - len(data))
            if not chunk:
                raise ConnectionError("redis connection closed")
            data += chunk
        return data[:length]
    if kind == b"*":
        count = int(payload)
        out = []
        for _ in range(max(count, 0)):
            out.append(redis_read_reply(sock))
        return b"\n".join(out)
    return line


def redis_ping(url: str, timeout: float = 2.0) -> tuple[bool, str]:
    try:
        host, port, db, user, password = parse_redis_url(url)
        sock = socket.create_connection((host, port), timeout=timeout)
        try:
            sock.settimeout(timeout)
            if password:
                args = ["AUTH", user, password] if user else ["AUTH", password]
                reply = redis_command(sock, *args)
                if reply.startswith(b"-"):
                    return False, f"AUTH failed: {reply.decode('utf-8', 'replace')}"
            if db:
                reply = redis_command(sock, "SELECT", str(db))
                if reply.startswith(b"-"):
                    return False, f"SELECT {db} failed: {reply.decode('utf-8', 'replace')}"
            reply = redis_command(sock, "PING")
            ok = reply.strip() == b"+PONG"
            return ok, reply.decode("utf-8", "replace")
        finally:
            sock.close()
    except (OSError, ValueError) as exc:
        return False, str(exc)


def redis_delete_prefix(url: str, prefix: str) -> int:
    """Best-effort SCAN+DEL cleanup of keys under a unique test prefix."""
    deleted = 0
    try:
        host, port, db, user, password = parse_redis_url(url)
        sock = socket.create_connection((host, port), timeout=3.0)
        try:
            sock.settimeout(3.0)
            if password:
                args = ["AUTH", user, password] if user else ["AUTH", password]
                redis_command(sock, *args)
            if db:
                redis_command(sock, "SELECT", str(db))
            cursor = "0"
            while True:
                reply = redis_command(sock, "SCAN", cursor, "MATCH", f"{prefix}*", "COUNT", "200")
                lines = reply.split(b"\n")
                if not lines:
                    break
                cursor = lines[0].decode("utf-8", "replace")
                keys = [item.decode("utf-8", "replace") for item in lines[1:] if item]
                if keys:
                    redis_command(sock, "DEL", *keys)
                    deleted += len(keys)
                if cursor == "0":
                    break
            return deleted
        finally:
            sock.close()
    except (OSError, ValueError):
        return deleted


# ── post-answer webhook that holds the call until released ────────────────


class CallHolder:
    def __init__(self) -> None:
        self.received = threading.Event()
        self.release = threading.Event()


class HoldHook:
    """Answers post-answer webhooks only after the test releases the call."""

    def __init__(self) -> None:
        self.posts: list[dict] = []
        self._lock = threading.Lock()
        self._holders: dict[str, CallHolder] = {}
        parent = self

        class Server(http.server.ThreadingHTTPServer):
            daemon_threads = True
            allow_reuse_address = True

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length).decode("utf-8", "replace")
                payload = parse_json(raw)
                call_id = payload.get("call_id") if isinstance(payload, dict) else None
                with parent._lock:
                    parent.posts.append({"path": self.path, "payload": payload})
                    holder = parent._holders.get(call_id) if isinstance(call_id, str) else None
                if holder is not None:
                    holder.received.set()
                    holder.release.wait(timeout=180)
                body = json.dumps({"action": "hangup"}).encode("utf-8")
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                except OSError:
                    return

            def log_message(self, *_args):
                return

        self.server = Server(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self._started = False

    def start(self) -> None:
        self._thread.start()
        self._started = True

    def register(self, call_id: str) -> CallHolder:
        holder = CallHolder()
        with self._lock:
            self._holders[call_id] = holder
        return holder

    def release_all(self) -> None:
        with self._lock:
            holders = list(self._holders.values())
        for holder in holders:
            holder.release.set()

    def stop(self) -> None:
        self.release_all()
        if self._started and self._thread.is_alive():
            self.server.shutdown()
        self.server.server_close()


# ── SIPp UAS ──────────────────────────────────────────────────────────────


def render_uas_scenario(host_ip: str, uas_port: int, media_port: int, pcap_path: str) -> str:
    return f"""<?xml version="1.0" encoding="ISO-8859-1" ?>
<!DOCTYPE scenario SYSTEM "sipp.dtd">
<scenario name="cluster_uas">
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

  <recv request="BYE" timeout="60000" crlf="true" />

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

  <timewait milliseconds="400" />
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
    image = image or DEFAULT_SIPP_IMAGE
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
                     uas_port: int, media_port: int, host_ip: str = "127.0.0.1") -> None:
        self.mode = "native"
        self.log_path = workdir / "sipp.log"
        args = [
            bin_path,
            "-sf", str(scenario),
            "-i", host_ip,
            "-p", str(uas_port),
            "-mi", host_ip,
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
            return (result.stdout or "") + (result.stderr or "")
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


# ── shared test services (PostgreSQL / Redis) ─────────────────────────────


class Services:
    def __init__(self) -> None:
        self.containers: list[str] = []
        self.postgres_url: str | None = None
        self.postgres_source = "none"
        self.redis_url: str | None = None
        self.redis_source = "none"
        self.redis_owned = False
        self.db_port = 0
        self.redis_port = 0

    def cleanup(self, keep: bool) -> None:
        if keep:
            return
        for name in self.containers:
            subprocess.run(["docker", "rm", "-f", name], capture_output=True)
        self.containers.clear()


def docker_pick_image(docker: str, images: list[str]) -> str | None:
    for image in images:
        if docker_image_present(docker, image):
            return image
    for image in images:
        pull = subprocess.run([docker, "pull", image], capture_output=True, text=True)
        if pull.returncode == 0:
            return image
    return None


def start_postgres(services: Services, stamp: str, used: set[int]) -> str:
    docker = shutil.which("docker")
    if not docker:
        raise RuntimeError("--db not supplied and docker is unavailable to start PostgreSQL")
    image = docker_pick_image(docker, POSTGRES_IMAGES)
    if not image:
        raise RuntimeError(
            "no local PostgreSQL Docker image and pull failed; pass --db postgres://..."
        )
    port = pick_tcp_port(used)
    name = f"rustpbx-cluster-pg-{stamp}"
    subprocess.run([docker, "rm", "-f", name], capture_output=True)
    args = [
        docker, "run", "-d",
        "--name", name,
        "-e", "POSTGRES_USER=rustpbx",
        "-e", "POSTGRES_PASSWORD=rustpbx",
        "-e", "POSTGRES_DB=rustpbx_smoke",
        "-p", f"127.0.0.1:{port}:5432",
        image,
    ]
    result = subprocess.run(args, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(
            f"failed to start PostgreSQL container: "
            f"{result.stderr.strip() or result.stdout.strip()}"
        )
    services.containers.append(name)
    deadline = time.time() + 60
    ready = False
    while time.time() < deadline:
        check = subprocess.run(
            [docker, "exec", name, "pg_isready", "-U", "rustpbx", "-d", "rustpbx_smoke"],
            capture_output=True,
            text=True,
        )
        if check.returncode == 0:
            ready = True
            break
        time.sleep(0.5)
    if not ready:
        raise RuntimeError("PostgreSQL container did not become ready within 60s")
    services.db_port = port
    services.postgres_source = f"docker:{image}"
    return f"postgres://rustpbx:rustpbx@127.0.0.1:{port}/rustpbx_smoke?sslmode=disable"


def start_redis(services: Services, stamp: str, used: set[int], explicit_url: str | None) -> str:
    candidates: list[tuple[str, str, bool]] = []
    if explicit_url:
        candidates.append((explicit_url, "explicit", False))
    if os.environ.get("RUSTPBX_TEST_REDIS_URL"):
        candidates.append((os.environ["RUSTPBX_TEST_REDIS_URL"], "env", False))
    candidates.append(("redis://127.0.0.1:6379/15", "default-local", False))
    for url, source, _ in candidates:
        ok, detail = redis_ping(url)
        if ok:
            services.redis_url = url
            services.redis_source = source
            return url
        if source in ("explicit", "env"):
            raise RuntimeError(f"Redis at {mask_url(url)} is unreachable: {detail}")
    if explicit_url:
        raise RuntimeError(f"Redis at {mask_url(explicit_url)} is unreachable")

    docker = shutil.which("docker")
    if not docker:
        raise RuntimeError(
            "no reachable Redis and docker is unavailable; pass --redis-url redis://..."
        )
    image = docker_pick_image(docker, REDIS_IMAGES)
    if not image:
        raise RuntimeError("no local Redis Docker image and pull failed; pass --redis-url")
    port = pick_tcp_port(used)
    name = f"rustpbx-cluster-redis-{stamp}"
    subprocess.run([docker, "rm", "-f", name], capture_output=True)
    result = subprocess.run(
        [
            docker, "run", "-d", "--name", name,
            "-p", f"127.0.0.1:{port}:6379",
            image,
        ],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(
            f"failed to start Redis container: {result.stderr.strip() or result.stdout.strip()}"
        )
    services.containers.append(name)
    url = f"redis://127.0.0.1:{port}/0"
    deadline = time.time() + 30
    detail = ""
    while time.time() < deadline:
        ok, detail = redis_ping(url)
        if ok:
            services.redis_url = url
            services.redis_source = f"docker:{image}"
            services.redis_owned = True
            services.redis_port = port
            return url
        time.sleep(0.5)
    raise RuntimeError(f"Redis container did not become ready: {detail}")


# ── rustpbx node process ──────────────────────────────────────────────────


class RustpbxNode:
    def __init__(self, index: int, binary: Path, workdir: Path, http_port: int,
                 sip_port: int, rtp_base: int, config_path: Path,
                 addr: str = "127.0.0.1") -> None:
        self.index = index
        self.name = f"node-{chr(ord('a') + index)}"
        self.binary = binary
        self.workdir = workdir
        self.addr = addr
        self.http_port = http_port
        self.sip_port = sip_port
        self.rtp_base = rtp_base
        self.config_path = config_path
        self.expected_node_id = f"{addr}:{sip_port}"
        self.proc: subprocess.Popen | None = None
        self.log_paths: list[Path] = []
        self.starts = 0

    def start(self) -> Path:
        self.starts += 1
        log_path = self.workdir / f"{self.name}-run{self.starts}.log"
        self.log_paths.append(log_path)
        handle = open(log_path, "wb")
        self.proc = subprocess.Popen(
            [str(self.binary), "--conf", str(self.config_path)],
            cwd=str(self.workdir),
            stdout=handle,
            stderr=subprocess.STDOUT,
        )
        return log_path

    def log_tail(self, lines: int = 40, log_path: Path | None = None) -> str:
        path = log_path or (self.log_paths[-1] if self.log_paths else None)
        if path is None:
            return ""
        try:
            content = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""
        return "\n".join(content.splitlines()[-lines:])

    def health(self, timeout: float = 40.0) -> tuple[bool, dict | None, str]:
        deadline = time.time() + timeout
        detail = "not attempted"
        while time.time() < deadline:
            if self.proc and self.proc.poll() is not None:
                return False, None, f"process exited with code {self.proc.returncode}"
            status, raw = http_json(
                "GET", f"http://{self.addr}:{self.http_port}/ami/v1/health", timeout=3
            )
            if status == 200:
                return True, parse_json(raw), "health 200"
            detail = f"status={status}" + (f" body={raw[:160]}" if raw else "")
            time.sleep(0.25)
        return False, None, detail

    def graceful_stop(self, drain_timeout: float = 20.0) -> dict:
        """Drain+stop: SIGTERM on POSIX, AMI /shutdown on Windows."""
        if not self.proc:
            return {"method": "not-running", "exit_code": None, "elapsed_secs": 0.0}
        started = time.time()
        if os.name != "nt":
            method = "sigterm"
            try:
                os.kill(self.proc.pid, signal.SIGTERM)
            except OSError as exc:
                return {"method": method, "exit_code": None, "error": str(exc)}
        else:
            method = "ami-shutdown"
            status, raw = http_json(
                "POST",
                f"http://{self.addr}:{self.http_port}/ami/v1/shutdown",
                body={"force": False, "timeout_secs": int(drain_timeout)},
                timeout=5,
            )
            if status not in (200, 202):
                return {
                    "method": method,
                    "exit_code": None,
                    "error": f"POST /ami/v1/shutdown -> {status} {raw[:160]}",
                }
        try:
            code = self.proc.wait(timeout=drain_timeout + 10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
            code = self.proc.poll()
            return {
                "method": method,
                "exit_code": code,
                "elapsed_secs": round(time.time() - started, 2),
                "timed_out": True,
            }
        return {
            "method": method,
            "exit_code": code,
            "elapsed_secs": round(time.time() - started, 2),
        }

    def kill_abrupt(self) -> dict:
        if not self.proc:
            return {"method": "not-running", "exit_code": None}
        started = time.time()
        if os.name != "nt":
            method = "sigkill"
            try:
                os.kill(self.proc.pid, signal.SIGKILL)
            except OSError as exc:
                return {"method": method, "exit_code": None, "error": str(exc)}
        else:
            method = "terminate-process"
            self.proc.kill()
        try:
            code = self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            return {"method": method, "exit_code": None, "timed_out": True}
        return {
            "method": method,
            "exit_code": code,
            "elapsed_secs": round(time.time() - started, 2),
        }

    def ensure_stopped(self) -> None:
        if not self.proc:
            return
        if self.proc.poll() is None:
            self.proc.kill()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass


# ── SSE dial client ───────────────────────────────────────────────────────


def dial_sse(http_port: int, payload: dict, timeout: float, sink: list | None = None):
    status = 0
    events: list[dict] = sink if sink is not None else []
    error = None
    conn = http.client.HTTPConnection(NODE_HOST, http_port, timeout=timeout)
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
    except Exception as exc:  # noqa: BLE001 - surfaced in report
        conn.close()
        return 0, [], f"request failed: {exc}"

    status = resp.status
    if status != 200:
        raw = resp.read().decode("utf-8", "replace")
        conn.close()
        return status, [], raw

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
    except (socket.timeout, TimeoutError, OSError, http.client.HTTPException) as exc:
        error = f"stream read ended: {type(exc).__name__}: {exc}"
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
    return status, events, error


# ── config rendering / helpers ────────────────────────────────────────────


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
        "(cluster AMI routes need a `--features commerce` build)"
    )


def render_node_config(index: int, *, http_port: int, sip_port: int, rtp_base: int,
                       db_url: str, session_backend: str, redis_url: str | None,
                       redis_prefix: str, peers: list[dict], uas_dest: str,
                       bind_host: str = "127.0.0.1") -> str:
    ami_allows = sorted({"127.0.0.1", bind_host})
    peer_blocks = []
    for peer in peers:
        peer_blocks.append(
            "[[cluster.peers]]\n"
            f'addr = "{peer["addr"]}"\n'
            f'sip_port = {peer["sip_port"]}\n'
            f'ami_port = {peer["http_port"]}\n'
        )
    cluster_extra = ""
    if session_backend == "redis":
        cluster_extra = (
            f'session_registry_redis_url = "{redis_url}"\n'
            f'session_registry_redis_prefix = "{redis_prefix}"\n'
        )
    return f'''http_addr = "{bind_host}:{http_port}"
database_url = "{db_url}"
log_level = "info"
instance_id = "smoke-node-{index}"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 39}

[proxy]
addr = "{bind_host}"
udp_port = {sip_port}
media_proxy = "all"
enable_latching = false
ensure_user = false
modules = ["auth", "registrar", "call"]

[proxy.trunks.loopback]
dest = "{uas_dest}"

[outbound]
enabled = true
max_concurrent = 10
default_ring_timeout = 15
default_answer_timeout = 30
default_webhook_timeout = 180

# Required for outbound dial: the RWI gateway / call registry are created only
# when [rwi] is present, even for SSE-only callers.
[rwi]

[ami]
allows = {json.dumps(ami_allows)}

[console]
session_secret = "cluster-smoke-console-secret-0123456789"

[cluster]
session_registry_backend = "{session_backend}"
session_registry_ttl_secs = 5
session_registry_heartbeat_secs = 2
session_max_age_secs = 120
dialog_snapshot_interval_secs = 2
dialog_snapshot_ttl_secs = 8
{cluster_extra}
{chr(10).join(peer_blocks)}'''


class SmokeRun:
    def __init__(self, args) -> None:
        self.args = args
        self.assertions: list[dict] = []
        self.calls: list[dict] = []
        self.started_wall = time.time()
        self.started_at = utc_now()
        self.stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
        self.base_dir = ROOT / "target" / "cluster-smoke"
        self.workdir = (
            Path(args.workdir).resolve()
            if args.workdir
            else self.base_dir / f"run-{self.stamp}"
        )
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.report_path = (
            Path(args.report).resolve()
            if args.report
            else self.base_dir / "report.json"
        )
        self.report_path.parent.mkdir(parents=True, exist_ok=True)

    def check(self, name: str, passed: bool, detail: str = "") -> bool:
        self.assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")
        return bool(passed)


# ── call helpers ──────────────────────────────────────────────────────────


class ActiveCall:
    def __init__(self, tag: str, call_id: str, node: RustpbxNode,
                 holder: CallHolder, sipp: SippProcess) -> None:
        self.tag = tag
        self.call_id = call_id
        self.node = node
        self.holder = holder
        self.sipp = sipp
        self.sse_status = 0
        self.sse_events: list[dict] = []
        self.sse_error: str | None = None
        self.thread: threading.Thread | None = None

    def event_names(self) -> list[str]:
        return [event["event"] for event in self.sse_events]


def wait_call_answered(run: SmokeRun, call: ActiveCall, timeout: float = 25.0) -> bool:
    received = call.holder.received.wait(timeout=timeout)
    if not received:
        run.check(
            f"call_{call.tag}_answered",
            False,
            f"webhook post-answer not received within {timeout}s; "
            f"sse_status={call.sse_status} events={call.event_names()} "
            f"error={call.sse_error}",
        )
        return False
    return True


def wait_for_event(call: ActiveCall, name: str, timeout: float = 5.0) -> bool:
    return bool(wait_until(lambda: name in call.event_names(), timeout=timeout, interval=0.1))


def end_call(call: ActiveCall, timeout: float = 15.0) -> dict:
    call.holder.release.set()
    if call.thread:
        call.thread.join(timeout=timeout)
    sipp_exit = call.sipp.wait(10)
    call.sipp.stop()
    return {
        "call_id": call.call_id,
        "tag": call.tag,
        "node": call.node.name,
        "node_index": call.node.index,
        "sse_status": call.sse_status,
        "sse_events": call.event_names(),
        "sse_error": call.sse_error,
        "sipp_exit": sipp_exit,
    }


def get_json(port: int, path: str, timeout: float = 4.0):
    status, raw = http_json("GET", f"http://{NODE_HOST}:{port}{path}", timeout=timeout)
    return status, parse_json(raw), raw


def session_owner(port: int, call_id: str):
    return get_json(port, f"/ami/v1/cluster/session_owner/{call_id}")


def list_calls(port: int):
    return get_json(port, "/ami/v1/cluster/list_calls?limit=50")


def list_call_ids(port: int) -> list[str]:
    status, payload, _raw = list_calls(port)
    if status != 200 or not isinstance(payload, dict):
        return []
    out = []
    for item in payload.get("data") or []:
        if isinstance(item, dict):
            meta = item.get("meta") or {}
            if isinstance(meta, dict) and isinstance(meta.get("session_id"), str):
                out.append(meta["session_id"])
    return out


def wait_until(predicate, timeout: float, interval: float = 0.3):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(interval)
    return last


# ── main ──────────────────────────────────────────────────────────────────


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", help="rustpbx binary (default target/debug/rustpbx[.exe]; commerce feature build required)")
    parser.add_argument("--nodes", type=int, default=2, choices=(2, 3), help="cluster nodes (2 or 3, default 2)")
    parser.add_argument(
        "--session-backend",
        default="db",
        choices=("db", "redis"),
        help="cluster session registry backend (default db)",
    )
    parser.add_argument("--db", help="shared PostgreSQL URL (default: temporary Docker postgres container)")
    parser.add_argument("--redis-url", help="shared Redis URL for --session-backend redis")
    parser.add_argument(
        "--sipp-mode",
        default=os.environ.get("SIPP_MODE", "auto"),
        help="how to run the SIPp UAS (default auto: native sipp if on PATH else docker)",
    )
    parser.add_argument("--sipp-image", help="SIPp docker image (default: local sipp image or sipp/sipp:3.8.0)")
    parser.add_argument("--report", help="report path (default target/cluster-smoke/report.json)")
    parser.add_argument("--workdir", help="run directory (default target/cluster-smoke/run-<ts>)")
    parser.add_argument("--timeout", type=float, default=30.0, help="per-assertion poll timeout seconds (default 30)")
    parser.add_argument("--drain-timeout", type=float, default=20.0, help="graceful drain timeout seconds (default 20)")
    parser.add_argument(
        "--ghost-cleanup-timeout",
        type=float,
        default=90.0,
        help="max seconds to wait for the 60s SWEA sweeper to reclaim a killed node's session (default 90)",
    )
    parser.add_argument("--keep", action="store_true", help="keep temp Docker containers and processes on exit")
    args = parser.parse_args()

    run = SmokeRun(args)
    binary = find_binary(args.bin)
    sipp = resolve_sipp(args.sipp_mode, args.sipp_image)
    sipp_mode = sipp["mode"]
    host_ip = detect_host_ip() if sipp_mode == "docker" else "127.0.0.1"
    global NODE_HOST
    NODE_HOST = host_ip
    used_ports: set[int] = set()
    used_rtp: set[int] = set()
    services = Services()
    nodes: list[RustpbxNode] = []
    hook = HoldHook()
    hook.start()
    active_calls: list[ActiveCall] = []
    final_calls: list[dict] = []
    node_events: dict[str, dict] = {}
    fatal_error: str | None = None
    redis_prefix = f"rustpbx:clustersmoke:{run.stamp}:{os.getpid()}:"
    host_ip_for_dest = host_ip
    started_wall = run.started_wall

    try:
        pcap_host = ROOT / "tests" / "sipp-bench" / "g711u_5s.pcap"
        if not pcap_host.is_file():
            raise RuntimeError(f"missing SIPp pcap fixture: {pcap_host}")
        pcap_path = f"/work/{pcap_host.name}" if sipp_mode == "docker" else str(pcap_host)
        if sipp_mode == "docker":
            shutil.copyfile(pcap_host, run.workdir / pcap_host.name)

        log(f"rustpbx binary: {binary}")
        log(f"sipp: mode={sipp_mode} source={sipp.get('image') or sipp.get('bin')}")
        log(f"workdir: {run.workdir}")

        # 1. Shared services.
        if args.db:
            services.postgres_url = args.db
            services.postgres_source = "argument"
        else:
            log("starting temporary PostgreSQL container")
            services.postgres_url = start_postgres(services, run.stamp, used_ports)
        log(f"postgres: {mask_url(services.postgres_url)} ({services.postgres_source})")
        if args.session_backend == "redis":
            services.redis_url = start_redis(services, run.stamp, used_ports, args.redis_url)
            log(f"redis: {mask_url(services.redis_url)} ({services.redis_source})")
        run.check(
            "shared_services_ready",
            bool(services.postgres_url)
            and (args.session_backend != "redis" or bool(services.redis_url)),
            f"postgres={services.postgres_source} redis={services.redis_source}",
        )

        # 2. Generate node configs + peers.
        peers = []
        for index in range(args.nodes):
            peers.append(
                {
                    "index": index,
                    "name": f"node-{chr(ord('a') + index)}",
                    "addr": host_ip,
                    "http_port": pick_tcp_port(used_ports),
                    "sip_port": pick_udp_port(used_ports),
                    "rtp_base": pick_rtp_range(40, used_rtp),
                }
            )
        # Each node gets a dedicated UAS-facing port for its static trunk
        # `loopback` destination; place_call starts a fresh SIPp UAS on that
        # port for each sequential call on the node.
        node_by_index: dict[int, RustpbxNode] = {}
        for peer in peers:
            index = peer["index"]
            node_dir = run.workdir / peer["name"]
            node_dir.mkdir(parents=True, exist_ok=True)
            # Reserve a dedicated UAS port for this node's trunk dest.
            peer["uas_port"] = pick_udp_port(used_ports)
            config_path = node_dir / "rustpbx.toml"
            config_text = render_node_config(
                index,
                http_port=peer["http_port"],
                sip_port=peer["sip_port"],
                rtp_base=peer["rtp_base"],
                db_url=services.postgres_url,
                session_backend=args.session_backend,
                redis_url=services.redis_url,
                redis_prefix=redis_prefix,
                peers=peers,
                uas_dest=f"sip:{host_ip_for_dest}:{peer['uas_port']}",
                bind_host=host_ip,
            )
            config_path.write_text(config_text, encoding="utf-8")
            node = RustpbxNode(
                index, binary, node_dir, peer["http_port"], peer["sip_port"],
                peer["rtp_base"], config_path, addr=peer["addr"],
            )
            nodes.append(node)
            node_by_index[index] = node
        run.check(
            "node_configs_generated",
            len(nodes) == args.nodes,
            ", ".join(
                f"{n.name}: http={n.http_port} sip={n.sip_port} rtp={n.rtp_base}-{n.rtp_base + 39}"
                for n in nodes
            ),
        )

        # 3. check-config for every node first.
        for node in nodes:
            result = subprocess.run(
                [str(binary), "--conf", str(node.config_path), "check-config"],
                cwd=str(node.workdir),
                capture_output=True,
                text=True,
                timeout=120,
            )
            output = ((result.stdout or "") + (result.stderr or "")).strip()
            tail = "\n".join(output.splitlines()[-6:])
            run.check(
                f"{node.name}_check_config",
                result.returncode == 0,
                f"exit={result.returncode}" + (f" {tail}" if result.returncode != 0 else ""),
            )

        # 4. Start nodes sequentially, waiting for health each.
        for node in nodes:
            log(f"starting {node.name} (http={node.http_port} sip={node.sip_port})")
            log_path = node.start()
            ok, body, detail = node.health(timeout=45)
            node_events.setdefault(node.name, {})["start"] = {
                "log": str(log_path),
                "exit_code": node.proc.poll() if node.proc else None,
            }
            if not run.check(
                f"{node.name}_health",
                ok,
                detail if ok else f"{detail}; log tail:\n{node.log_tail(30)}",
            ):
                raise RuntimeError(f"{node.name} did not become healthy: {detail}")

        # 5. Cluster AMI routes require the commerce feature.
        status, payload, raw = get_json(nodes[0].http_port, "/ami/v1/cluster/list_calls")
        if not run.check(
            "cluster_routes_available",
            status == 200,
            f"GET /ami/v1/cluster/list_calls -> {status}"
            + (" (build with --features commerce)" if status == 404 else f" {raw[:120]}"),
        ):
            raise RuntimeError(
                "cluster AMI routes are unavailable; rebuild rustpbx with `--features commerce`"
            )

        # Place a call on `node`: start a fresh SIPp UAS (-m 1) on the node's
        # reserved UAS port for the static trunk `loopback` destination, dial
        # through `/ami/v1/outbound/dial`, and hold the answered call on the
        # post-answer webhook until the test releases it.
        def place_call(node: RustpbxNode, tag: str) -> ActiveCall:
            peer = next(p for p in peers if p["index"] == node.index)
            uas_port = peer["uas_port"]
            media_port = pick_udp_port(used_ports)
            scenario_path = run.workdir / f"uas-{tag}.xml"
            scenario_path.write_text(
                render_uas_scenario(host_ip, uas_port, media_port, pcap_path),
                encoding="utf-8",
            )
            sipp_proc = SippProcess()
            if sipp_mode == "docker":
                sipp_proc.start_docker(
                    sipp["bin"], sipp["image"],
                    f"rustpbx-cluster-sipp-{run.stamp}-{tag}",
                    run.workdir, scenario_path, uas_port, media_port,
                )
            else:
                sipp_proc.start_native(
                    sipp["bin"], run.workdir, scenario_path, uas_port, media_port,
                    host_ip=host_ip,
                )
            time.sleep(0.4)
            call_id = f"cluster-smoke-{run.stamp}-{tag}"
            holder = hook.register(call_id)
            call = ActiveCall(tag, call_id, node, holder, sipp_proc)
            payload = {
                "call_id": call_id,
                "caller_id": f"sip:cluster@{host_ip}",
                "destination": f"sip:{CALLED_NUMBER}@{host_ip}:{uas_port}",
                "trunk": "loopback",
                "ring_timeout": 15,
                "on_answer": {
                    "type": "webhook",
                    "url": f"http://127.0.0.1:{hook.port}/answer",
                    "timeout_secs": 180,
                    "fallback": {"type": "hangup"},
                },
                "metadata": {"smoke": tag},
            }

            def worker():
                call.sse_status, call.sse_events, call.sse_error = dial_sse(
                    node.http_port, payload, timeout=120.0, sink=call.sse_events
                )

            call.thread = threading.Thread(
                target=worker, name=f"dial-{tag}", daemon=True
            )
            call.thread.start()
            active_calls.append(call)
            return call

        # 6. Active call on node A observed from node B.
        node_a = nodes[0]
        node_b = nodes[1]
        log(f"placing call c1 on {node_a.name}")
        call_c1 = place_call(node_a, "c1")
        if not wait_call_answered(run, call_c1):
            raise RuntimeError(
                f"call c1 did not answer; log tail:\n{node_a.log_tail(30)}"
            )
        run.check(
            "c1_answered",
            wait_for_event(call_c1, "call_answered"),
            f"events={call_c1.event_names()}",
        )
        run.check(
            "node_a_list_calls_has_c1",
            call_c1.call_id in list_call_ids(node_a.http_port),
            f"list_calls={list_call_ids(node_a.http_port)}",
        )
        status, dialogs, raw = get_json(node_a.http_port, "/ami/v1/dialogs")
        dialogs_text = raw or ""
        run.check(
            "node_a_dialogs_has_c1",
            status == 200
            and isinstance(dialogs, list)
            and len(dialogs) >= 1
            and CALLED_NUMBER in dialogs_text,
            f"status={status} dialogs={len(dialogs) if isinstance(dialogs, list) else 'n/a'} "
            f"contains_called={CALLED_NUMBER in dialogs_text}",
        )
        status, owner_payload, raw = session_owner(node_b.http_port, call_c1.call_id)
        owner_node = (
            ((owner_payload or {}).get("data") or {}).get("node")
            if isinstance(owner_payload, dict)
            else None
        )
        run.check(
            "node_b_session_owner_is_node_a",
            status == 200 and owner_node == node_a.expected_node_id,
            f"status={status} node={owner_node} expected={node_a.expected_node_id}",
        )
        snap_holder: dict = {}

        def snapshot_visible():
            st, payload, raw_snap = get_json(
                node_b.http_port, f"/ami/v1/cluster/dialog_snapshots/{call_c1.call_id}"
            )
            if st == 200 and isinstance(payload, dict):
                snap = payload.get("data") or {}
                # A publisher tick may land between session registration and the
                # answer-primed session snapshot, persisting a metadata-only row
                # (`media_path=unknown`, no dialogs) with the same call_id.  Wait
                # for the populated row rather than returning the first match.
                if (
                    snap.get("call_id") == call_c1.call_id
                    and snap.get("media_path") == "anchored"
                    and len(snap.get("dialogs") or []) >= 1
                ):
                    snap_holder["snap"] = snap
                    return True
                snap_holder["snap"] = snap
                snap_holder["last"] = (st, raw_snap[:200])
                return False
            snap_holder["last"] = (st, raw_snap[:200])
            return False

        visible = wait_until(snapshot_visible, timeout=args.timeout)
        snap = snap_holder.get("snap") or {}
        run.check(
            "node_b_dialog_snapshot_from_node_a",
            bool(visible)
            and snap.get("node_id") == node_a.expected_node_id
            and snap.get("media_path") == "anchored"
            and isinstance(snap.get("dialogs"), list)
            and len(snap.get("dialogs") or []) >= 1,
            f"visible={bool(visible)} node_id={snap.get('node_id')} "
            f"media_path={snap.get('media_path')} dialogs={len(snap.get('dialogs') or [])} "
            f"last={snap_holder.get('last')}",
        )
        # Node-local views on the non-owner must not claim node A's call.
        status_b, dialogs_b, raw_b = get_json(node_b.http_port, "/ami/v1/dialogs")
        run.check(
            "node_b_dialogs_local_only",
            status_b == 200
            and isinstance(dialogs_b, list)
            and CALLED_NUMBER not in (raw_b or ""),
            f"status={status_b} count={len(dialogs_b) if isinstance(dialogs_b, list) else 'n/a'}",
        )
        run.check(
            "node_b_list_calls_local_only",
            call_c1.call_id not in list_call_ids(node_b.http_port),
            f"list_calls={list_call_ids(node_b.http_port)}",
        )

        # 7. End c1 cleanly; registry row + snapshot cleaned from shared stores.
        log("ending call c1 via webhook hangup")
        c1_result = end_call(call_c1)
        final_calls.append(c1_result)
        run.check(
            "c1_hangup_event",
            "call_hangup" in c1_result["sse_events"],
            f"events={c1_result['sse_events']} sipp_exit={c1_result['sipp_exit']} "
            f"error={c1_result['sse_error']}",
        )

        def c1_unregistered():
            st, _payload, _raw = session_owner(node_b.http_port, call_c1.call_id)
            return st == 404

        run.check(
            "c1_registry_unregistered",
            bool(wait_until(c1_unregistered, timeout=args.timeout)),
            f"session_owner from {node_b.name} returns 404 after call end",
        )

        def c1_snapshot_gone():
            st, payload, _raw = get_json(
                node_b.http_port, f"/ami/v1/cluster/dialog_snapshots/{call_c1.call_id}"
            )
            if st == 404:
                return True
            if st == 200 and isinstance(payload, dict):
                snap_data = payload.get("data") or {}
                if snap_data.get("expires_at_ms") and snap_data["expires_at_ms"] <= int(time.time() * 1000):
                    return False
            return False

        run.check(
            "c1_snapshot_cleaned",
            bool(wait_until(c1_snapshot_gone, timeout=args.timeout)),
            "dialog snapshot removed after call end",
        )

        # 8. Rolling restart of node A (graceful drain+stop, then restart).
        log(f"rolling restart: graceful stop of {node_a.name}")
        drain = node_a.graceful_stop(drain_timeout=args.drain_timeout)
        node_events[node_a.name]["graceful_stop"] = drain
        run.check(
            "node_a_graceful_stop",
            drain.get("exit_code") == 0 and not drain.get("timed_out"),
            f"method={drain.get('method')} exit={drain.get('exit_code')} "
            f"elapsed={drain.get('elapsed_secs')}s",
        )
        ok_b, _body_b, detail_b = node_b.health(timeout=10)
        run.check(
            "survivor_healthy_while_node_a_down",
            ok_b,
            detail_b,
        )
        log(f"placing call c2 on survivor {node_b.name}")
        call_c2 = place_call(node_b, "c2")
        if not wait_call_answered(run, call_c2):
            raise RuntimeError(
                f"call c2 did not answer on survivor; log tail:\n{node_b.log_tail(30)}"
            )
        status, owner_payload, _raw = session_owner(node_b.http_port, call_c2.call_id)
        owner_c2 = (
            ((owner_payload or {}).get("data") or {}).get("node")
            if isinstance(owner_payload, dict)
            else None
        )
        run.check(
            "survivor_serves_call_while_peer_down",
            wait_for_event(call_c2, "call_answered")
            and call_c2.call_id in list_call_ids(node_b.http_port)
            and status == 200
            and owner_c2 == node_b.expected_node_id,
            f"events={call_c2.event_names()} owner={owner_c2} "
            f"expected={node_b.expected_node_id}",
        )
        c2_result = end_call(call_c2)
        final_calls.append(c2_result)
        run.check(
            "c2_ended_cleanly",
            "call_hangup" in c2_result["sse_events"]
            and bool(
                wait_until(
                    lambda: session_owner(node_b.http_port, call_c2.call_id)[0] == 404,
                    timeout=args.timeout,
                )
            ),
            f"events={c2_result['sse_events']}",
        )
        log(f"restarting {node_a.name}")
        log_path = node_a.start()
        ok_a2, _body_a2, detail_a2 = node_a.health(timeout=45)
        node_events[node_a.name]["restart_after_roll"] = {
            "log": str(log_path),
            "healthy": ok_a2,
        }
        run.check(
            "node_a_restarted_healthy",
            ok_a2
            and bool(wait_until(lambda: node_b.health(timeout=3)[0], timeout=args.timeout)),
            detail_a2 if ok_a2 else f"{detail_a2}; log tail:\n{node_a.log_tail(30)}",
        )

        # 9. Failure case: active call on node A, kill -9 (abrupt), survivor
        #    keeps serving, dead node's registry row + snapshot get reclaimed.
        log(f"placing call c3 on {node_a.name} before abrupt kill")
        call_c3 = place_call(node_a, "c3")
        if not wait_call_answered(run, call_c3):
            raise RuntimeError(
                f"call c3 did not answer; log tail:\n{node_a.log_tail(30)}"
            )
        status, owner_payload, _raw = session_owner(node_b.http_port, call_c3.call_id)
        owner_c3_before = (
            ((owner_payload or {}).get("data") or {}).get("node")
            if isinstance(owner_payload, dict)
            else None
        )
        run.check(
            "c3_visible_from_node_b_before_kill",
            status == 200 and owner_c3_before == node_a.expected_node_id,
            f"status={status} owner={owner_c3_before}",
        )
        log(f"abrupt kill of {node_a.name}")
        kill = node_a.kill_abrupt()
        node_events[node_a.name]["abrupt_kill"] = kill
        run.check(
            "node_a_abrupt_killed",
            kill.get("exit_code") is not None and not kill.get("timed_out"),
            f"method={kill.get('method')} exit={kill.get('exit_code')} "
            f"elapsed={kill.get('elapsed_secs')}s",
        )
        run.check(
            "survivor_healthy_after_peer_kill",
            node_b.health(timeout=10)[0],
            node_b.health(timeout=5)[2],
        )
        status, owner_payload, _raw = session_owner(node_b.http_port, call_c3.call_id)
        owner_c3_stale = (
            ((owner_payload or {}).get("data") or {}).get("node")
            if isinstance(owner_payload, dict)
            else None
        )
        run.check(
            "c3_registry_stale_row_until_sweep",
            status == 200 and owner_c3_stale == node_a.expected_node_id,
            f"status={status} node={owner_c3_stale} (expected residual row before SWEA sweep)",
        )
        log(f"placing call c4 on survivor {node_b.name}")
        call_c4 = place_call(node_b, "c4")
        if not wait_call_answered(run, call_c4):
            raise RuntimeError(
                f"call c4 did not answer on survivor; log tail:\n{node_b.log_tail(30)}"
            )
        run.check(
            "survivor_serves_new_call_after_kill",
            wait_for_event(call_c4, "call_answered")
            and call_c4.call_id in list_call_ids(node_b.http_port),
            f"events={call_c4.event_names()}",
        )
        c4_result = end_call(call_c4)
        final_calls.append(c4_result)
        run.check(
            "c4_ended_cleanly",
            "call_hangup" in c4_result["sse_events"]
            and bool(
                wait_until(
                    lambda: session_owner(node_b.http_port, call_c4.call_id)[0] == 404,
                    timeout=args.timeout,
                )
            ),
            f"events={c4_result['sse_events']}",
        )
        # The killed node's call never unregisters: SWEA sweeper (60s tick,
        # ttl=5s) must reclaim it, otherwise it would be an immortal ghost.
        log(
            f"waiting up to {args.ghost_cleanup_timeout:.0f}s for SWEA sweeper "
            f"to reclaim {call_c3.call_id}"
        )

        def c3_registry_reclaimed():
            st, _payload, _raw = session_owner(node_b.http_port, call_c3.call_id)
            return st == 404

        run.check(
            "c3_ghost_registry_reclaimed",
            bool(wait_until(c3_registry_reclaimed, timeout=args.ghost_cleanup_timeout, interval=1.0)),
            f"session_owner({call_c3.call_id}) from {node_b.name} -> 404 after sweeper",
        )

        def c3_snapshot_reclaimed():
            st, _payload, _raw = get_json(
                node_b.http_port, f"/ami/v1/cluster/dialog_snapshots/{call_c3.call_id}"
            )
            return st == 404

        run.check(
            "c3_snapshot_expired_reclaimed",
            bool(wait_until(c3_snapshot_reclaimed, timeout=args.timeout + 10, interval=0.5)),
            f"dialog snapshot for {call_c3.call_id} reclaimed after TTL + sweeper tick",
        )
        # Restart the victim: cluster membership works again.
        log(f"restarting {node_a.name} after abrupt kill")
        log_path = node_a.start()
        ok_a3, _body_a3, detail_a3 = node_a.health(timeout=45)
        node_events[node_a.name]["restart_after_kill"] = {
            "log": str(log_path),
            "healthy": ok_a3,
        }
        run.check(
            "victim_restarted_healthy",
            ok_a3,
            detail_a3 if ok_a3 else f"{detail_a3}; log tail:\n{node_a.log_tail(30)}",
        )
        # The killed call's webhook request is abandoned by the dead process;
        # release the holder so the hook thread can exit cleanly.
        call_c3.holder.release.set()
        if call_c3.thread:
            call_c3.thread.join(timeout=5)
        call_c3.sipp.stop()
        active_calls.remove(call_c3)
        final_calls.append(
            {
                "call_id": call_c3.call_id,
                "tag": call_c3.tag,
                "node": node_a.name,
                "node_index": node_a.index,
                "sse_status": call_c3.sse_status,
                "sse_events": call_c3.event_names(),
                "sse_error": call_c3.sse_error,
                "killed": True,
            }
        )

    except Exception as exc:  # noqa: BLE001 - report, never crash before cleanup
        fatal_error = f"{type(exc).__name__}: {exc}"
        run.check("run_completed", False, fatal_error)
        if nodes:
            for node in nodes:
                if node.proc and node.proc.poll() is None:
                    log(f"--- {node.name} log tail ---\n{node.log_tail(25)}")
    finally:
        # Release any still-held webhooks, stop calls/UAS, stop nodes, cleanup.
        hook.release_all()
        for call in list(active_calls):
            if call.thread:
                call.thread.join(timeout=3)
            call.sipp.stop()
        if not args.keep:
            for node in nodes:
                node.ensure_stopped()
        if args.session_backend == "redis" and services.redis_url:
            redis_delete_prefix(services.redis_url, redis_prefix)
        services.cleanup(args.keep)
        hook.stop()

    if fatal_error is None:
        run.check("run_completed", True, "all stages finished")
    passed = bool(run.assertions) and all(item["passed"] for item in run.assertions)
    report = {
        "tool": "cluster_multinode_smoke",
        "started_at": run.started_at,
        "duration_secs": round(time.time() - started_wall, 2),
        "passed": passed,
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "rustpbx_bin": str(binary),
            "nodes": args.nodes,
            "session_backend": args.session_backend,
            "postgres": mask_url(services.postgres_url or ""),
            "postgres_source": services.postgres_source,
            "redis": mask_url(services.redis_url or ""),
            "redis_source": services.redis_source,
            "sipp_mode": sipp_mode,
            "sipp_binary": sipp.get("bin"),
            "sipp_image": sipp.get("image"),
            "host_ip": host_ip,
        },
        "nodes": [
            {
                "name": node.name,
                "http_port": node.http_port,
                "sip_port": node.sip_port,
                "rtp_range": [node.rtp_base, node.rtp_base + 39],
                "expected_node_id": node.expected_node_id,
                "config": str(node.config_path),
                "logs": [str(path) for path in node.log_paths],
            }
            for node in nodes
        ],
        "assertions": run.assertions,
        "calls": final_calls,
        "node_events": node_events,
        "artifacts": {
            "workdir": str(run.workdir),
            "report": str(run.report_path),
        },
    }
    run.report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
    log(f"report: {run.report_path}")
    log("CLUSTER SMOKE OK" if passed else "CLUSTER SMOKE FAILED")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
