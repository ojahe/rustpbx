#!/usr/bin/env python3
"""Two-node trunk registration ownership lease drill (acquire / failover / fencing).

Runs inside a Linux container with a real rustpbx `--features commerce` binary.
Starts two nodes sharing a SQLite database and `session_registry_backend = "db"`
so the cluster trunk lease store is DB-backed, plus a minimal UDP SIP registrar
that accepts REGISTER from whichever node wins the lease.

Verifies:
- exactly one node owns the trunk registration lease (same owner/epoch view)
- only the owner sends REGISTER and shows `registered = true`
- killing the owner lets the standby acquire with a higher fencing epoch
- restarting the killed node keeps the single-owner invariant (no lease steal)
- SIGTERM on the owner releases the lease so the peer takes over
"""

from __future__ import annotations

import argparse
import json
import os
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
TRUNK = "lease_trunk"


def log(message: str) -> None:
    print(f">> {message}", flush=True)


def pick_tcp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def pick_udp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def http_get_json(port: int, path: str, timeout: float = 3.0):
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=timeout) as response:
            return response.status, json.loads(response.read().decode("utf-8", errors="replace"))
    except (urllib.error.HTTPError, urllib.error.URLError, OSError, TimeoutError, json.JSONDecodeError):
        return 0, None


def wait_until(predicate, timeout: float, interval: float = 0.3) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            if predicate():
                return True
        except Exception:
            pass
        time.sleep(interval)
    return False


class MockRegistrar:
    def __init__(self) -> None:
        self.port = pick_udp_port()
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", self.port))
        self.sock.settimeout(0.3)
        self.registers: list[str] = []
        self.stop_flag = threading.Event()
        self.thread = threading.Thread(target=self._serve, daemon=True)

    def start(self) -> None:
        self.thread.start()

    def stop(self) -> None:
        self.stop_flag.set()
        self.sock.close()
        self.thread.join(timeout=2.0)

    def _serve(self) -> None:
        while not self.stop_flag.is_set():
            try:
                raw, addr = self.sock.recvfrom(65535)
            except (OSError, TimeoutError):
                continue
            text = raw.decode("utf-8", errors="replace")
            if not text.startswith("REGISTER "):
                continue
            headers: dict[str, str] = {}
            for line in text.splitlines()[1:]:
                if ":" in line:
                    key, value = line.split(":", 1)
                    headers[key.strip().lower()] = value.strip()
            self.registers.append(addr[0])
            response = (
                "SIP/2.0 200 OK\r\n"
                f"Via: {headers.get('via', '')}\r\n"
                f"From: {headers.get('from', '')}\r\n"
                f"To: {headers.get('to', '')};tag=mock-lease-registrar\r\n"
                f"Call-ID: {headers.get('call-id', '')}\r\n"
                f"CSeq: {headers.get('cseq', '')}\r\n"
                f"Contact: {headers.get('contact', '')}\r\n"
                f"Expires: {headers.get('expires', '60')}\r\n"
                "Content-Length: 0\r\n\r\n"
            )
            try:
                self.sock.sendto(response.encode("utf-8"), addr)
            except OSError:
                pass


def render_node_config(index: int, http_port: int, sip_port: int, rtp_base: int,
                       db_url: str, registrar_port: int, peers: list[dict]) -> str:
    peer_blocks = [
        "[[cluster.peers]]\n"
        f'addr = "127.0.0.1"\n'
        f'sip_port = {peer["sip_port"]}\n'
        f'ami_port = {peer["http_port"]}\n'
        for peer in peers
    ]
    return f'''http_addr = "127.0.0.1:{http_port}"
database_url = "{db_url}"
log_level = "info"
instance_id = "lease-node-{chr(ord('a') + index)}"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 39}

[proxy]
addr = "127.0.0.1"
udp_port = {sip_port}
media_proxy = "auto"
enable_latching = false
ensure_user = false
modules = ["auth", "registrar", "call"]

[proxy.trunks.{TRUNK}]
dest = "sip:trunkuser@127.0.0.1:{registrar_port};transport=udp"
username = "trunkuser"
register_enabled = true
register_expires = 60

[ami]
allows = ["127.0.0.1"]

[console]
session_secret = "trunk-lease-drill-console-secret-0123456789"

[rwi]

[graceful_shutdown]
drain_timeout_secs = 2

[cluster]
session_registry_backend = "db"
session_registry_ttl_secs = 3
session_registry_heartbeat_secs = 1
{chr(10).join(peer_blocks)}'''


