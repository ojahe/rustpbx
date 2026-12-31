#!/usr/bin/env python3
"""Generate docs/api/openapi.json from the route registrations in the source.

The document is intentionally derived from the actual `.route(...)` calls in
the core public routers so it stays in sync with the code:
  - src/console/handlers/*.rs  (pub fn urls -> /console, pub fn api_urls -> /api)
  - src/api/control.rs         (pub fn routes -> /api)
  - src/api/mod.rs             (pub fn router -> /api)
  - crates/rustpbx-campaign/src/routes.rs (all routes -> /campaign/v1)
  - src/addons/queue/console/handlers.rs (always-mounted queue addon:
    pub fn urls -> /console, pub fn api_urls -> /api)

Usage:
    python scripts/generate_openapi.py [--check]

Run from the repository root. `--check` exits non-zero when the checked-in
docs/api/openapi.json is out of date.
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "docs" / "api" / "openapi.json"

METHOD_NAMES = ("get", "post", "put", "patch", "delete", "head", "options")
METHOD_RE = re.compile(
    r"(?:axum::routing::)?\b(" + "|".join(METHOD_NAMES) + r")\s*\(\s*([A-Za-z_][A-Za-z0-9_:]*)?"
)

AUTH_EXEMPT_SUBSTRINGS = (
    "/login",
    "/logout",
    "/register",
    "/forgot",
    "/reset/",
    "/openapi.json",
)


def find_matching(text: str, start: int, open_ch: str, close_ch: str) -> int:
    """Return index of the matching close char for text[start] == open_ch.

    Skips Rust string literals, raw strings (basic), char literals and line
    comments so braces inside them do not confuse the matcher.
    """
    assert text[start] == open_ch
    depth = 0
    i = start
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            nl = text.find("\n", i)
            i = n if nl == -1 else nl + 1
            continue
        if ch == '"':
            i = skip_string(text, i)
            continue
        if ch == "'":
            # char literal like '"' or lifetime 'a
            if i + 2 < n and text[i + 2] == "'" and text[i + 1] != "\\":
                i += 3
                continue
            if i + 1 < n and text[i + 1] == "\\":
                end = text.find("'", i + 2)
                i = (end + 1) if end != -1 else i + 1
                continue
            i += 1
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def skip_string(text: str, start: int) -> int:
    """Return index just past the closing quote of a normal string literal."""
    i = start + 1
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            return i + 1
        i += 1
    return n


def extract_fn_body(src: str, fn_name: str) -> str | None:
    pattern = re.compile(r"\bfn\s+" + re.escape(fn_name) + r"\s*\(")
    for match in pattern.finditer(src):
        paren = match.end() - 1
        close = find_matching(src, paren, "(", ")")
        if close == -1:
            continue
        brace = src.find("{", close)
        if brace == -1:
            continue
        end = find_matching(src, brace, "{", "}")
        if end == -1:
            continue
        # Skip match inside a comment or string: require no `//` between paren and brace
        between = src[close:brace]
        if "//" in between or '"' in between:
            # return types normally don't contain quotes; skip to be safe
            continue
        return src[brace : end + 1]
    return None


def parse_string_literal(body: str, start: int) -> tuple[str, int] | None:
    i = start
    while i < len(body) and body[i].isspace():
        i += 1
    if i >= len(body) or body[i] != '"':
        return None
    end = skip_string(body, i)
    raw = body[i + 1 : end - 1]
    # Unescape the simple escapes used in route paths
    value = raw.replace('\\"', '"').replace("\\\\", "\\")
    return value, end


def scan_routes(body: str) -> list[tuple[str, str, str | None]]:
    """Return [(METHOD, path, handler_name)] for every .route(...) in body."""
    results: list[tuple[str, str, str | None]] = []
    pos = 0
    while True:
        idx = body.find(".route(", pos)
        if idx == -1:
            break
        call_start = idx + len(".route(")
        call_end = find_matching(body, idx + len(".route") , "(", ")")
        if call_end == -1:
            pos = call_start
            continue
        args = body[call_start:call_end]
        pos = call_end + 1
        parsed = parse_string_literal(args, 0)
        if parsed is None:
            # Route path built dynamically (format!/variables); not representable
            # statically here.
            continue
        path, literal_end = parsed
        rest = args[literal_end:]
        for m in METHOD_RE.finditer(rest):
            method = m.group(1).upper()
            handler = m.group(2)
            results.append((method, path, handler))
    return results


def normalize_path(prefix: str, path: str) -> str:
    if not path.startswith("/"):
        path = "/" + path
    full = prefix.rstrip("/") + path
    if full != "/" and full.endswith("/") and len(full) > len(prefix):
        full = full.rstrip("/")
    full = full.replace("{*", "{")
    # Collapse accidental double slashes
    full = re.sub(r"/{2,}", "/", full)
    return full


def collect_routes() -> dict[tuple[str, str], str | None]:
    routes: dict[tuple[str, str], str | None] = {}

    def add(prefix: str, found: list[tuple[str, str, str | None]]) -> None:
        for method, path, handler in found:
            key = (method, normalize_path(prefix, path))
            routes.setdefault(key, handler)

    handlers_dir = ROOT / "src" / "console" / "handlers"
    for file in sorted(handlers_dir.glob("*.rs")):
        if file.name == "mod.rs":
            continue
        src = file.read_text(encoding="utf-8")
        urls = extract_fn_body(src, "urls")
        if urls:
            add("/console", scan_routes(urls))
        api_urls = extract_fn_body(src, "api_urls")
        if api_urls:
            add("/api", scan_routes(api_urls))

    api_mod = (ROOT / "src" / "api" / "mod.rs").read_text(encoding="utf-8")
    router_body = extract_fn_body(api_mod, "router")
    if router_body:
        add("/api", scan_routes(router_body))

    control = (ROOT / "src" / "api" / "control.rs").read_text(encoding="utf-8")
    control_body = extract_fn_body(control, "routes")
    if control_body:
        add("/api", scan_routes(control_body))

    campaign = (ROOT / "crates" / "rustpbx-campaign" / "src" / "routes.rs").read_text(
        encoding="utf-8"
    )
    add("/campaign/v1", scan_routes(campaign))
    campaign_admin = (ROOT / "crates" / "rustpbx-campaign" / "src" / "admin.rs").read_text(
        encoding="utf-8"
    )
    admin_body = extract_fn_body(campaign_admin, "routes")
    if admin_body:
        add("/campaign/v1", scan_routes(admin_body))
    campaign_mcp = (ROOT / "crates" / "rustpbx-campaign" / "src" / "mcp.rs").read_text(
        encoding="utf-8"
    )
    mcp_body = extract_fn_body(campaign_mcp, "routes")
    if mcp_body:
        add("/campaign/v1", scan_routes(mcp_body))

    queue_handlers = ROOT / "src" / "addons" / "queue" / "console" / "handlers.rs"
    if queue_handlers.exists():
        src = queue_handlers.read_text(encoding="utf-8")
        urls = extract_fn_body(src, "urls")
        if urls:
            add("/console", scan_routes(urls))
        api_urls = extract_fn_body(src, "api_urls")
        if api_urls:
            add("/api", scan_routes(api_urls))

    return routes


def tag_for(path: str) -> str:
    segments = [s for s in path.split("/") if s and not s.startswith("{")]
    if path.startswith("/campaign/v1"):
        if len(segments) >= 3:
            return f"campaign-{segments[2]}"
        return "campaign"
    if path.startswith("/api/control"):
        return "control-plane"
    if path.startswith("/api/"):
        return segments[1] if len(segments) >= 2 else "api"
    if path.startswith("/console/"):
        # console page routes are grouped by first path segment where sensible
        if len(segments) >= 2:
            return f"console-{segments[1]}"
        return "console"
    return "core"


def operation_id(method: str, path: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9]+", "_", path).strip("_")
    return f"{method.lower()}_{cleaned}" if cleaned else method.lower()


def build_spec(routes: dict[tuple[str, str], str | None]) -> dict:
    paths: dict[str, dict] = {}
    tags: dict[str, str] = {}
    for (method, path), handler in sorted(routes.items()):
        tag = tag_for(path)
        tags.setdefault(tag, f"Endpoints tagged {tag}")
        is_public = any(sub in path for sub in AUTH_EXEMPT_SUBSTRINGS)
        op: dict = {
            "summary": f"{method} {path}",
            "operationId": operation_id(method, path),
            "tags": [tag],
            "security": [] if is_public else [{"bearerAuth": []}, {"sessionCookie": []}],
            "responses": {
                "200": {"description": "Success"},
                "400": {"description": "Invalid request"},
            },
        }
        if not is_public:
            op["responses"]["401"] = {"description": "Authentication required"}
            op["responses"]["403"] = {"description": "Forbidden"}
        if handler:
            op["x-rustpbx-handler"] = handler
        paths.setdefault(path, {})[method.lower()] = op

    spec = {
        "openapi": "3.0.3",
        "info": {
            "title": "RustPBX API",
            "version": "1.0.0",
            "description": (
                "Public HTTP API of RustPBX: console pages and console API "
                "(default base_path /console, api_prefix /api), control-plane "
                "API (/api/control/*), campaign sidecar API (/campaign/v1/*) "
                "and the always-mounted queue addon. "
                "base_path and api_prefix are configurable in [console]. "
                "Generated by scripts/generate_openapi.py from route registrations."
            ),
        },
        "servers": [{"url": "/"}],
        "tags": [{"name": name, "description": desc} for name, desc in sorted(tags.items())],
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "Static console API token or database-issued control-plane token.",
                },
                "sessionCookie": {
                    "type": "apiKey",
                    "in": "cookie",
                    "name": "rustpbx_session",
                    "description": "Console login session cookie.",
                },
            }
        },
        "paths": dict(sorted(paths.items())),
    }
    return spec


def main() -> int:
    spec = build_spec(collect_routes())
    rendered = json.dumps(spec, indent=2, sort_keys=False, ensure_ascii=False) + "\n"
    check = "--check" in sys.argv[1:]
    if check:
        if not OUTPUT.exists():
            print(f"{OUTPUT} is missing; run scripts/generate_openapi.py", file=sys.stderr)
            return 1
        current = OUTPUT.read_text(encoding="utf-8")
        if current != rendered:
            print(
                f"{OUTPUT} is out of date; run scripts/generate_openapi.py",
                file=sys.stderr,
            )
            return 1
        print(f"{OUTPUT} is up to date ({sum(len(v) for v in spec['paths'].values())} operations)")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(rendered, encoding="utf-8")
    total = sum(len(v) for v in spec["paths"].values())
    print(f"wrote {OUTPUT} with {len(spec['paths'])} paths / {total} operations")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
