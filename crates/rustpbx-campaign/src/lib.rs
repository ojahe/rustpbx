#![forbid(unsafe_code)]
//! Tenant-aware campaign, script and AI flow orchestration for RustPBX.
//!
//! This crate is a sidecar control plane: it stores campaign definitions with
//! `sqlx 0.9` and drives the existing `/ami/v1/outbound/dial` endpoint. It does
//! not touch RustPBX SIP/RTP/RWI internals.

pub mod admin;
pub mod amd;
pub mod auth;
pub mod billing;
pub mod calibration;
pub mod compile;
pub mod config;
pub mod dashboard;
pub mod error;
pub mod ftp;
pub mod mcp;
pub mod models;
pub mod outbound;
pub mod pacing;
pub mod repository;
pub mod routes;
pub mod rwi_ingest;
pub mod service;
pub mod state;
pub mod summary;

pub use config::CampaignConfig;

/// Build the campaign HTTP router. The caller nests it at `/campaign/v1`.
pub fn router(config: CampaignConfig) -> axum::Router {
    routes::router(config)
}

/// Build the campaign HTTP router around an existing [`state::CampaignState`].
pub fn router_with_state(state: state::CampaignState) -> axum::Router {
    routes::router_with_state(state)
}
