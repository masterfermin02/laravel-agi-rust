#![doc = include_str!("../README.md")]

pub mod agi;
pub mod ami;
mod commands;
mod config;
mod events;
mod router;
mod server;

use spatie_package_tools::Package;

pub use agi::{Agi, AgiError, FakeAgi};
pub use ami::{Action, Ami, AmiError};
pub use config::{AmiConfig, FastAgiConfig};
pub use events::AmiEventReceived;
pub use router::{AgiHandler, AgiRouter, RegistersAgi, ScriptNotFound};

/// Marks this package's service provider.
#[derive(Debug)]
pub struct LaravelAgi;

/// The service provider to add in `with_providers`.
pub fn service_provider() -> Package<LaravelAgi> {
    Package::new("laravel-agi")
        .config(|config, env| {
            config.discover(env!("CARGO_CRATE_NAME"), env);
        })
        .register(|app| {
            // The router is a service even when the application adds no scripts...
            app.agi();
            app.singleton(async |app| Ok(Ami::new(app.config().section::<AmiConfig>().clone())));
            app.discover(env!("CARGO_CRATE_NAME"));
        })
}
