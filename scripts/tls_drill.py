#!/usr/bin/env python3
"""TLS / HTTPS / WSS / SIP-over-TLS acceptance drill for rustpbx.

Runs on the host (Python 3 + Docker CLI + openssl).  Generates a throwaway
CA and server certificate, boots a rustpbx container with HTTPS, SIP TLS and
SIP-over-WebSocket enabled, and verifies:

- `check-config` accepts the TLS configuration
- HTTPS health works with full certificate + hostname verification and fails
  against the untrusted self-signed chain
- Console login over HTTPS sets Secure cookies and the CSRF-protected API works
- WSS `/ws` upgrade (subprotocol `sip`) with a real SIP REGISTER over the
  WebSocket (Digest challenge + authenticated 200)
- SIP over TLS (`tls_port`) REGISTER with Digest challenge + authenticated 200
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import http.client
import json
import os
import re
import secrets
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import time
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
USER = "alice"
PASSWORD = "123456"
ADMIN_USER = "admin"
ADMIN_PASSWORD = "TlsDrillAdmin123!"


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def run(cmd: list[str], *, check: bool = True, timeout: float = 120.0, **kwargs):
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, **kwargs)
    if check and result.returncode != 0:
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(cmd)}\n"
            f"stdout: {result.stdout[-1500:]}\nstderr: {result.stderr[-1500:]}"
        )
    return result


def docker(*args: str, timeout: float = 120.0, **kwargs):
    return run(["docker", *args], timeout=timeout, **kwargs)


def wait_until(predicate, timeout: float, interval: float = 0.5) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            if predicate():
                return True
        except Exception:
            pass
        time.sleep(interval)
    return False


def md5_hex(value: str) -> str:
    return hashlib.md5(value.encode("utf-8")).hexdigest()


def parse_digest_challenge(value: str) -> dict[str, str]:
    value = value.strip()
    if value.lower().startswith("digest "):
        value = value[7:]
    params: dict[str, str] = {}
    for match in re.finditer(r'(\w+)\s*=\s*(?:"([^"]*)"|([^,\s]+))', value):
        params[match.group(1).lower()] = match.group(2) if match.group(2) is not None else match.group(3)
    return params


def digest_authorization(
    username: str,
    password: str,
    realm: str,
    nonce: str,
    uri: str,
    method: str,
    qop: str | None = None,
    nc: str = "00000001",
    cnonce: str = "tlsdrillcnonce",
) -> str:
    ha1 = md5_hex(f"{username}:{realm}:{password}")
    ha2 = md5_hex(f"{method}:{uri}")
    if qop:
        response = md5_hex(f"{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}")
    else:
        response = md5_hex(f"{ha1}:{nonce}:{ha2}")
    parts = [
        f'username="{username}"',
        f'realm="{realm}"',
        f'uri="{uri}"',
        f'nonce="{nonce}"',
        f'response="{response}"',
        "algorithm=MD5",
    ]
    if qop:
        parts.extend([f"qop={qop}", f"nc={nc}", f'cnonce="{cnonce}"'])
    return "Digest " + ",".join(parts)


def recv_exact(sock, size: int) -> bytes:
    chunks = []
    remaining = size
    while remaining > 0:
        data = sock.recv(remaining)
        if not data:
            raise ConnectionError("socket closed while reading")
        chunks.append(data)
        remaining -= len(data)
    return b"".join(chunks)


def read_sip_messages(sock, timeout: float = 5.0) -> list[tuple[int, list[tuple[str, str]], str]]:
    """Read SIP responses from a stream socket until timeout or one complete message."""
    sock.settimeout(timeout)
    buffer = b""
    try:
        while True:
            chunk = sock.recv(8192)
            if not chunk:
                break
            buffer += chunk
            if b"\r\n\r\n" in buffer:
                head, rest = buffer.split(b"\r\n\r\n", 1)
                headers_blob = head.decode("utf-8", errors="replace")
                headers = []
                for line in headers_blob.split("\r\n")[1:]:
                    if ":" in line:
                        k, v = line.split(":", 1)
                        headers.append((k.strip().lower(), v.strip()))
                content_length = 0
                for k, v in headers:
                    if k == "content-length":
                        try:
                            content_length = int(v)
                        except ValueError:
                            content_length = 0
                if len(rest) >= content_length:
                    body = rest[:content_length].decode("utf-8", errors="replace")
                    status_line = headers_blob.split("\r\n")[0]
                    status = int(status_line.split()[1]) if len(status_line.split()) > 1 else 0
                    return [(status, headers, body)]
    except socket.timeout:
        pass
    return []


def ws_send_text(sock, text: str) -> None:
    payload = text.encode("utf-8")
    mask = os.urandom(4)
    header = bytearray([0x81])
    length = len(payload)
    if length < 126:
        header.append(0x80 | length)
    elif length < 65536:
        header.append(0x80 | 126)
        header += struct.pack("!H", length)
    else:
        header.append(0x80 | 127)
        header += struct.pack("!Q", length)
    masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    sock.sendall(bytes(header) + mask + masked)


def ws_send_pong(sock, payload: bytes) -> None:
    mask = os.urandom(4)
    masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    sock.sendall(bytes([0x8A, 0x80 | len(payload)]) + mask + masked)


def ws_recv_text(sock, timeout: float = 5.0) -> str | None:
    sock.settimeout(timeout)
    assembled = b""
    try:
        while True:
            b1, b2 = recv_exact(sock, 2)
            opcode = b1 & 0x0F
            masked = bool(b2 & 0x80)
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", recv_exact(sock, 2))[0]
            elif length == 127:
                length = struct.unpack("!Q", recv_exact(sock, 8))[0]
            mask = recv_exact(sock, 4) if masked else None
            data = recv_exact(sock, length)
            if mask:
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            if opcode == 0x9:
                ws_send_pong(sock, data)
                continue
            if opcode == 0x8:
                return None
            if opcode in (0x0, 0x1, 0x2):
                assembled += data
                if b1 & 0x80:
                    return assembled.decode("utf-8", errors="replace")
    except (socket.timeout, ConnectionError):
        return None if not assembled else assembled.decode("utf-8", errors="replace")


def build_register(
    *,
    transport: str,
    local_ip: str,
    local_port: int,
    request_uri: str,
    contact: str,
    call_id: str,
    cseq: int,
    from_tag: str,
    auth: str | None,
    branch: str,
) -> str:
    lines = [
        f"REGISTER {request_uri} SIP/2.0",
        f"Via: SIP/2.0/{transport} {local_ip}:{local_port};branch={branch}",
        f"From: <sip:{USER}@127.0.0.1>;tag={from_tag}",
        f"To: <sip:{USER}@127.0.0.1>",
        f"Call-ID: {call_id}",
        f"CSeq: {cseq} REGISTER",
        f"Contact: <{contact}>",
        "Max-Forwards: 70",
        "Expires: 60",
        "Content-Length: 0",
    ]
    if auth:
        lines.insert(8, f"Authorization: {auth}")
    return "\r\n".join(lines) + "\r\n\r\n"


class Drill:
    def __init__(self, args: argparse.Namespace) -> None:
        stamp = time.strftime("%Y%m%d-%H%M%S")
        self.stamp = stamp
        self.args = args
        self.workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "tls-drill" / f"run-{stamp}"
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.report_path = Path(args.report).resolve() if args.report else self.workdir / "report.json"
        self.container = f"rustpbx-tls-drill-{stamp}"
        self.http_port = pick_free_port()
        self.https_port = pick_free_port()
        self.tls_port = pick_free_port()
        self.udp_port = pick_free_port()
        self.assertions: list[dict] = []
        self.artifacts: dict[str, str] = {}
        self.host_mode = bool(getattr(args, "host", False))
        self.proc: subprocess.Popen | None = None

    def check(self, name: str, passed: bool, detail: str = "") -> bool:
        self.assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")
        return passed

    def cleanup(self) -> None:
        if self.host_mode:
            if self.proc is not None and self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
            return
        if not self.args.keep:
            docker("rm", "-f", self.container, check=False, timeout=30)

    def run_check_config(self, bin_dir: Path, config_path: Path):
        if self.host_mode:
            return run(
                [str(bin_dir / "rustpbx"), "--conf", str(config_path), "check-config"],
                check=False,
                timeout=60,
                cwd=self.workdir,
            )
        return docker(
            "run", "--rm",
            "-v", f"{self.workdir.as_posix()}:/work",
            "-v", f"{bin_dir.resolve().as_posix()}:/pkg:ro",
            "-w", "/work",
            self.args.image,
            "/pkg/rustpbx", "--conf", "/work/config.toml", "check-config",
            check=False, timeout=60,
        )

    def start_server(self, bin_dir: Path) -> None:
        if self.host_mode:
            handle = open(self.workdir / "stdout.log", "wb")
            self.proc = subprocess.Popen(
                [str(bin_dir / "rustpbx"), "--conf", str(self.workdir / "config.toml")],
                cwd=self.workdir,
                stdout=handle,
                stderr=subprocess.STDOUT,
            )
            handle.close()
            return
        docker(
            "run", "-d", "--name", self.container,
            "-v", f"{bin_dir.resolve().as_posix()}:/pkg:ro",
            "-v", f"{self.workdir.as_posix()}:/work",
            "-w", "/work",
            "-p", f"127.0.0.1:{self.http_port}:{self.http_port}",
            "-p", f"127.0.0.1:{self.https_port}:{self.https_port}",
            "-p", f"127.0.0.1:{self.tls_port}:{self.tls_port}",
            self.args.image,
            "/pkg/rustpbx", "--conf", "/work/config.toml",
            timeout=60,
        )

    def fetch_logs(self, tail: int | None = None):
        if self.host_mode:
            text = (self.workdir / "stdout.log").read_text(encoding="utf-8", errors="replace")
            lines = text.splitlines()
            return type("Logs", (), {"stdout": "\n".join(lines[-tail:]) if tail else text, "stderr": ""})()
        args = ["logs"]
        if tail is not None:
            args += ["--tail", str(tail)]
        return docker(*args, self.container, check=False, timeout=30)

    def generate_certs(self, cert_dir: Path) -> tuple[Path, Path]:
        cert_dir.mkdir(parents=True, exist_ok=True)
        ca_key = cert_dir / "ca.key"
        ca_pem = cert_dir / "ca.pem"
        server_key = cert_dir / "server.key"
        server_csr = cert_dir / "server.csr"
        server_pem = cert_dir / "server.pem"
        fullchain = cert_dir / "fullchain.pem"
        ext = cert_dir / "server.ext"
        run(
            [
                "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                "-keyout", str(ca_key), "-out", str(ca_pem), "-days", "2",
                "-subj", "/CN=RustPBX Drill CA",
                "-addext", "basicConstraints=critical,CA:TRUE",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign",
            ],
            timeout=60,
        )
        run(
            [
                "openssl", "req", "-newkey", "rsa:2048", "-nodes",
                "-keyout", str(server_key), "-out", str(server_csr),
                "-subj", "/CN=localhost",
            ],
            timeout=60,
        )
        ext.write_text(
            "basicConstraints=critical,CA:FALSE\n"
            "keyUsage=critical,digitalSignature,keyEncipherment\n"
            "extendedKeyUsage=serverAuth\n"
            "subjectAltName=DNS:localhost,IP:127.0.0.1\n",
            encoding="utf-8",
        )
        run(
            [
                "openssl", "x509", "-req", "-in", str(server_csr),
                "-CA", str(ca_pem), "-CAkey", str(ca_key), "-CAcreateserial",
                "-out", str(server_pem), "-days", "2", "-extfile", str(ext),
            ],
            timeout=60,
        )
        fullchain.write_text(server_pem.read_text() + ca_pem.read_text(), encoding="utf-8")
        return ca_pem, fullchain

    def render_config(self) -> str:
        return f'''http_addr = "0.0.0.0:{self.http_port}"
https_addr = "0.0.0.0:{self.https_port}"
ssl_certificate = "certs/fullchain.pem"
ssl_private_key = "certs/server.key"
database_url = "sqlite://tls-drill.db?mode=rwc"
log_level = "info"
instance_id = "tls-drill"
rtp_start_port = 32100
rtp_end_port = 32119

[proxy]
addr = "0.0.0.0"
udp_port = {self.udp_port}
tls_port = {self.tls_port}
ssl_certificate = "certs/fullchain.pem"
ssl_private_key = "certs/server.key"
ws_handler = "/ws"
media_proxy = "none"
modules = ["auth", "registrar", "call"]

[[proxy.user_backends]]
type = "memory"
users = [
    {{ username = "{USER}", password = "{PASSWORD}" }},
]

[ami]
allows = ["127.0.0.1", "172.16.0.0/12", "10.0.0.0/8", "192.168.0.0/16"]

[console]
base_path = "/console"
api_prefix = "/api"
session_secret = "tls-drill-console-secret-0123456789"
bootstrap_admin_username = "{ADMIN_USER}"
bootstrap_admin_password = "{ADMIN_PASSWORD}"

[rwi]
'''

    def verified_context(self, ca_pem: Path) -> ssl.SSLContext:
        ctx = ssl.create_default_context(cafile=str(ca_pem))
        ctx.check_hostname = True
        ctx.verify_mode = ssl.CERT_REQUIRED
        return ctx

    def https_health(self, ctx: ssl.SSLContext) -> tuple[int, str]:
        conn = http.client.HTTPSConnection("127.0.0.1", self.https_port, context=ctx, timeout=5)
        conn.request("GET", "/ami/v1/health")
        resp = conn.getresponse()
        body = resp.read().decode("utf-8", errors="replace")
        conn.close()
        return resp.status, body

    def run(self) -> int:
        env = {
            "hostname": socket.gethostname(),
            "platform": sys.platform,
            "python": sys.version.split()[0],
            "docker_server": "" if args.host else docker("version", "--format", "{{.Server.Version}}", check=False, timeout=30).stdout.strip(),
            "image": self.args.image,
            "workdir": str(self.workdir),
        }
        try:
            # Runtime assets next to the working directory.
            bin_dir = Path(self.args.bin_dir)
            for asset in ("templates", "locales", "static"):
                source = bin_dir / asset
                target = self.workdir / asset
                if source.is_dir() and not target.exists():
                    shutil.copytree(source, target)

            ca_pem, fullchain = self.generate_certs(self.workdir / "certs")
            self.check("certs_generated", ca_pem.exists() and fullchain.exists(), str(self.workdir / "certs"))

            config_path = self.workdir / "config.toml"
            config_path.write_text(self.render_config(), encoding="utf-8")

            check = self.run_check_config(bin_dir, config_path)
            (self.workdir / "check-config.log").write_text(check.stdout + check.stderr, encoding="utf-8", errors="replace")
            self.artifacts["check_config_log"] = str(self.workdir / "check-config.log")
            self.check("check_config_ok", check.returncode == 0, (check.stdout + check.stderr).strip()[-300:])

            log(f"starting rustpbx http={self.http_port} https={self.https_port} tls={self.tls_port}")
            self.start_server(bin_dir)
            ctx = self.verified_context(ca_pem)

            def https_ready() -> bool:
                try:
                    status, body = self.https_health(ctx)
                    return status == 200 and '"status"' in body
                except Exception:
                    return False

            if not wait_until(https_ready, timeout=self.args.timeout, interval=0.5):
                logs = self.fetch_logs(tail=40)
                raise RuntimeError(f"rustpbx HTTPS not ready\n{logs.stdout}\n{logs.stderr}")
            status, body = self.https_health(ctx)
            self.check("https_health_verified", status == 200 and '"status"' in body, f"status={status} body={body[:120]}")

            # Plain HTTP listener (if configured) still answers; documented as
            # an explicit config choice (production should bind loopback/firewall).
            try:
                conn = http.client.HTTPConnection("127.0.0.1", self.http_port, timeout=5)
                conn.request("GET", "/ami/v1/health")
                plain = conn.getresponse()
                self.check("http_health_responds", plain.status == 200, f"status={plain.status}")
                conn.close()
            except Exception as exc:
                self.check("http_health_responds", False, str(exc))

            # Untrusted self-signed chain must be rejected by default verification.
            try:
                untrusted = ssl.create_default_context()
                untrusted.check_hostname = True
                untrusted.verify_mode = ssl.CERT_REQUIRED
                conn = http.client.HTTPSConnection("127.0.0.1", self.https_port, context=untrusted, timeout=5)
                conn.request("GET", "/ami/v1/health")
                conn.getresponse().read()
                self.check("https_rejects_untrusted_chain", False, "handshake unexpectedly succeeded")
            except ssl.SSLCertVerificationError as exc:
                self.check("https_rejects_untrusted_chain", True, str(exc)[:160])
            except Exception as exc:
                self.check("https_rejects_untrusted_chain", True, f"rejected: {type(exc).__name__}: {exc}")

            # Console login over HTTPS: Secure cookies + CSRF-protected API.
            conn = http.client.HTTPSConnection("127.0.0.1", self.https_port, context=ctx, timeout=10)
            conn.request("GET", "/console/login")
            resp = conn.getresponse()
            resp.read()
            set_cookies = resp.headers.get_all("Set-Cookie") or []
            cookies: dict[str, str] = {}
            for raw in set_cookies:
                pair = raw.split(";", 1)[0]
                if "=" in pair:
                    k, v = pair.split("=", 1)
                    cookies[k.strip()] = v.strip()
            body = urllib.parse.urlencode({"identifier": ADMIN_USER, "password": ADMIN_PASSWORD}).encode("utf-8")
            conn.request(
                "POST", "/console/login", body=body,
                headers={"Content-Type": "application/x-www-form-urlencoded"},
            )
            resp = conn.getresponse()
            resp.read()
            login_cookies = resp.headers.get_all("Set-Cookie") or []
            for raw in login_cookies:
                pair = raw.split(";", 1)[0]
                if "=" in pair:
                    k, v = pair.split("=", 1)
                    cookies[k.strip()] = v.strip()
            session_raw = next((c for c in login_cookies if c.startswith("rustpbx_session=")), "")
            secure_cookie = "Secure" in session_raw and "HttpOnly" in session_raw and "SameSite=Lax" in session_raw
            self.check(
                "https_console_login_secure_cookie",
                resp.status in (200, 302, 303) and bool(session_raw) and secure_cookie,
                f"status={resp.status} session_cookie_flags_ok={secure_cookie} raw={session_raw[:120]}",
            )
            if "csrf_token" not in cookies:
                conn.request("GET", "/console/", headers={"Cookie": "; ".join(f"{k}={v}" for k, v in cookies.items())})
                extra = conn.getresponse()
                extra.read()
                for raw in extra.headers.get_all("Set-Cookie") or []:
                    pair = raw.split(";", 1)[0]
                    if "=" in pair:
                        k, v = pair.split("=", 1)
                        cookies[k.strip()] = v.strip()
            cookie_header = "; ".join(f"{k}={v}" for k, v in cookies.items())
            conn.request(
                "POST", "/api/extensions",
                body=json.dumps({"page": 1, "per_page": 10}).encode("utf-8"),
                headers={
                    "Content-Type": "application/json",
                    "Cookie": cookie_header,
                    "X-CSRF-Token": cookies.get("csrf_token", ""),
                },
            )
            resp = conn.getresponse()
            api_body = resp.read().decode("utf-8", errors="replace")
            self.check(
                "https_console_api_with_csrf",
                resp.status == 200,
                f"status={resp.status} body={api_body[:140]}",
            )
            conn.close()

            # SIP over TLS: REGISTER -> 401 Digest -> authenticated REGISTER -> 200.
            tls_ok, tls_detail = self.sip_register_tls(ctx)
            self.check("sip_tls_register_authenticated", tls_ok, tls_detail)

            # SIP over WebSocket (WSS): upgrade + REGISTER -> 401 -> 200.
            wss_ok, wss_detail = self.sip_register_wss(ctx)
            self.check("wss_sip_register_authenticated", wss_ok, wss_detail)

            logs = self.fetch_logs()
            log_path = self.workdir / "node.log"
            log_path.write_text(logs.stdout + logs.stderr, encoding="utf-8", errors="replace")
            self.artifacts["node_log"] = str(log_path)
            self.artifacts["config"] = str(config_path)
        except Exception as exc:  # noqa: BLE001
            self.check("drill_completed", False, str(exc)[:800])
            try:
                logs = self.fetch_logs(tail=80)
                (self.workdir / "node.log").write_text(logs.stdout + logs.stderr, encoding="utf-8", errors="replace")
            except Exception:
                pass
        finally:
            self.cleanup()

        failures = [a["name"] for a in self.assertions if not a["passed"]]
        passed = not failures
        report = {
            "tool": "tls_drill",
            "passed": passed,
            "stamp": self.stamp,
            "environment": env,
            "assertions": self.assertions,
            "failures": failures,
            "artifacts": self.artifacts,
        }
        self.report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
        log(f"report: {self.report_path}")
        log("TLS DRILL PASSED" if passed else "TLS DRILL FAILED")
        return 0 if passed else 1

    def sip_register_tls(self, ctx: ssl.SSLContext) -> tuple[bool, str]:
        local_port = pick_free_port()
        request_uri = f"sip:127.0.0.1:{self.tls_port}"
        call_id = f"tls-drill-{self.stamp}@127.0.0.1"
        from_tag = "tlsdrill1"
        contact = f"sip:{USER}@127.0.0.1:{self.tls_port};transport=tls"
        try:
            raw = socket.create_connection(("127.0.0.1", self.tls_port), timeout=5)
            sock = ctx.wrap_socket(raw, server_hostname="127.0.0.1")
            msg = build_register(
                transport="TLS", local_ip="127.0.0.1", local_port=local_port,
                request_uri=request_uri, contact=contact, call_id=call_id,
                cseq=1, from_tag=from_tag, auth=None,
                branch=f"z9hG4bK-tls-{secrets.token_hex(4)}",
            )
            sock.sendall(msg.encode("utf-8"))
            responses = read_sip_messages(sock, timeout=5.0)
            if not responses:
                return False, "no response to initial REGISTER over TLS"
            status, headers, _ = responses[0]
            www = ""
            for k, v in headers:
                if k == "www-authenticate":
                    www = v
            if status != 401 or not www:
                return False, f"expected 401 Digest challenge, got status={status} www={www[:80]}"
            digest = parse_digest_challenge(www)
            auth = digest_authorization(
                USER, PASSWORD, digest.get("realm", "127.0.0.1"), digest.get("nonce", ""),
                request_uri, "REGISTER", digest.get("qop"),
            )
            msg2 = build_register(
                transport="TLS", local_ip="127.0.0.1", local_port=local_port,
                request_uri=request_uri, contact=contact, call_id=call_id,
                cseq=2, from_tag=from_tag, auth=auth,
                branch=f"z9hG4bK-tls-{secrets.token_hex(4)}",
            )
            sock.sendall(msg2.encode("utf-8"))
            responses2 = read_sip_messages(sock, timeout=5.0)
            sock.close()
            if not responses2:
                return False, "no response to authenticated REGISTER over TLS"
            status2, headers2, _ = responses2[0]
            expires = next((v for k, v in headers2 if k == "expires"), "")
            return status2 == 200, f"challenge=401 authenticated={status2} expires={expires}"
        except Exception as exc:
            return False, f"{type(exc).__name__}: {exc}"

    def sip_register_wss(self, ctx: ssl.SSLContext) -> tuple[bool, str]:
        request_uri = f"sip:127.0.0.1:{self.https_port}"
        call_id = f"wss-drill-{self.stamp}@127.0.0.1"
        from_tag = "wssdrill1"
        contact = f"sip:{USER}@127.0.0.1:{self.https_port};transport=ws"
        try:
            raw = socket.create_connection(("127.0.0.1", self.https_port), timeout=5)
            sock = ctx.wrap_socket(raw, server_hostname="127.0.0.1")
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            handshake = (
                "GET /ws HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{self.https_port}\r\n"
                "Upgrade: websocket\r\n"
                "Connection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                "Sec-WebSocket-Version: 13\r\n"
                "Sec-WebSocket-Protocol: sip\r\n"
                "\r\n"
            )
            sock.sendall(handshake.encode("ascii"))
            sock.settimeout(5.0)
            buf = b""
            while b"\r\n\r\n" not in buf:
                chunk = sock.recv(4096)
                if not chunk:
                    break
                buf += chunk
            head = buf.split(b"\r\n\r\n", 1)[0].decode("utf-8", errors="replace")
            if not head.startswith("HTTP/1.1 101"):
                return False, f"WS upgrade failed: {head.splitlines()[:1]}"

            def send_register(cseq: int, auth: str | None) -> None:
                msg = build_register(
                    transport="WSS", local_ip="127.0.0.1", local_port=self.https_port,
                    request_uri=request_uri, contact=contact, call_id=call_id,
                    cseq=cseq, from_tag=from_tag, auth=auth,
                    branch=f"z9hG4bK-wss-{secrets.token_hex(4)}",
                )
                ws_send_text(sock, msg)

            def read_sip_reply() -> tuple[int, list[tuple[str, str]]] | None:
                deadline = time.time() + 5.0
                while time.time() < deadline:
                    text = ws_recv_text(sock, timeout=max(0.5, deadline - time.time()))
                    if text is None:
                        continue
                    if "SIP/2.0" not in text:
                        continue
                    lines = text.split("\r\n")
                    status = 0
                    parts = lines[0].split()
                    if len(parts) > 1 and parts[1].isdigit():
                        status = int(parts[1])
                    headers = []
                    for line in lines[1:]:
                        if ":" in line:
                            k, v = line.split(":", 1)
                            headers.append((k.strip().lower(), v.strip()))
                    return status, headers
                return None

            send_register(1, None)
            first = read_sip_reply()
            if first is None:
                return False, "no response to REGISTER over WSS"
            status1, headers1 = first
            www = next((v for k, v in headers1 if k == "www-authenticate"), "")
            if status1 != 401 or not www:
                return False, f"expected 401 Digest challenge over WSS, got status={status1}"
            digest = parse_digest_challenge(www)
            auth = digest_authorization(
                USER, PASSWORD, digest.get("realm", "127.0.0.1"), digest.get("nonce", ""),
                request_uri, "REGISTER", digest.get("qop"),
            )
            send_register(2, auth)
            second = read_sip_reply()
            sock.close()
            if second is None:
                return False, "no response to authenticated REGISTER over WSS"
            status2, headers2 = second
            expires = next((v for k, v in headers2 if k == "expires"), "")
            return status2 == 200, f"upgrade=101 challenge=401 authenticated={status2} expires={expires}"
        except Exception as exc:
            return False, f"{type(exc).__name__}: {exc}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin-dir", required=True, help="host directory containing Linux rustpbx + runtime assets")
    parser.add_argument("--image", default="rustpbx-u24-test:local", help="container image compatible with the binary")
    parser.add_argument("--timeout", type=float, default=60.0, help="startup timeout seconds")
    parser.add_argument("--workdir", help="run directory (default target/tls-drill/run-<stamp>)")
    parser.add_argument("--report", help="report JSON path")
    parser.add_argument("--keep", action="store_true", help="keep container for debugging")
    parser.add_argument("--host", action="store_true", help="run the Linux binary directly on the host (no Docker)")
    args = parser.parse_args()
    if not (Path(args.bin_dir) / "rustpbx").exists():
        parser.error(f"no rustpbx binary in {args.bin_dir}")
    if shutil.which("openssl") is None:
        parser.error("openssl is required on PATH")
    return Drill(args).run()


if __name__ == "__main__":
    sys.exit(main())
