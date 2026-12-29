//! Standalone campaign operations dashboard (C-08).
//!
//! Serves a static HTML/JS shell from `GET /dashboard` (no tenant data is
//! embedded) and a tenant-scoped aggregate endpoint
//! `GET /campaigns/{id}/overview` that reuses the same stats, timeseries,
//! pacing and alerts builders as the individual API routes.

pub const HTML: &str = include_str!("dashboard.html");
