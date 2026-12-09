pub mod activitywatch;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod dashboard;
pub mod dashboard_server;
pub mod desktop;
pub mod enforcement;
pub mod error;
pub mod ipc;
pub mod native_host;
pub mod timer;

pub use error::{Error, Result};
pub mod website;
