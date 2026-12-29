//! RustPBX configuration model, defaults and parsing.

use crate::mail::MailConfig;
use crate::rwi::auth::RwiConfig;
use crate::{
    call::{CallRecordingConfig, DialDirection, QueuePlan, user::SipUser},
    proxy::routing::{MatchConditions, RouteQueueConfig, RouteRule, TrunkConfig},
    storage::StorageConfig,
};
use anyhow::{Error, Result};
use clap::Parser;
use ipnet::IpNet;
use rsipstack::dialog::invitation::InviteOption;
use rsipstack::sip::StatusCode;
use rustpbx_campaign::CampaignConfig;
use rustpbx_models::DatabasePoolConfig;
use rustrtc::IceServer;
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::HashMap, net::IpAddr, path::PathBuf};


mod ai;
mod common;
mod recording;
mod core;
mod media;
mod signaling;
mod routing;
mod runtime;
mod secrets;

pub mod federation;
pub use ai::*;
pub use federation::*;
pub use common::*;
pub use recording::*;
pub use core::*;
pub use media::*;
pub use signaling::*;
pub use routing::*;
pub use secrets::*;

#[cfg(test)]
mod tests;