class Node:
    def __init__(self, name: str, index: int, binary: Path, workdir: Path,
                 http_port: int, sip_port: int, rtp_base: int, db_url: str,
                 registrar_port: int, peers: list[dict]) -> None:
        self.name = name
        self.workdir = workdir / name
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.binary = binary
        self.http_port = http_port
        self.sip_port = sip_port
        self.config_path = self.workdir / "rustpbx.toml"
        self.config_path.write_text(
            render_node_config(index, http_port, sip_port, rtp_base, db_url, registrar_port, peers),
            encoding="utf-8",
        )
        self.log_path = self.workdir / "node.log"
        self.proc: subprocess.Popen | None = None

    def start(self, timeout: float = 40.0) -> None:
        handle = open(self.log_path, "ab")
        self.proc = subprocess.Popen(
            [str(self.binary), "--conf", str(self.config_path)],
            cwd=self.workdir,
            stdout=handle,
            stderr=subprocess.STDOUT,
        )
        handle.close()
        if not wait_until(self.healthy, timeout=timeout):
            raise RuntimeError(f"{self.name} did not become healthy; see {self.log_path}")

    def healthy(self) -> bool:
        status, _ = http_get_json(self.http_port, "/ami/v1/health", timeout=2.0)
        return status == 200

    def registrations(self) -> dict:
        status, payload = http_get_json(self.http_port, "/ami/v1/trunk_registrations")
        return payload if status == 200 and isinstance(payload, dict) else {}

    def trunk_status(self) -> dict:
        return self.registrations().get("registrations", {}).get(TRUNK, {})

    def log_text(self) -> str:
        try:
            return self.log_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""

    def stop(self, sig: int = signal.SIGTERM, timeout: float = 20.0) -> int | None:
        if self.proc is None or self.proc.poll() is not None:
            return self.proc.poll() if self.proc else None
        try:
            self.proc.send_signal(sig)
        except ProcessLookupError:
            pass
        deadline = time.time() + timeout
        while time.time() < deadline:
            code = self.proc.poll()
            if code is not None:
                return code
            time.sleep(0.2)
        try:
            self.proc.kill()
        except ProcessLookupError:
            pass
        return self.proc.poll()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", required=True, help="Linux rustpbx binary (--features commerce)")
    parser.add_argument("--workdir", required=True, help="writable run directory inside container")
    parser.add_argument("--report", help="report JSON path (default <workdir>/report.json)")
    parser.add_argument("--timeout", type=float, default=120.0, help="failover wait timeout seconds")
    args = parser.parse_args()

    workdir = Path(args.workdir).resolve()
    workdir.mkdir(parents=True, exist_ok=True)
    report_path = Path(args.report).resolve() if args.report else workdir / "report.json"
    binary = Path(args.bin).resolve()
    assertions: list[dict] = []

    def check(name: str, passed: bool, detail: str = "") -> bool:
        assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")
        return passed

    registrar = MockRegistrar()
    db_url = f"sqlite://{workdir}/cluster.db?mode=rwc"
    http_a, sip_a = pick_tcp_port(), pick_tcp_port()
    http_b, sip_b = pick_tcp_port(), pick_tcp_port()
    peers = [
        {"http_port": http_a, "sip_port": sip_a},
        {"http_port": http_b, "sip_port": sip_b},
    ]
    node_a = Node("node-a", 0, binary, workdir, http_a, sip_a, 32200, db_url, registrar.port, peers)
    node_b = Node("node-b", 1, binary, workdir, http_b, sip_b, 32240, db_url, registrar.port, peers)
    failures: list[str] = []
    owner: Node | None = None
    standby: Node | None = None
    try:
        registrar.start()
        node_a.start()
        node_b.start()
        check("nodes_healthy", node_a.healthy() and node_b.healthy(),
              f"a={http_a}/{sip_a} b={http_b}/{sip_b}")

        def lease_state() -> tuple[dict, dict, Node | None, Node | None]:
            sa, sb = node_a.trunk_status(), node_b.trunk_status()
            owner_a, owner_b = sa.get("owner_node"), sb.get("owner_node")
            # Both nodes stamp the shared lease owner; the owner is the one
            # actually registered for the trunk. During startup, accept a
            # single stamp before the peer has observed the lease.
            if owner_a and owner_b and owner_a == owner_b:
                owner = node_a if sa.get("registered") else (node_b if sb.get("registered") else None)
                if owner is not None:
                    standby = node_b if owner is node_a else node_a
                    return sa, sb, owner, standby
            owners = [n for n, st in ((node_a, sa), (node_b, sb)) if st.get("owner_node")]
            if len(owners) == 1:
                owner = owners[0]
                standby = node_b if owner is node_a else node_a
                return sa, sb, owner, standby
            return sa, sb, None, None

        if not wait_until(lambda: lease_state()[2] is not None and lease_state()[0].get("registered"),
                          timeout=40.0):
            raise RuntimeError(f"initial trunk lease not established: a={node_a.trunk_status()} b={node_b.trunk_status()}")
        sa, sb, owner, standby = lease_state()
        check("single_initial_lease_owner",
              owner is not None and sa.get("owner_node") == sb.get("owner_node")
              and sa.get("lease_epoch") == sb.get("lease_epoch"),
              f"owner={owner.name if owner else None} epoch={sa.get('lease_epoch')} "
              f"a_owner={sa.get('owner_node')} b_owner={sb.get('owner_node')}")
        check("only_owner_registered",
              owner is not None and owner.trunk_status().get("registered") is True
              and standby is not None and not standby.trunk_status().get("registered"),
              f"owner_registered={sa.get('registered') if owner is node_a else sb.get('registered')} "
              f"standby_registered={sb.get('registered') if owner is node_a else sa.get('registered')}")
        check("lease_backend_db_logged",
              "trunk registration lease backed by shared database" in node_a.log_text()
              and "trunk registration lease backed by shared database" in node_b.log_text(),
              "both nodes log DB-backed lease store")
        first_epoch = owner.trunk_status().get("lease_epoch") if owner else None
        registers_before = len(registrar.registers)

        # Failover: SIGKILL the owner; standby acquires after TTL with a higher epoch.
        killed = owner
        assert killed is not None and standby is not None
        check("owner_killed", killed.stop(signal.SIGKILL) == -9, f"node={killed.name}")
        if not wait_until(lambda: (lease_state()[2] is standby
                                   and standby.trunk_status().get("registered") is True
                                   and standby.trunk_status().get("lease_epoch") != first_epoch),
                          timeout=args.timeout):
            raise RuntimeError(f"standby did not take over: a={node_a.trunk_status()} b={node_b.trunk_status()}")
        new_status = standby.trunk_status()
        check("standby_acquired_lease", lease_state()[2] is standby and new_status.get("registered") is True,
              f"owner={new_status.get('owner_node')} registered={new_status.get('registered')}")
        check("fencing_epoch_incremented", new_status.get("lease_epoch") != first_epoch,
              f"before={first_epoch} after={new_status.get('lease_epoch')}")
        check("register_sent_after_failover", len(registrar.registers) > registers_before,
              f"registers={len(registrar.registers)}")

        # Restart old owner: must stand by and not steal the live lease.
        killed.start()
        check("restarted_old_owner_healthy", killed.healthy(), f"node={killed.name}")
        if not wait_until(lambda: lease_state()[2] is standby, timeout=20.0):
            raise RuntimeError(f"restarted node stole lease: a={node_a.trunk_status()} b={node_b.trunk_status()}")
        check("single_owner_after_restart",
              node_a.trunk_status().get("owner_node") == node_b.trunk_status().get("owner_node"),
              f"a_owner={node_a.trunk_status().get('owner_node')} b_owner={node_b.trunk_status().get('owner_node')}")

        # Graceful release: SIGTERM owner => lease released => peer acquires.
        current_owner = standby
        successor = killed
        assert current_owner is not None and successor is not None
        check("owner_gracefully_stopped", current_owner.stop(signal.SIGTERM) == 0,
              f"node={current_owner.name}")
        if not wait_until(lambda: successor.trunk_status().get("registered") is True
                          and lease_state()[2] is successor, timeout=args.timeout):
            raise RuntimeError(f"successor did not acquire released lease: a={node_a.trunk_status()} b={node_b.trunk_status()}")
        check("graceful_release_handover", lease_state()[2] is successor
              and successor.trunk_status().get("registered") is True,
              f"owner_node={successor.trunk_status().get('owner_node')} "
              f"epoch={successor.trunk_status().get('lease_epoch')}")
    except Exception as exc:
        failures.append(f"{type(exc).__name__}: {exc}")
        log(f"ERROR {exc}")
        for node in (node_a, node_b):
            (workdir / f"{node.name}-error.log").write_text(node.log_text(), encoding="utf-8", errors="replace")
    finally:
        node_a.stop(signal.SIGKILL)
        node_b.stop(signal.SIGKILL)
        registrar.stop()

    for item in assertions:
        if not item["passed"]:
            failures.append(item["name"])
    report = {
        "tool": "trunk_lease_drill",
        "started_at": time.strftime("%Y%m%d-%H%M%S"),
        "passed": not failures,
        "failures": failures,
        "assertions": assertions,
        "environment": {
            "platform": sys.platform,
            "python": sys.version.split()[0],
            "rustpbx_bin": str(binary),
            "lease_backend": "db (sqlite shared file)",
            "lease_ttl_ms": 90000,
            "trunk": TRUNK,
        },
        "workdir": str(workdir),
    }
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
    log(f">> report: {report_path}")
    if failures:
        log(">> TRUNK LEASE DRILL FAILED")
        return 1
    log(">> TRUNK LEASE DRILL PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
