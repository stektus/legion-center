//! The configuration shared by the daemon and the desktop window: power limits
//! per hardware mode, fan mode and curve, and charging policy.

pub mod config;
pub mod edit;
pub mod fancurve;

pub use config::{Config, FanMode, ModeLimits};

/// Where the installed configuration lives.
pub const DEFAULT_PATH: &str = "/etc/legion-center.conf";
