#!/usr/bin/env python3
"""PostgreSQL backup / restore drill for rustpbx (production ops gate).

Runs on the host (needs Python 3 + Docker CLI).  Starts a throwaway
PostgreSQL container and a throwaway rustpbx container, creates real business
data through the Console HTTP API, takes a `pg_dump -Fc` backup, drops the
database (simulated total loss), restores with `pg_restore`, cold-boots a new
rustpbx process on the restored database, and verifies the restored data is
intact and writable again.

Report: JSON with per-assertion results, environment and artifacts.
"""

from __future__ import annotations

import argparse
import http.cookiejar
import json
import secrets
import shutil
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PG_USER = "rustpbx"
PG_PASSWORD = "rustpbx"
PG_DB = "rustpbx_drill"
ADMIN_USER = "admin"
ADMIN_PASSWORD = "DrillAdmin123!"
EXT_A = "1001"
EXT_B = "1002"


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
            f"stdout: {result.stdout[-2000:]}\nstderr: {result.stderr[-2000:]}"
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


def http_json(
    opener: urllib.request.OpenerDirector,
    method: str,
    url: str,
    payload: dict | None = None,
    headers: dict | None = None,
    timeout: float = 15.0,
) -> tuple[int, str]:
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    if payload is not None:
        req.add_header("Content-Type", "application/json")
    for key, value in (headers or {}).items():
        req.add_header(key, value)
    try:
        with opener.open(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as err:
        return err.code, err.read().decode("utf-8", errors="replace")


def health_ok(base_url: str) -> bool:
    try:
        with urllib.request.urlopen(f"{base_url}/ami/v1/health", timeout=3.0) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            return resp.status == 200 and '"status"' in body
    except Exception:
        return False


class ConsoleSession:
    def __init__(self, base_url: str) -> None:
        self.base_url = base_url.rstrip("/")
        self.jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))

    def login(self, username: str, password: str) -> tuple[bool, str]:
        try:
            # Page GET seeds the csrf_token cookie.
            self.opener.open(f"{self.base_url}/console/login", timeout=10.0).read()
        except Exception as exc:
            return False, f"login page: {exc}"
        form = urllib.parse.urlencode({"identifier": username, "password": password}).encode("utf-8")
        req = urllib.request.Request(
            f"{self.base_url}/console/login",
            data=form,
            method="POST",
            headers={"Content-Type": "application/x-www-form-urlencoded"},
        )
        try:
            with self.opener.open(req, timeout=10.0) as resp:
                resp.read()
                if resp.status != 200:
                    return False, f"status={resp.status} url={resp.geturl()}"
        except urllib.error.HTTPError as err:
            return False, f"http {err.code}"
        except Exception as exc:
            return False, str(exc)
        if self.cookie("rustpbx_session") is None:
            return False, "no session cookie after login"
        if self.cookie("csrf_token") is None:
            try:
                self.opener.open(f"{self.base_url}/console/", timeout=10.0).read()
            except Exception as exc:
                return False, f"console seed: {exc}"
        return True, "session cookie"

    def cookie(self, name: str) -> str | None:
        for cookie in self.jar:
            if cookie.name == name:
                return cookie.value
        return None

    def api(self, method: str, path: str, payload: dict | None = None) -> tuple[int, str]:
        csrf = self.cookie("csrf_token") or ""
        return http_json(
            self.opener,
            method,
            f"{self.base_url}{path}",
            payload,
            headers={"X-CSRF-Token": csrf},
        )


def render_config(http_port: int, sip_port: int, rtp_base: int, pg_container: str) -> str:
    return f'''http_addr = "0.0.0.0:{http_port}"
database_url = "postgres://{PG_USER}:{PG_PASSWORD}@{pg_container}:5432/{PG_DB}"
log_level = "info"
instance_id = "backup-drill"
rtp_start_port = {rtp_base}
rtp_end_port = {rtp_base + 19}

[proxy]
addr = "127.0.0.1"
udp_port = {sip_port}
media_proxy = "none"
modules = ["auth", "registrar", "call"]

[[proxy.user_backends]]
type = "memory"
users = [
    {{ username = "alice", password = "123456" }},
]

[ami]
allows = ["127.0.0.1", "172.16.0.0/12", "10.0.0.0/8", "192.168.0.0/16"]

[console]
base_path = "/console"
api_prefix = "/api"
session_secret = "backup-drill-console-secret-0123456789"
bootstrap_admin_username = "{ADMIN_USER}"
bootstrap_admin_password = "{ADMIN_PASSWORD}"

[rwi]
'''


