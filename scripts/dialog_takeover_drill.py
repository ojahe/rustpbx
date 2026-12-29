#!/usr/bin/env python3
"""Two-node dialog takeover drill with real SIP endpoints (failover Stage B/C).

Unlike `cluster_multinode_smoke.py` (which uses SIPp and covers lifecycle plus
ghost cleanup), this drill establishes a real two-leg SIP call through node A,
kills/drains node A, and verifies node B restores both dialogs, re-anchors
media with in-dialog re-INVITEs to both endpoints, takes ownership of the call
and cleanly ends it on a peer BYE.

The two endpoints are minimal stdlib UDP SIP UAs (Digest REGISTER/407 auth,
SDP offer/answer, in-dialog re-INVITE, BYE).  They use 127.0.0.2 / 127.0.0.3
so both legs have distinct addresses on Linux/container loopback.

Requires a `--features commerce` build for the `/ami/v1/cluster/*` endpoints.
By default the two nodes share a fresh SQLite database inside the workdir; pass
`--db postgres://...` to use PostgreSQL instead.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import random
import re
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PASSWORD = "123456"
USER_ALICE = "alice"
USER_BOB = "bob"


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def pick_tcp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def pick_udp_port(host: str = "127.0.0.1") -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind((host, 0))
        return sock.getsockname()[1]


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
    raise SystemExit("rustpbx binary not found; build it first or pass --bin <path>")


def http_get_json(port: int, path: str, timeout: float = 4.0):
    url = f"http://127.0.0.1:{port}{path}"
    try:
        with urllib.request.urlopen(url, timeout=timeout) as response:
            raw = response.read().decode("utf-8", errors="replace")
            try:
                return response.status, json.loads(raw), raw
            except json.JSONDecodeError:
                return response.status, None, raw
    except urllib.error.HTTPError as error:
        raw = error.read().decode("utf-8", errors="replace")
        try:
            return error.code, json.loads(raw), raw
        except json.JSONDecodeError:
            return error.code, None, raw
    except (urllib.error.URLError, OSError, TimeoutError) as error:
        return 0, None, str(error)


def wait_until(predicate, timeout: float, interval: float = 0.2) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if predicate():
            return True
        time.sleep(interval)
    return predicate()


# ── minimal SIP endpoint ───────────────────────────────────────────────────


def md5_hex(value: str) -> str:
    return hashlib.md5(value.encode("utf-8")).hexdigest()


def parse_message(data: bytes) -> tuple[str, list[tuple[str, str]], str]:
    text = data.decode("utf-8", errors="replace")
    head, sep, body = text.partition("\r\n\r\n")
    if not sep:
        head, sep, body = text.partition("\n\n")
    lines = head.splitlines()
    start = lines[0].strip() if lines else ""
    headers: list[tuple[str, str]] = []
    for line in lines[1:]:
        if not line.strip():
            continue
        if line[0] in " \t" and headers:
            headers[-1] = (headers[-1][0], headers[-1][1] + " " + line.strip())
        elif ":" in line:
            key, value = line.split(":", 1)
            headers.append((key.strip().lower(), value.strip()))
    return start, headers, body


def hget(headers: list[tuple[str, str]], name: str, default: str = "") -> str:
    name = name.lower()
    for key, value in headers:
        if key == name:
            return value
    return default


def hgetall(headers: list[tuple[str, str]], name: str) -> list[str]:
    name = name.lower()
    return [value for key, value in headers if key == name]


def parse_tag(header_value: str) -> str | None:
    match = re.search(r";\s*tag=([^;>\s]+)", header_value, re.I)
    return match.group(1) if match else None


def parse_uri(header_value: str) -> str | None:
    match = re.search(r"<([^>]+)>", header_value)
    if match:
        return match.group(1)
    value = header_value.strip()
    return value if value.startswith("sip:") else None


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
    cnonce: str = "drillcnonce",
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


def build_response(
    status: int,
    reason: str,
    req_headers: list[tuple[str, str]],
    extra_headers: list[tuple[str, str]],
    to_tag: str | None = None,
    body: str = "",
) -> str:
    lines = [f"SIP/2.0 {status} {reason}"]
    for via in hgetall(req_headers, "via"):
        lines.append(f"Via: {via}")
    lines.append(f"From: {hget(req_headers, 'from')}")
    to = hget(req_headers, "to")
    if to_tag and ";tag=" not in to.lower():
        to = f"{to};tag={to_tag}"
    lines.append(f"To: {to}")
    lines.append(f"Call-ID: {hget(req_headers, 'call-id')}")
    lines.append(f"CSeq: {hget(req_headers, 'cseq')}")
    for key, value in extra_headers:
        lines.append(f"{key}: {value}")
    if body:
        lines.append(f"Content-Length: {len(body.encode('utf-8'))}")
    else:
        lines.append("Content-Length: 0")
    return "\r\n".join(lines) + "\r\n\r\n" + body


class SipEndpoint(threading.Thread):
    def __init__(self, name: str, ip: str, password: str = PASSWORD) -> None:
        super().__init__(name=f"sip-{name}", daemon=True)
        self.endpoint_name = name
        self.ip = ip
        self.password = password
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind((ip, 0))
        self.port = self.sock.getsockname()[1]
        self.sock.settimeout(0.2)
        self.rtp_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.rtp_sock.bind((ip, 0))
        self.rtp_port = self.rtp_sock.getsockname()[1]
        self.lock = threading.Lock()
        self.cond = threading.Condition(self.lock)
        self.responses: list[dict] = []
        self.running = True
        self.local_seq = 0
        self.sdp_id = random.randint(1000, 9999)

    def sdp(self) -> str:
        self.sdp_id += 1
        return (
            "v=0\r\n"
            f"o=- {self.sdp_id} {self.sdp_id} IN IP4 {self.ip}\r\n"
            "s=rustpbx takeover drill\r\n"
            f"c=IN IP4 {self.ip}\r\n"
            "t=0 0\r\n"
            f"m=audio {self.rtp_port} RTP/AVP 0\r\n"
            "a=rtpmap:0 PCMU/8000\r\n"
            "a=sendrecv\r\n"
        )

    def next_branch(self) -> str:
        with self.lock:
            self.local_seq += 1
            return f"z9hG4bK-{self.endpoint_name}-{int(time.time() * 1000)}-{self.local_seq}"

    def send_raw(self, text: str, addr: tuple[str, int]) -> None:
        self.sock.sendto(text.encode("utf-8"), addr)

    def run(self) -> None:
        while self.running:
            try:
                data, addr = self.sock.recvfrom(65535)
            except socket.timeout:
                continue
            except OSError:
                break
            start, headers, body = parse_message(data)
            if start.startswith("SIP/2.0"):
                status = int(start.split()[1]) if len(start.split()) > 1 and start.split()[1].isdigit() else 0
                with self.cond:
                    self.responses.append(
                        {
                            "status": status,
                            "start": start,
                            "headers": headers,
                            "body": body,
                            "addr": addr,
                        }
                    )
                    self.cond.notify_all()
            else:
                method = start.split()[0].upper() if start else ""
                self.on_request(method, start, headers, body, addr)

    def on_request(self, method: str, start: str, headers, body: str, addr) -> None:
        raise NotImplementedError

    def wait_response(self, call_id: str, cseq_num: int, method: str, predicate, timeout: float):
        deadline = time.time() + timeout
        with self.cond:
            while time.time() < deadline:
                for index, response in enumerate(self.responses):
                    if hget(response["headers"], "call-id") != call_id:
                        continue
                    cseq = hget(response["headers"], "cseq").split()
                    if len(cseq) < 2 or cseq[0] != str(cseq_num) or cseq[1].upper() != method:
                        continue
                    if not predicate(response["status"]):
                        continue
                    return self.responses.pop(index)
                self.cond.wait(0.1)
        return None

    def wait_state(self, predicate, timeout: float) -> bool:
        deadline = time.time() + timeout
        with self.cond:
            while time.time() < deadline:
                if predicate():
                    return True
                self.cond.wait(0.1)
        return bool(predicate())

    def stop(self) -> None:
        self.running = False
        for sock in (self.sock, self.rtp_sock):
            try:
                sock.close()
            except OSError:
                pass


class AliceEndpoint(SipEndpoint):
    """Callee UAS: Digest REGISTER, INVITE + re-INVITE answerer, BYE."""

    def __init__(self, ip: str) -> None:
        super().__init__("alice", ip)
        self.dialogs: dict[str, dict] = {}
        self.invites = 0
        self.reinvites = 0
        self.byes = 0
        self.last_reinvite_source: tuple[str, int] | None = None
        self.local_counter = 0

    def _dialog_ok(self, headers, body: str, tag: str, cseq: str | None = None) -> str:
        extra = [
            ("Contact", f"<sip:alice@{self.ip}:{self.port};transport=UDP>"),
            ("Content-Type", "application/sdp"),
        ]
        raw_headers = list(headers)
        if cseq is not None:
            raw_headers = [(k, cseq if k == "cseq" else v) for k, v in raw_headers]
        return build_response(200, "OK", raw_headers, extra, to_tag=tag, body=self.sdp())

    def on_request(self, method: str, start: str, headers, body: str, addr) -> None:
        call_id = hget(headers, "call-id")
        cseq_parts = hget(headers, "cseq").split()
        if not call_id or len(cseq_parts) < 2:
            return
        try:
            cseq_num = int(cseq_parts[0])
        except ValueError:
            return
        if method == "INVITE":
            with self.cond:
                dialog = self.dialogs.get(call_id)
                if dialog is None:
                    self.local_counter += 1
                    tag = f"alice{self.local_counter}"
                    dialog = {"tag": tag, "last_cseq": cseq_num, "last_200": ""}
                    self.dialogs[call_id] = dialog
                    ringing = build_response(
                        180,
                        "Ringing",
                        headers,
                        [("Contact", f"<sip:alice@{self.ip}:{self.port};transport=UDP>")],
                        to_tag=tag,
                    )
                    ok = self._dialog_ok(headers, body, tag)
                    dialog["last_200"] = ok
                    self.invites += 1
                    self.cond.notify_all()
                    self.send_raw(ringing, addr)
                    self.send_raw(ok, addr)
                elif cseq_num == dialog["last_cseq"]:
                    self.send_raw(dialog["last_200"], addr)
                else:
                    ok = self._dialog_ok(headers, body, dialog["tag"])
                    dialog["last_cseq"] = cseq_num
                    dialog["last_200"] = ok
                    self.reinvites += 1
                    self.last_reinvite_source = addr
                    self.cond.notify_all()
                    self.send_raw(ok, addr)
        elif method == "BYE":
            with self.cond:
                self.byes += 1
                self.cond.notify_all()
            self.send_raw(build_response(200, "OK", headers, [], to_tag=None), addr)
        elif method == "ACK":
            return

    def register(self, node_ip: str, node_port: int, timeout: float = 8.0) -> bool:
        uri = f"sip:{node_ip}:{node_port}"
        aor = f"sip:alice@{node_ip}:{node_port}"
        contact = f"<sip:alice@{self.ip}:{self.port};transport=UDP>"
        call_id = f"reg-alice-{int(time.time() * 1000)}@{self.ip}"
        from_tag = f"alice-reg-{int(time.time() * 1000)}"

        def build_request(cseq: int, auth: str | None) -> str:
            headers = [
                ("Via", f"SIP/2.0/UDP {self.ip}:{self.port};branch={self.next_branch()}"),
                ("From", f"<{aor}>;tag={from_tag}"),
                ("To", f"<{aor}>"),
                ("Call-ID", call_id),
                ("CSeq", f"{cseq} REGISTER"),
                ("Contact", contact),
                ("Expires", "3600"),
                ("Max-Forwards", "70"),
            ]
            if auth:
                headers.append(("Authorization", auth))
            return build_response(0, "", headers, [], body="") if False else (
                "REGISTER " + uri + " SIP/2.0\r\n"
                + "\r\n".join(f"{k}: {v}" for k, v in headers)
                + "\r\nContent-Length: 0\r\n\r\n"
            )

        self.send_raw(build_request(1, None), (node_ip, node_port))
        challenge = self.wait_response(call_id, 1, "REGISTER", lambda s: s == 401, timeout)
        if challenge is None:
            return False
        digest = parse_digest_challenge(
            hget(challenge["headers"], "www-authenticate") or hget(challenge["headers"], "proxy-authenticate")
        )
        auth = digest_authorization(
            USER_ALICE, self.password, digest.get("realm", node_ip), digest.get("nonce", ""), uri, "REGISTER", digest.get("qop")
        )
        self.send_raw(build_request(2, auth), (node_ip, node_port))
        ok = self.wait_response(call_id, 2, "REGISTER", lambda s: s == 200, timeout)
        return ok is not None


class BobEndpoint(SipEndpoint):
    """Caller UAC: Digest INVITE, answers in-dialog re-INVITE, sends BYE."""

    def __init__(self, ip: str) -> None:
        super().__init__("bob", ip)
        self.call_id = ""
        self.from_tag = f"bob{random.randint(1000, 9999)}"
        self.to_uri = ""
        self.from_uri = ""
        self.remote_tag: str | None = None
        self.dialog_established = False
        self.reinvites = 0
        self.last_reinvite_source: tuple[str, int] | None = None
        self.last_reinvite_from: str | None = None
        self.last_reinvite_cseq = 0
        self.last_reinvite_200 = ""
        self.byes_received = 0
        self.bye_acked = False
        self.local_cseq = 0

    def _response_200(self, headers) -> str:
        extra = [
            ("Contact", f"<sip:bob@{self.ip}:{self.port};transport=UDP>"),
            ("Content-Type", "application/sdp"),
        ]
        return build_response(200, "OK", headers, extra, to_tag=None, body=self.sdp())

    def on_request(self, method: str, start: str, headers, body: str, addr) -> None:
        call_id = hget(headers, "call-id")
        if call_id != self.call_id:
            return
        cseq_parts = hget(headers, "cseq").split()
        try:
            cseq_num = int(cseq_parts[0]) if cseq_parts else 0
        except ValueError:
            cseq_num = 0
        if method == "INVITE":
            with self.cond:
                if cseq_num == self.last_reinvite_cseq and self.last_reinvite_200:
                    self.send_raw(self.last_reinvite_200, addr)
                    return
                ok = self._response_200(headers)
                self.last_reinvite_cseq = cseq_num
                self.last_reinvite_200 = ok
                self.last_reinvite_from = hget(headers, "from")
                self.last_reinvite_source = addr
                self.reinvites += 1
                self.cond.notify_all()
            self.send_raw(ok, addr)
        elif method == "BYE":
            with self.cond:
                self.byes_received += 1
                self.cond.notify_all()
            self.send_raw(build_response(200, "OK", headers, [], to_tag=None), addr)

    def dial(self, node_ip: str, node_port: int, timeout: float = 10.0) -> bool:
        self.to_uri = f"sip:alice@{node_ip}:{node_port}"
        self.from_uri = f"sip:bob@{node_ip}:{node_port}"
        self.call_id = f"takeover-drill-{int(time.time() * 1000)}@{self.ip}"

        def build_invite(cseq: int, auth: str | None, target: tuple[str, int]) -> None:
            headers = [
                ("Via", f"SIP/2.0/UDP {self.ip}:{self.port};branch={self.next_branch()}"),
                ("From", f"<{self.from_uri}>;tag={self.from_tag}"),
                ("To", f"<{self.to_uri}>"),
                ("Call-ID", self.call_id),
                ("CSeq", f"{cseq} INVITE"),
                ("Contact", f"<sip:bob@{self.ip}:{self.port};transport=UDP>"),
                ("Max-Forwards", "70"),
                ("Content-Type", "application/sdp"),
            ]
            if auth:
                headers.append(("Proxy-Authorization", auth))
            body = self.sdp()
            text = (
                f"INVITE {self.to_uri} SIP/2.0\r\n"
                + "\r\n".join(f"{k}: {v}" for k, v in headers)
                + f"\r\nContent-Length: {len(body.encode('utf-8'))}\r\n\r\n"
                + body
            )
            self.send_raw(text, target)

        target = (node_ip, node_port)
        self.local_cseq = 1
        build_invite(1, None, target)
        first = self.wait_response(self.call_id, 1, "INVITE", lambda s: s == 407 or s == 200 or s >= 300, timeout)
        if first is None:
            return False
        if first["status"] == 407:
            digest = parse_digest_challenge(
                hget(first["headers"], "proxy-authenticate") or hget(first["headers"], "www-authenticate")
            )
            auth = digest_authorization(
                USER_BOB, self.password, digest.get("realm", node_ip), digest.get("nonce", ""), self.to_uri, "INVITE", digest.get("qop")
            )
            self.local_cseq = 2
            target = first["addr"]
            build_invite(2, auth, target)
            final = self.wait_response(self.call_id, 2, "INVITE", lambda s: s == 200 or s >= 300, timeout)
        else:
            final = first
        if final is None or final["status"] != 200:
            return False
        self.target_addr = final["addr"]
        self.remote_tag = parse_tag(hget(final["headers"], "to"))
        contact_uri = parse_uri(hget(final["headers"], "contact")) or self.to_uri
        self.dialog_contact = contact_uri
        to_header = hget(final["headers"], "to")
        ack = build_ack(
            self.next_branch(),
            contact_uri,
            f"<{self.from_uri}>;tag={self.from_tag}",
            to_header,
            self.call_id,
            "2 ACK",
            self.ip,
            self.port,
        )
        self.send_raw(ack, self.target_addr)
        self.dialog_established = True
        return True

    def hangup(self, timeout: float = 8.0) -> bool:
        if not self.dialog_established or not self.remote_tag:
            return False
        self.local_cseq += 1
        target_uri = getattr(self, "reinvite_contact_uri", None) or self.dialog_contact or self.to_uri
        addr = self.last_reinvite_source or getattr(self, "target_addr", None)
        if addr is None:
            return False
        body = ""
        headers = [
            ("Via", f"SIP/2.0/UDP {self.ip}:{self.port};branch={self.next_branch()}"),
            ("From", f"<{self.from_uri}>;tag={self.from_tag}"),
            ("To", f"<{self.to_uri}>;tag={self.remote_tag}"),
            ("Call-ID", self.call_id),
            ("CSeq", f"{self.local_cseq} BYE"),
            ("Max-Forwards", "70"),
        ]
        text = (
            f"BYE {target_uri} SIP/2.0\r\n"
            + "\r\n".join(f"{k}: {v}" for k, v in headers)
            + "\r\nContent-Length: 0\r\n\r\n"
            + body
        )
        self.send_raw(text, addr)
        ok = self.wait_response(self.call_id, self.local_cseq, "BYE", lambda s: s == 200, timeout)
        self.bye_acked = ok is not None
        return self.bye_acked


def build_ack(branch: str, uri: str, from_header: str, to_header: str, call_id: str, cseq: str, ip: str, port: int) -> str:
    headers = [
        ("Via", f"SIP/2.0/UDP {ip}:{port};branch={branch}"),
        ("From", from_header),
        ("To", to_header),
        ("Call-ID", call_id),
        ("CSeq", cseq),
        ("Max-Forwards", "70"),
    ]
    return (
        f"ACK {uri} SIP/2.0\r\n"
        + "\r\n".join(f"{k}: {v}" for k, v in headers)
        + "\r\nContent-Length: 0\r\n\r\n"
    )


# ── cluster nodes ──────────────────────────────────────────────────────────


def render_node_config(
    *,
    node_index: int,
    http_port: int,
    sip_port: int,
    rtp_base: int,
    db_url: str,
    peers: list[dict],
    drain_timeout_secs: int,
) -> str:
    peer_blocks = []
    for peer in peers:
        peer_blocks.append(
            "[[cluster.peers]]\n"
            f'addr = "{peer["addr"]}"\n'
            f'sip_port = {peer["sip_port"]}\n'
            f'ami_port = {peer["http_port"]}\n'
        )
    return f'''http_addr = "127.0.0.1:{http_port}"
database_url = "{db_url}"
log_level = "info"
instance_id = "takeover-node-{chr(ord('a') + node_index)}"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 79}

[proxy]
addr = "127.0.0.1"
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
session_secret = "takeover-drill-console-secret-0123456789"

[rwi]

[graceful_shutdown]
drain_timeout_secs = {drain_timeout_secs}

[cluster]
session_registry_backend = "db"
session_registry_ttl_secs = 3
session_registry_heartbeat_secs = 1
session_max_age_secs = 120
dialog_snapshot_interval_secs = 1
dialog_snapshot_ttl_secs = 3
dialog_takeover_enabled = true
dialog_takeover_interval_secs = 1
dialog_takeover_timeout_secs = 10
{chr(10).join(peer_blocks)}'''


class ClusterNode:
    def __init__(self, name: str, index: int, binary: Path, workdir: Path, http_port: int, sip_port: int, rtp_base: int, db_url: str, peers: list[dict], drain_timeout_secs: int) -> None:
        self.name = name
        self.index = index
        self.binary = binary
        self.workdir = workdir / name
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.http_port = http_port
        self.sip_port = sip_port
        self.rtp_base = rtp_base
        self.node_id = f"127.0.0.1:{sip_port}"
        self.config_path = self.workdir / "rustpbx.toml"
        self.config_path.write_text(
            render_node_config(
                node_index=index,
                http_port=http_port,
                sip_port=sip_port,
                rtp_base=rtp_base,
                db_url=db_url,
                peers=peers,
                drain_timeout_secs=drain_timeout_secs,
            ),
            encoding="utf-8",
        )
        self.log_path = self.workdir / "node.log"
        self.proc: subprocess.Popen | None = None

    def health(self, timeout: float = 3.0) -> bool:
        status, _payload, _raw = http_get_json(self.http_port, "/ami/v1/health", timeout=timeout)
        return status == 200

    def start(self, health_timeout: float = 40.0) -> None:
        log_handle = open(self.log_path, "wb")
        self.proc = subprocess.Popen(
            [str(self.binary), "--conf", str(self.config_path)],
            cwd=self.workdir,
            stdout=log_handle,
            stderr=subprocess.STDOUT,
        )
        log_handle.close()
        if not wait_until(lambda: self.health(timeout=2.0), timeout=health_timeout, interval=0.3):
            raise RuntimeError(f"{self.name} did not become healthy; see {self.log_path}")

    def log_text(self) -> str:
        try:
            return self.log_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""

    def stop(self, sig: int) -> None:
        if self.proc is None or self.proc.poll() is not None:
            return
        try:
            self.proc.send_signal(sig)
        except ProcessLookupError:
            pass

    def wait_exit(self, timeout: float = 5.0) -> int | None:
        if self.proc is None:
            return None
        try:
            return self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", help="rustpbx binary (default target/release|debug/rustpbx)")
    parser.add_argument("--mode", choices=("kill", "term"), default="kill", help="node A failure mode (default kill)")
    parser.add_argument("--db", help="shared database URL (default fresh sqlite file in workdir)")
    parser.add_argument("--timeout", type=float, default=45.0, help="takeover verification timeout seconds")
    parser.add_argument("--workdir", help="run directory (default target/takeover-drill/run-<stamp>)")
    parser.add_argument("--report", help="report JSON path (default <workdir>/report.json)")
    args = parser.parse_args()

    stamp = time.strftime("%Y%m%d-%H%M%S")
    workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "takeover-drill" / f"run-{stamp}"
    workdir.mkdir(parents=True, exist_ok=True)
    report_path = Path(args.report).resolve() if args.report else workdir / "report.json"

    binary = find_binary(args.bin)
    db_url = args.db
    if not db_url:
        db_file = workdir / "cluster.db"
        db_url = f"sqlite://{db_file}?mode=rwc"

    http_a, http_b = pick_tcp_port(), pick_tcp_port()
    sip_a, sip_b = pick_udp_port(), pick_udp_port()
    rtp_a, rtp_b = 24000 + random.randint(0, 200) * 100, 26000 + random.randint(0, 200) * 100
    peers = [
        {"addr": "127.0.0.1", "http_port": http_a, "sip_port": sip_a},
        {"addr": "127.0.0.1", "http_port": http_b, "sip_port": sip_b},
    ]

    node_a = ClusterNode("node-a", 0, binary, workdir, http_a, sip_a, rtp_a, db_url, peers, 2)
    node_b = ClusterNode("node-b", 1, binary, workdir, http_b, sip_b, rtp_b, db_url, peers, 2)

    for node in (node_a, node_b):
        check = subprocess.run(
            [str(binary), "--conf", str(node.config_path), "check-config"],
            cwd=node.workdir,
            capture_output=True,
            text=True,
            timeout=60,
        )
        (node.workdir / "check-config.log").write_text(check.stdout + check.stderr, encoding="utf-8", errors="replace")
        if check.returncode != 0:
            log(f"FAIL check-config {node.name}\n{check.stdout}{check.stderr}")
            return 1

    alice = AliceEndpoint("127.0.0.2")
    bob = BobEndpoint("127.0.0.3")
    alice.start()
    bob.start()

    assertions: list[dict] = []

    def check(name: str, passed: bool, detail: str = "") -> None:
        assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")

    failures: list[str] = []
    call_id = ""
    try:
        node_a.start()
        log(f"node-a healthy http={http_a} sip=udp/{sip_a} id={node_a.node_id}")
        node_b.start()
        log(f"node-b healthy http={http_b} sip=udp/{sip_b} id={node_b.node_id}")
        check("nodes_healthy", node_a.health() and node_b.health())

        alice_addr = f"{alice.ip}:{alice.port}"
        check("alice_registered", alice.register("127.0.0.1", sip_a), f"contact={alice_addr}")

        established = bob.dial("127.0.0.1", sip_a, timeout=10.0)
        call_id = bob.call_id
        check("call_established", established, f"call_id={call_id} bob_receives={bob.call_id}")

        def snapshot_ready() -> bool:
            status, payload, _raw = http_get_json(http_b, f"/ami/v1/cluster/dialog_snapshots/{call_id}")
            if status != 200 or not isinstance(payload, dict):
                return False
            snap = payload.get("data") or {}
            dialogs = snap.get("dialogs") or []
            recoverable = [leg for leg in dialogs if isinstance(leg, dict) and leg.get("recovery")]
            states = [
                str((leg.get("recovery") or {}).get("state"))
                for leg in recoverable
            ]
            return (
                snap.get("node_id") == node_a.node_id
                and snap.get("media_path") == "anchored"
                and len(dialogs) == 2
                and len(recoverable) == 2
                and all(state == "confirmed" for state in states)
            )

        def snapshot_states(snap_obj: dict) -> str:
            legs = snap_obj.get("dialogs") or [] if isinstance(snap_obj, dict) else []
            return ",".join(
                str((leg.get("recovery") or {}).get("state"))
                for leg in legs
                if isinstance(leg, dict) and leg.get("recovery")
            )

        snap_ok = wait_until(snapshot_ready, timeout=15.0, interval=0.3)
        status, payload, raw = http_get_json(http_b, f"/ami/v1/cluster/dialog_snapshots/{call_id}")
        snap = (payload or {}).get("data") if isinstance(payload, dict) else {}
        dialogs = (snap or {}).get("dialogs") or []
        recoverable = [leg for leg in dialogs if isinstance(leg, dict) and leg.get("recovery")]
        check(
            "snapshot_ready_on_node_b",
            snap_ok,
            f"status={status} node_id={snap.get('node_id') if isinstance(snap, dict) else None} "
            f"media_path={snap.get('media_path') if isinstance(snap, dict) else None} "
            f"dialogs={len(dialogs)} recoverable={len(recoverable)} "
            f"recovery_states={snapshot_states(snap or {})}",
        )

        if args.mode == "kill":
            node_a.stop(signal.SIGKILL)
            killed = node_a.wait_exit(5.0)
            check("node_a_killed", killed is not None and killed < 0, f"exit={killed}")
        else:
            node_a.stop(signal.SIGTERM)
            # SIGTERM drain timeout (2s) + sip runtime teardown + media_runtime.shutdown_timeout(10s).
            drained = node_a.wait_exit(20.0)
            check("node_a_drained_exited", drained is not None, f"exit={drained}")

        def takeover_done() -> bool:
            text = node_b.log_text()
            return "restored call taken over on this node" in text or "cross-node call takeover succeeded" in text

        taken = wait_until(takeover_done, timeout=args.timeout, interval=0.5)
        text_b = node_b.log_text()
        check(
            "node_b_takeover_logged",
            taken,
            "log contains restored call takeover"
            if taken
            else f"tail={text_b[-700:]!r}",
        )

        def owner_is_b() -> bool:
            status, payload, _raw = http_get_json(http_b, f"/ami/v1/cluster/session_owner/{call_id}")
            if status != 200 or not isinstance(payload, dict):
                return False
            data = payload.get("data") or {}
            return data.get("node") == node_b.node_id

        owner_ok = wait_until(owner_is_b, timeout=10.0, interval=0.3)
        status, payload, raw = http_get_json(http_b, f"/ami/v1/cluster/session_owner/{call_id}")
        owner = ((payload or {}).get("data") or {}).get("node") if isinstance(payload, dict) else None
        check("owner_now_node_b", owner_ok, f"status={status} node={owner} expected={node_b.node_id}")

        check(
            "bob_received_reinvite",
            bob.reinvites >= 1 and bob.last_reinvite_source is not None and bob.last_reinvite_source[1] == sip_b,
            f"count={bob.reinvites} source={bob.last_reinvite_source} expected_port={sip_b}",
        )
        check(
            "alice_received_reinvite",
            alice.reinvites >= 1 and alice.last_reinvite_source is not None and alice.last_reinvite_source[1] == sip_b,
            f"count={alice.reinvites} source={alice.last_reinvite_source} expected_port={sip_b}",
        )

        bye_ok = bob.hangup(timeout=8.0)
        check("bob_bye_after_takeover_acked", bye_ok, f"bye_acked={bob.bye_acked}")

        alice_bye = alice.wait_state(lambda: alice.byes >= 1, timeout=8.0)
        check("alice_bye_from_new_owner", alice_bye, f"byes={alice.byes}")

        def call_gone() -> bool:
            status_owner, _p, _r = http_get_json(http_b, f"/ami/v1/cluster/session_owner/{call_id}")
            status_snap, _p2, _r2 = http_get_json(http_b, f"/ami/v1/cluster/dialog_snapshots/{call_id}")
            return status_owner == 404 and status_snap == 404

        cleaned = wait_until(call_gone, timeout=10.0, interval=0.3)
        o_status, _o_payload, _o_raw = http_get_json(http_b, f"/ami/v1/cluster/session_owner/{call_id}")
        s_status, _s_payload, _s_raw = http_get_json(http_b, f"/ami/v1/cluster/dialog_snapshots/{call_id}")
        check("call_cleaned_after_bye", cleaned, f"session_owner={o_status} snapshot={s_status}")
    except Exception as exc:  # noqa: BLE001 - report the error in JSON
        failures.append(f"{type(exc).__name__}: {exc}")
        log(f"ERROR: {exc}")
    finally:
        for node in (node_a, node_b):
            if node.proc is not None and node.proc.poll() is None:
                node.stop(signal.SIGKILL)
                node.wait_exit(3.0)
        alice.stop()
        bob.stop()

    passed = not failures and bool(assertions) and all(item["passed"] for item in assertions)
    report = {
        "tool": "dialog_takeover_drill",
        "started_at": stamp,
        "mode": args.mode,
        "passed": passed,
        "failures": failures,
        "assertions": assertions,
        "call_id": call_id,
        "environment": {
            "platform": platform.platform(),
            "rustpbx_bin": str(binary),
            "database": "postgresql" if db_url.startswith("postgres") else "sqlite",
            "alice_endpoint": f"{alice.ip}:{alice.port}",
            "bob_endpoint": f"{bob.ip}:{bob.port}",
            "node_a": {"http_port": http_a, "sip_port": sip_a, "node_id": node_a.node_id},
            "node_b": {"http_port": http_b, "sip_port": sip_b, "node_id": node_b.node_id},
        },
        "artifacts": {
            "workdir": str(workdir),
            "node_a_log": str(node_a.log_path),
            "node_b_log": str(node_b.log_path),
        },
    }
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    log(f"report: {report_path}")
    if passed:
        log("DIALOG TAKEOVER DRILL OK")
        return 0
    log("DIALOG TAKEOVER DRILL FAILED")
    for failure in failures:
        print(f"   FAIL {failure}")
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
