//! OpenAPI 3.0 document for RustPBX's public HTTP API.
//!
//! The document is generated from the `.route(...)` registrations in the
//! source tree by `scripts/generate_openapi.py` and embedded at compile time,
//! so it ships with the binary and can be served at `GET /api/openapi.json`
//! without extra runtime dependencies. The unit tests below re-scan the same
//! route registrations and fail when the checked-in document drifts.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

pub const OPENAPI_JSON: &str = include_str!("../docs/api/openapi.json");

pub fn openapi_document() -> serde_json::Value {
    serde_json::from_str(OPENAPI_JSON).expect("embedded OpenAPI document must be valid JSON")
}

/// Public documentation endpoint: `GET /api/openapi.json`.
pub async fn openapi_json() -> Response {
    match serde_json::from_str::<serde_json::Value>(OPENAPI_JSON) {
        Ok(doc) => axum::Json(doc).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "text/plain")],
            format!("embedded OpenAPI document is invalid: {err}"),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
        trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    const METHODS: [&str; 7] = ["get", "post", "put", "patch", "delete", "head", "options"];

    fn extract_fn_body(src: &str, name: &str) -> Option<String> {
        let needle = format!("fn {name}(");
        let mut search_from = 0usize;
        while let Some(rel) = src[search_from..].find(&needle) {
            let fn_start = search_from + rel;
            // Require a word boundary before `fn`.
            if fn_start > 0
                && src[..fn_start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                search_from = fn_start + needle.len();
                continue;
            }
            let paren = fn_start + needle.len() - 1;
            let close_paren = find_matching(src, paren, b'(', b')')?;
            let brace = src[close_paren + 1..].find('{')? + close_paren + 1;
            let between = &src[close_paren + 1..brace];
            if between.contains("//") || between.contains('"') {
                search_from = fn_start + needle.len();
                continue;
            }
            let end = find_matching(src, brace, b'{', b'}')?;
            return Some(src[brace..=end].to_string());
        }
        None
    }

    /// Find the matching closer for `open` at byte index `start`, skipping
    /// string literals and line comments.
    fn find_matching(text: &str, start: usize, open: u8, close: u8) -> Option<usize> {
        let bytes = text.as_bytes();
        if bytes.get(start) != Some(&open) {
            return None;
        }
        let mut depth = 0i32;
        let mut i = start;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                match text[i..].find('\n') {
                    Some(offset) => {
                        i += offset + 1;
                        continue;
                    }
                    None => return None,
                }
            }
            if b == b'"' {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            i += 1;
        }
        None
    }

    fn parse_string_literal(body: &str, start: usize) -> Option<(String, usize)> {
        let bytes = body.as_bytes();
        let mut i = start;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if *bytes.get(i)? != b'"' {
            return None;
        }
        let mut out = String::new();
        let mut j = i + 1;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' => {
                    let next = *bytes.get(j + 1)?;
                    out.push(next as char);
                    j += 2;
                }
                b'"' => return Some((out, j + 1)),
                other => {
                    out.push(other as char);
                    j += 1;
                }
            }
        }
        None
    }

    fn scan_routes(body: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while let Some(rel) = body[pos..].find(".route(") {
            let idx = pos + rel;
            let call_start = idx + ".route(".len();
            let Some(call_end) = find_matching(body, idx + ".route".len(), b'(', b')') else {
                pos = call_start;
                continue;
            };
            let args = &body[call_start..call_end];
            pos = call_end + 1;
            let Some((path, literal_end)) = parse_string_literal(args, 0) else {
                continue;
            };
            let rest = &args[literal_end..];
            // Scan for method constructors at the chain level.
            for method in METHODS {
                let mut from = 0usize;
                let needle = format!("{method}(");
                while let Some(found) = rest[from..].find(&needle) {
                    let at = from + found;
                    let boundary_ok = at == 0
                        || rest[..at]
                            .chars()
                            .next_back()
                            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                    if boundary_ok {
                        out.push((method.to_ascii_uppercase(), path.clone()));
                    }
                    from = at + needle.len();
                }
            }
        }
        out
    }

    fn normalize(prefix: &str, path: &str) -> String {
        let mut path = path.to_string();
        if !path.starts_with('/') {
            path.insert(0, '/');
        }
        let mut full = format!("{}{}", prefix.trim_end_matches('/'), path);
        if full.len() > prefix.len() && full.ends_with('/') {
            while full.len() > prefix.len() && full.ends_with('/') {
                full.pop();
            }
        }
        full = full.replace("{*", "{");
        while full.contains("//") {
            full = full.replace("//", "/");
        }
        full
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
    }

    fn collect_source_routes() -> BTreeSet<(String, String)> {
        let root = repo_root();
        let mut routes = BTreeSet::new();
        let mut add_scan = |prefix: &str, body: &str| {
            for (method, path) in scan_routes(body) {
                routes.insert((method, normalize(prefix, &path)));
            }
        };

        let handlers_dir = root.join("src/console/handlers");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&handlers_dir)
            .must()
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .filter(|path| path.file_name().is_some_and(|name| name != "mod.rs"))
            .collect();
        files.sort();
        for file in files {
            let src = std::fs::read_to_string(&file).must();
            if let Some(body) = extract_fn_body(&src, "urls") {
                add_scan("/console", &body);
            }
            if let Some(body) = extract_fn_body(&src, "api_urls") {
                add_scan("/api", &body);
            }
        }

        let api_mod = std::fs::read_to_string(root.join("src/api/mod.rs")).must();
        if let Some(body) = extract_fn_body(&api_mod, "router") {
            add_scan("/api", &body);
        }
        let control =
            std::fs::read_to_string(root.join("src/api/control.rs")).must();
        if let Some(body) = extract_fn_body(&control, "routes") {
            add_scan("/api", &body);
        }

        let campaign_routes = std::fs::read_to_string(
            root.join("crates/rustpbx-campaign/src/routes.rs"),
        )
        .must();
        add_scan("/campaign/v1", &campaign_routes);
        let campaign_admin =
            std::fs::read_to_string(root.join("crates/rustpbx-campaign/src/admin.rs"))
                .must();
        if let Some(body) = extract_fn_body(&campaign_admin, "routes") {
            add_scan("/campaign/v1", &body);
        }
        let campaign_mcp =
            std::fs::read_to_string(root.join("crates/rustpbx-campaign/src/mcp.rs"))
                .must();
        if let Some(body) = extract_fn_body(&campaign_mcp, "routes") {
            add_scan("/campaign/v1", &body);
        }

        let queue = root.join("src/addons/queue/console/handlers.rs");
        if let Ok(src) = std::fs::read_to_string(&queue) {
            if let Some(body) = extract_fn_body(&src, "urls") {
                add_scan("/console", &body);
            }
            if let Some(body) = extract_fn_body(&src, "api_urls") {
                add_scan("/api", &body);
            }
        }
        routes
    }

    #[test]
    fn openapi_document_has_expected_shape() {
        let doc = openapi_document();
        assert_eq!(doc["openapi"], "3.0.3");
        assert_eq!(doc["info"]["title"], "RustPBX API");
        assert!(doc["components"]["securitySchemes"]["bearerAuth"].is_object());
        assert!(doc["components"]["securitySchemes"]["sessionCookie"].is_object());
        let paths = doc["paths"].as_object().must();
        assert!(paths.len() >= 200, "expected full API surface, got {}", paths.len());
        for (path, item) in paths {
            let ops = item.as_object().must();
            assert!(!ops.is_empty(), "path {path} has no operations");
            for (method, op) in ops {
                assert!(
                    METHODS.contains(&method.as_str()),
                    "unexpected method {method} on {path}"
                );
                assert!(op["operationId"].is_string(), "{method} {path} missing operationId");
                assert!(op["summary"].is_string(), "{method} {path} missing summary");
                assert!(
                    op["responses"]["200"].is_object(),
                    "{method} {path} missing 200 response"
                );
                assert!(op["tags"].as_array().is_some_and(|t| !t.is_empty()));
            }
        }
        for required in [
            "/api/control/tenants",
            "/console/settings/compliance",
            "/console/settings/branding",
            "/console/login/passkey/verify",
            "/campaign/v1/campaigns",
            "/campaign/v1/mcp",
            "/api/mcp",
            "/api/extensions",
        ] {
            assert!(
                paths.contains_key(required),
                "OpenAPI document must document {required}"
            );
        }
    }

    #[test]
    fn openapi_document_covers_all_registered_routes() {
        let doc = openapi_document();
        let paths = doc["paths"].as_object().must();
        let mut documented = BTreeSet::new();
        for (path, item) in paths {
            if let Some(ops) = item.as_object() {
                for method in ops.keys() {
                    documented.insert((method.to_ascii_uppercase(), path.clone()));
                }
            }
        }
        let discovered = collect_source_routes();
        let missing: Vec<_> = discovered.difference(&documented).cloned().collect();
        assert!(
            missing.is_empty(),
            "OpenAPI document is missing {} routes: {:?}",
            missing.len(),
            &missing[..missing.len().min(20)]
        );
        let stale: Vec<_> = documented.difference(&discovered).cloned().collect();
        assert!(
            stale.is_empty(),
            "OpenAPI document has {} undocumented-in-source routes (run scripts/generate_openapi.py): {:?}",
            stale.len(),
            &stale[..stale.len().min(20)]
        );
        assert!(
            discovered.len() >= 300,
            "route discovery found only {} routes",
            discovered.len()
        );
    }
}