class Drill:
    def __init__(self, args: argparse.Namespace) -> None:
        self.args = args
        stamp = time.strftime("%Y%m%d-%H%M%S")
        self.stamp = stamp
        self.workdir = Path(args.workdir).resolve() if args.workdir else ROOT / "target" / "backup-restore-drill" / f"run-{stamp}"
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.report_path = Path(args.report).resolve() if args.report else self.workdir / "report.json"
        self.pg = f"rustpbx-drill-pg-{stamp}"
        self.app = f"rustpbx-drill-app-{stamp}"
        self.net = args.network
        self.http_port = pick_free_port()
        self.sip_port = pick_free_port()
        self.assertions: list[dict] = []
        self.artifacts: dict[str, str] = {}
        self.containers: list[str] = []

    def check(self, name: str, passed: bool, detail: str = "") -> bool:
        self.assertions.append({"name": name, "passed": bool(passed), "detail": detail})
        log(f"{'PASS' if passed else 'FAIL'} {name}{': ' + detail if detail else ''}")
        return passed

    def cleanup(self) -> None:
        if self.args.keep:
            return
        for name in reversed(self.containers):
            docker("rm", "-f", name, check=False, timeout=30)

    def psql(self, sql: str, *, database: str = PG_DB) -> str:
        result = docker(
            "exec", self.pg, "psql", "-U", PG_USER, "-d", database, "-v", "ON_ERROR_STOP=1", "-tAc", sql,
            timeout=30,
        )
        return result.stdout.strip()

    def start_app(self, label: str) -> tuple[str, ConsoleSession]:
        name = self.app if label == "initial" else f"{self.app}-2"
        if name not in self.containers:
            self.containers.append(name)
        docker("rm", "-f", name, check=False, timeout=30)
        docker(
            "run", "-d", "--name", name, "--network", self.net,
            "-v", f"{Path(self.args.bin_dir).resolve().as_posix()}:/pkg:ro",
            "-v", f"{self.workdir.as_posix()}:/work",
            "-w", "/work",
            "-p", f"127.0.0.1:{self.http_port}:{self.http_port}",
            self.args.image,
            "/pkg/rustpbx", "--conf", "/work/config.toml",
            timeout=60,
        )
        base_url = f"http://127.0.0.1:{self.http_port}"
        ready = wait_until(lambda: health_ok(base_url), timeout=90.0, interval=0.5)
        if not ready:
            logs = docker("logs", "--tail", "40", name, check=False, timeout=30)
            raise RuntimeError(f"rustpbx container {name} not healthy\n{logs.stdout}\n{logs.stderr}")
        session = ConsoleSession(base_url)
        ok, detail = session.login(ADMIN_USER, ADMIN_PASSWORD)
        if not ok:
            raise RuntimeError(f"console login failed on {name}: {detail}")
        return base_url, session

    def stop_app(self, label: str) -> None:
        name = self.app if label == "initial" else f"{self.app}-2"
        docker("stop", "-t", "10", name, check=False, timeout=60)

    def start_pg(self) -> None:
        docker(
            "run", "-d", "--name", self.pg, "--network", self.net,
            "-e", f"POSTGRES_USER={PG_USER}",
            "-e", f"POSTGRES_PASSWORD={PG_PASSWORD}",
            "-e", f"POSTGRES_DB={PG_DB}",
            self.args.pg_image,
            timeout=120,
        )
        self.containers.append(self.pg)

        def pg_ready() -> bool:
            res = docker("exec", self.pg, "pg_isready", "-U", PG_USER, "-d", PG_DB, check=False, timeout=10)
            return res.returncode == 0

        if not wait_until(pg_ready, timeout=self.args.timeout, interval=1.0):
            raise RuntimeError("postgres container did not become ready")

    def run(self) -> int:
        env = {
            "hostname": socket.gethostname(),
            "platform": sys.platform,
            "python": sys.version.split()[0],
            "docker_server": docker("version", "--format", "{{.Server.Version}}", check=False, timeout=30).stdout.strip(),
            "pg_image": self.args.pg_image,
            "app_image": self.args.image,
            "workdir": str(self.workdir),
        }
        call_id = ""
        try:
            net_check = docker("network", "inspect", self.net, check=False, timeout=30)
            if net_check.returncode != 0:
                docker("network", "create", self.net, timeout=30)
            log(f"starting PostgreSQL ({self.args.pg_image}) as {self.pg}")
            self.start_pg()
            self.check("pg_ready", True, self.psql("select version()", database="postgres"))

            config_path = self.workdir / "config.toml"
            config_path.write_text(
                render_config(self.http_port, self.sip_port, 31000 + secrets.randbelow(500) * 10, self.pg),
                encoding="utf-8",
            )
            # Deploy the runtime assets next to the working directory, like the
            # release package / install.sh does (templates, locales, static).
            bin_dir = Path(self.args.bin_dir)
            for asset in ("templates", "locales", "static"):
                source = bin_dir / asset
                target = self.workdir / asset
                if source.is_dir() and not target.exists():
                    shutil.copytree(source, target)

            log(f"starting rustpbx (initial) http=127.0.0.1:{self.http_port}")
            base_url, session = self.start_app("initial")
            self.check("app_healthy_initial", True, base_url)

            status, body = session.api(
                "PUT",
                "/api/extensions",
                {
                    "extension": EXT_A,
                    "display_name": "Backup Drill A",
                    "sip_password": "DrillSecret123",
                    "notes": f"created-by-backup-drill-{self.stamp}",
                },
            )
            self.artifacts["create_extension_response"] = str(self.workdir / "create_extension.json")
            Path(self.artifacts["create_extension_response"]).write_text(f"{status}\n{body}\n", encoding="utf-8")
            self.check("extension_created", status in (200, 201), f"status={status} body={body[:160]}")

            migrations_before = int(self.psql("select count(*) from seaql_migrations"))
            ext_row_before = self.psql(
                f"select extension || '|' || coalesce(display_name,'') || '|' || coalesce(notes,'') "
                f"from rustpbx_extensions where extension = '{EXT_A}'"
            )
            users_before = int(self.psql("select count(*) from rustpbx_users"))
            tables_before = int(
                self.psql(
                    "select count(*) from information_schema.tables where table_schema = 'public'"
                )
            )
            self.check(
                "pre_backup_db_state",
                ext_row_before.startswith(f"{EXT_A}|Backup Drill A|created-by-backup-drill-{self.stamp}")
                and migrations_before > 0
                and users_before >= 1,
                f"tables={tables_before} migrations={migrations_before} users={users_before} row={ext_row_before}",
            )
            state_before = {
                "migrations": migrations_before,
                "tables": tables_before,
                "users": users_before,
                "extension": ext_row_before,
            }

            dump_path = self.workdir / "backup.dump"
            log("pg_dump -Fc")
            with open(dump_path, "wb") as out:
                result = subprocess.run(
                    ["docker", "exec", self.pg, "pg_dump", "-U", PG_USER, "-d", PG_DB, "-Fc"],
                    stdout=out,
                    stderr=subprocess.PIPE,
                    timeout=120,
                )
            dump_size = dump_path.stat().st_size if dump_path.exists() else 0
            self.artifacts["backup_dump"] = str(dump_path)
            self.check(
                "backup_dump_created",
                result.returncode == 0 and dump_size > 0,
                f"bytes={dump_size} stderr={result.stderr.decode('utf-8', errors='replace')[-200:]}",
            )

            log("stopping rustpbx and dropping database (simulated loss)")
            self.stop_app("initial")
            self.psql(f'drop database if exists "{PG_DB}" with (force)', database="postgres")
            docker("exec", self.pg, "createdb", "-U", PG_USER, PG_DB, timeout=30)
            remaining_tables = int(
                self.psql(
                    "select count(*) from information_schema.tables where table_schema = 'public'"
                )
            )
            self.check("database_dropped", remaining_tables == 0, f"remaining_public_tables={remaining_tables}")

            log("pg_restore into empty database")
            restore_log_path = self.workdir / "pg_restore.log"
            with open(dump_path, "rb") as dump_in, open(restore_log_path, "wb") as err_out:
                result = subprocess.run(
                    [
                        "docker", "exec", "-i", self.pg, "pg_restore",
                        "-U", PG_USER, "-d", PG_DB, "--no-owner", "--exit-on-error",
                    ],
                    stdin=dump_in,
                    stderr=err_out,
                    timeout=180,
                )
            restore_err = restore_log_path.read_text(encoding="utf-8", errors="replace")[-500:]
            self.artifacts["pg_restore_log"] = str(restore_log_path)
            self.check(
                "restore_succeeded",
                result.returncode == 0,
                f"exit={result.returncode} stderr={restore_err}",
            )

            migrations_after = int(self.psql("select count(*) from seaql_migrations"))
            ext_row_after = self.psql(
                f"select extension || '|' || coalesce(display_name,'') || '|' || coalesce(notes,'') "
                f"from rustpbx_extensions where extension = '{EXT_A}'"
            )
            users_after = int(self.psql("select count(*) from rustpbx_users"))
            tables_after = int(
                self.psql(
                    "select count(*) from information_schema.tables where table_schema = 'public'"
                )
            )
            self.check(
                "restored_data_matches",
                ext_row_after == ext_row_before
                and migrations_after == migrations_before
                and users_after == users_before
                and tables_after == tables_before,
                f"tables={tables_after}/{tables_before} migrations={migrations_after}/{migrations_before} "
                f"users={users_after}/{users_before} row={ext_row_after!r}",
            )
            self.artifacts["state_before"] = json.dumps(state_before)

            log("cold-booting rustpbx against restored database")
            base_url, session = self.start_app("restored")
            self.check("app_healthy_after_restore", health_ok(base_url), base_url)

            status, body = session.api(
                "POST",
                "/api/extensions",
                {"page": 1, "per_page": 20, "filters": {"q": EXT_A}},
            )
            self.check(
                "restored_extension_visible_via_api",
                status == 200 and "Backup Drill A" in body,
                f"status={status} body={body[:200]}",
            )

            status, body = session.api(
                "PUT",
                "/api/extensions",
                {
                    "extension": EXT_B,
                    "display_name": "Backup Drill B",
                    "sip_password": "DrillSecret456",
                },
            )
            new_row = self.psql(
                f"select extension || '|' || coalesce(display_name,'') from rustpbx_extensions "
                f"where extension = '{EXT_B}'"
            )
            self.check(
                "write_after_restore_persisted",
                status in (200, 201) and new_row == f"{EXT_B}|Backup Drill B",
                f"status={status} row={new_row!r} body={body[:120]}",
            )
            # The server must not re-run migrations on the restored database.
            migrations_post_boot = int(self.psql("select count(*) from seaql_migrations"))
            self.check(
                "migrations_stable_after_restore_boot",
                migrations_post_boot == migrations_before,
                f"migrations={migrations_post_boot}/{migrations_before}",
            )
        except Exception as exc:  # noqa: BLE001
            self.check("drill_completed", False, str(exc)[:600])
        finally:
            self.cleanup()

        failures = [a["name"] for a in self.assertions if not a["passed"]]
        passed = not failures
        report = {
            "tool": "backup_restore_drill",
            "passed": passed,
            "stamp": self.stamp,
            "environment": env,
            "assertions": self.assertions,
            "failures": failures,
            "artifacts": self.artifacts,
        }
        self.report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
        log(f"report: {self.report_path}")
        log("BACKUP RESTORE DRILL PASSED" if passed else "BACKUP RESTORE DRILL FAILED")
        return 0 if passed else 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin-dir", required=True, help="host directory containing the Linux rustpbx binary (mounted as /pkg)")
    parser.add_argument("--image", default="rustpbx-u24-test:local", help="container image compatible with the binary")
    parser.add_argument("--pg-image", default="postgres:17-alpine", help="PostgreSQL image")
    parser.add_argument("--network", default="rustpbx-it-net", help="docker network shared by the two containers")
    parser.add_argument("--timeout", type=float, default=90.0, help="container readiness timeout seconds")
    parser.add_argument("--workdir", help="run directory (default target/backup-restore-drill/run-<stamp>)")
    parser.add_argument("--report", help="report JSON path")
    parser.add_argument("--keep", action="store_true", help="keep containers for debugging")
    args = parser.parse_args()
    if not (Path(args.bin_dir) / "rustpbx").exists():
        parser.error(f"no rustpbx binary in {args.bin_dir}")
    return Drill(args).run()


if __name__ == "__main__":
    sys.exit(main())
