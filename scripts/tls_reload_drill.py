#!/usr/bin/env python3
"""SIGHUP TLS certificate hot-reload drill for rustpbx.

Boots a rustpbx container with HTTPS + SIP TLS using a generated CA/server
certificate, records the peer certificate fingerprints on both listeners,
generates a second certificate signed by the same CA overwrites the cert/key
files, sends SIGHUP to the running process, and asserts that both HTTPS and
SIP TLS serve the new certificate without restarting the process.
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import tls_drill as base  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent


def peer_fingerprint(sock: ssl.SSLSocket) -> str:
    der = sock.getpeercert(binary_form=True)
    return hashlib.sha256(der).hexdigest() if der else ""


class ReloadDrill:
    def __init__(self, args: argparse.Namespace) -> None:
        self.args = args
        stamp = time.strftime("%Y%m%d-%H%M%S")
        self.workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "tls-reload-drill" / f"run-{stamp}"
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.report_path = Path(args.report).resolve() if args.report else self.workdir / "report.json"
        self.container = f"rustpbx-tls-reload-{stamp}"
        self.http_port = base.pick_free_port()
        self.https_port = base.pick_free_port()
        self.tls_port = base.pick_free_port()
        self.udp_port = base.pick_free_port()
        self.assertions: list[dict] = []
        self.artifacts: dict[str, str] = {}
        self.host_mode = bool(getattr(args, "host", False))
        self.proc: subprocess.Popen | None = None

    def check(self, name: str, passed: bool, detail: str = "") -> bool:
        self.assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        base.log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")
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
            base.docker("rm", "-f", self.container, check=False, timeout=30)

    def run_check_config(self, bin_dir: Path, config_path: Path):
        if self.host_mode:
            return base.run([str(bin_dir / "rustpbx"), "--conf", str(config_path), "check-config"],
                            check=False, timeout=60, cwd=self.workdir)
        return base.docker(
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
        base.docker(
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

    def fetch_logs(self):
        if self.host_mode:
            return (self.workdir / "stdout.log").read_text(encoding="utf-8", errors="replace")
        return base.docker("logs", self.container, check=False, timeout=30).stdout

    def send_sighup(self) -> bool:
        if self.host_mode:
            if self.proc is None or self.proc.poll() is not None:
                return False
            os.kill(self.proc.pid, signal.SIGHUP)
            return True
        return base.docker("exec", self.container, "kill", "-HUP", "1", check=False, timeout=30).returncode == 0

    def process_identity(self) -> str:
        if self.host_mode:
            return str(self.proc.pid if self.proc else 0)
        return base.docker("inspect", "-f", "{{.State.Pid}} {{.State.StartedAt}}", self.container,
                           check=False, timeout=30).stdout.strip()

    def generate_second_cert(self, cert_dir: Path) -> None:
        ca_key = cert_dir / "ca.key"
        ca_pem = cert_dir / "ca.pem"
        server_key = cert_dir / "server.key"
        server_csr = cert_dir / "server.csr"
        server_pem = cert_dir / "server.pem"
        fullchain = cert_dir / "fullchain.pem"
        ext = cert_dir / "server.ext"
        base.run(
            [
                "openssl", "req", "-newkey", "rsa:2048", "-nodes",
                "-keyout", str(server_key), "-out", str(server_csr),
                "-subj", "/CN=localhost-rotated",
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
        base.run(
            [
                "openssl", "x509", "-req", "-in", str(server_csr),
                "-CA", str(ca_pem), "-CAkey", str(ca_key), "-CAcreateserial",
                "-out", str(server_pem), "-days", "2", "-extfile", str(ext),
            ],
            timeout=60,
        )
        fullchain.write_text(server_pem.read_text() + ca_pem.read_text(), encoding="utf-8")

    def render_config(self) -> str:
        return f'''http_addr = "0.0.0.0:{self.http_port}"
https_addr = "0.0.0.0:{self.https_port}"
ssl_certificate = "certs/fullchain.pem"
ssl_private_key = "certs/server.key"
database_url = "sqlite://tls-reload.db?mode=rwc"
log_level = "info"
instance_id = "tls-reload"
rtp_start_port = 32140
rtp_end_port = 32159

[proxy]
addr = "0.0.0.0"
udp_port = {self.udp_port}
tls_port = {self.tls_port}
ssl_certificate = "certs/fullchain.pem"
ssl_private_key = "certs/server.key"
ws_handler = "/ws"
media_proxy = "none"
modules = ["auth", "registrar", "call"]

[ami]
allows = ["127.0.0.1", "172.16.0.0/12", "10.0.0.0/8", "192.168.0.0/16"]

[console]
base_path = "/console"
api_prefix = "/api"
session_secret = "tls-reload-console-secret-0123456789"

[rwi]
'''

    def https_fingerprint(self, ctx: ssl.SSLContext) -> tuple[int, str]:
        conn = http.client.HTTPSConnection("127.0.0.1", self.https_port, context=ctx, timeout=5)
        try:
            conn.request("GET", "/ami/v1/health")
            resp = conn.getresponse()
            resp.read()
            sock = conn.sock
            fp = peer_fingerprint(sock) if isinstance(sock, ssl.SSLSocket) else ""
            return resp.status, fp
        finally:
            conn.close()

    def sip_tls_fingerprint(self, ctx: ssl.SSLContext) -> str:
        raw = socket.create_connection(("127.0.0.1", self.tls_port), timeout=5)
        with ctx.wrap_socket(raw) as sock:
            return peer_fingerprint(sock)

    def run(self) -> int:
        env = {
            "hostname": socket.gethostname(),
            "platform": sys.platform,
            "python": sys.version.split()[0],
            "docker_server": "" if self.host_mode else base.docker("version", "--format", "{{.Server.Version}}", check=False, timeout=30).stdout.strip(),
            "image": self.args.image,
            "workdir": str(self.workdir),
        }
        failures: list[str] = []
        try:
            bin_dir = Path(self.args.bin_dir)
            for asset in ("templates", "locales", "static"):
                source = bin_dir / asset
                target = self.workdir / asset
                if source.is_dir() and not target.exists():
                    shutil.copytree(source, target)

            cert_dir = self.workdir / "certs"
            ca_pem, fullchain = base.Drill(self.args).generate_certs(cert_dir)
            self.check("certs_generated", ca_pem.exists() and fullchain.exists(), str(cert_dir))
            first_server_pem = (cert_dir / "server.pem").read_bytes()

            config_path = self.workdir / "config.toml"
            config_path.write_text(self.render_config(), encoding="utf-8")

            check = self.run_check_config(bin_dir, config_path)
            (self.workdir / "check-config.log").write_text(check.stdout + check.stderr, encoding="utf-8", errors="replace")
            self.check("check_config_ok", check.returncode == 0, (check.stdout + check.stderr).strip()[-300:])

            base.log(f"starting rustpbx http={self.http_port} https={self.https_port} tls={self.tls_port}")
            self.start_server(bin_dir)
            ctx = ssl.create_default_context(cafile=str(ca_pem))
            ctx.check_hostname = True
            ctx.verify_mode = ssl.CERT_REQUIRED
            sip_ctx = ssl.create_default_context(cafile=str(ca_pem))
            sip_ctx.check_hostname = False
            sip_ctx.verify_mode = ssl.CERT_REQUIRED

            def ready() -> bool:
                try:
                    status, fp = self.https_fingerprint(ctx)
                    return status == 200 and bool(fp)
                except Exception:
                    return False

            if not base.wait_until(ready, timeout=self.args.timeout, interval=0.5):
                logs = self.fetch_logs()
                raise RuntimeError(f"rustpbx HTTPS not ready\n{logs}")

            status_v1, fp_https_v1 = self.https_fingerprint(ctx)
            self.check("https_cert_v1_verified", status_v1 == 200 and bool(fp_https_v1),
                       f"status={status_v1} sha256={fp_https_v1[:16]}")
            fp_sip_v1 = self.sip_tls_fingerprint(sip_ctx)
            self.check("sip_tls_cert_v1_verified", bool(fp_sip_v1), f"sha256={fp_sip_v1[:16]}")
            pid_before = self.process_identity()
            self.check("process_running", bool(pid_before.split() and pid_before.split()[0].isdigit()), pid_before)

            # Rotate certificate files in place (same CA so the trust anchor stays valid).
            self.generate_second_cert(cert_dir)
            second_server_pem = (cert_dir / "server.pem").read_bytes()
            self.check("cert_files_rotated", first_server_pem != second_server_pem,
                       f"first={hashlib.sha256(first_server_pem).hexdigest()[:16]} "
                       f"second={hashlib.sha256(second_server_pem).hexdigest()[:16]}")

            hup_ok = self.send_sighup()
            self.check("sighup_delivered", hup_ok, "SIGHUP sent to rustpbx process")

            def rotated() -> tuple[int, str, str]:
                status, https_fp = self.https_fingerprint(ctx)
                sip_fp = self.sip_tls_fingerprint(sip_ctx)
                return status, https_fp, sip_fp

            status_v2, fp_https_v2, fp_sip_v2 = status_v1, fp_https_v1, fp_sip_v1
            deadline = time.time() + self.args.timeout
            while time.time() < deadline:
                try:
                    status_v2, fp_https_v2, fp_sip_v2 = rotated()
                    if fp_https_v2 != fp_https_v1 and fp_sip_v2 != fp_sip_v1:
                        break
                except Exception:
                    pass
                time.sleep(0.5)

            self.check("https_cert_rotated_without_restart",
                       status_v2 == 200 and fp_https_v2 != fp_https_v1 and bool(fp_https_v2),
                       f"status={status_v2} before={fp_https_v1[:16]} after={fp_https_v2[:16]}")
            self.check("sip_tls_cert_rotated_without_restart",
                       fp_sip_v2 != fp_sip_v1 and bool(fp_sip_v2),
                       f"before={fp_sip_v1[:16]} after={fp_sip_v2[:16]}")
            pid_after = self.process_identity()
            self.check("process_not_restarted", pid_after == pid_before and bool(pid_after),
                       f"before={pid_before} after={pid_after}")

            logs = self.fetch_logs()
            (self.workdir / "server.log").write_text(logs, encoding="utf-8", errors="replace")
            self.artifacts["server_log"] = str(self.workdir / "server.log")
            self.check("reload_logged",
                       "TLS certificate reload complete: https=true sip_tls=true" in logs,
                       "log contains reload summary")
        except Exception as exc:
            failures.append(f"{type(exc).__name__}: {exc}")
            base.log(f"ERROR {exc}")
            (self.workdir / "error.log").write_text(self.fetch_logs(), encoding="utf-8", errors="replace")
        finally:
            self.cleanup()

        for item in self.assertions:
            if not item["passed"]:
                failures.append(item["name"])
        report = {
            "tool": "tls_reload_drill",
            "started_at": time.strftime("%Y%m%d-%H%M%S"),
            "passed": not failures,
            "failures": failures,
            "assertions": self.assertions,
            "environment": env,
            "artifacts": self.artifacts,
            "workdir": str(self.workdir),
        }
        self.report_path.parent.mkdir(parents=True, exist_ok=True)
        self.report_path.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
        base.log(f">> report: {self.report_path}")
        if failures:
            base.log(">> TLS RELOAD DRILL FAILED")
            return 1
        base.log(">> TLS RELOAD DRILL PASSED")
        return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin-dir", required=True, help="host directory containing Linux rustpbx + runtime assets")
    parser.add_argument("--image", default="rustpbx-u24-test:local", help="container image compatible with the binary")
    parser.add_argument("--timeout", type=float, default=60.0, help="startup/reload timeout seconds")
    parser.add_argument("--workdir", help="run directory")
    parser.add_argument("--report", help="report JSON path")
    parser.add_argument("--keep", action="store_true", help="keep container for debugging")
    parser.add_argument("--host", action="store_true", help="run the Linux binary directly on the host (no Docker)")
    args = parser.parse_args()
    if not (Path(args.bin_dir) / "rustpbx").exists():
        parser.error(f"no rustpbx binary in {args.bin_dir}")
    if shutil.which("openssl") is None:
        parser.error("openssl is required on PATH")
    return ReloadDrill(args).run()


if __name__ == "__main__":
    sys.exit(main())
