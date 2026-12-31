#![recursion_limit = "256"]

pub mod addons;
pub mod ai;

extern crate self as rustpbx;
#[cfg(feature = "console")]
pub mod api;
pub mod app;
pub mod auth;
pub mod auto_external_ip;
pub mod branding;
pub mod builder;
pub mod call;
pub mod call_errors;
pub mod callrecord;
pub mod compliance;
pub mod config;
pub mod config_store;
#[cfg(feature = "console")]
pub mod console;
pub mod db_report;
pub mod file_identity;
pub mod handler;
pub mod license;
#[cfg(test)]
#[path = "../tests/common/log_capture.rs"]
pub(crate) mod log_capture;
pub mod log_reload;
mod log_search;
pub mod log_viewer;
pub mod mail;

pub use rustpbx_http_util as http_util;
pub use rustpbx_media as media;
pub mod metrics;
pub use rustpbx_models as models;
pub use rustpbx_crypto as crypto;
pub mod metrics_sampler;
pub mod outbound;
pub mod openapi;
pub mod preflight;
pub mod prelude;
pub mod proc_stats;
pub mod proxy;
pub mod report;
pub mod retention;
pub mod rolling;
pub mod rwi;
pub mod security;
pub mod shutdown;
pub use rustpbx_sipflow as sipflow;
pub use rustpbx_storage as storage;
pub mod sip_telemetry;
pub mod stats_log;
pub mod telemetry;
pub mod tls_reloader;
pub mod tts;
pub mod untracked_tasks;
pub mod utils;
pub mod version;

#[cfg(test)]
#[ctor::ctor(unsafe)]
#[allow(deprecated)] // ring is the pinned provider for this build (see builder::main_with_addons)
fn init_rustls_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
