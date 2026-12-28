//! A small application to try the package with a real Asterisk:
//!
//! ```shell
//! cargo run --example demo agi:serve
//! ```

use std::process::ExitCode;
use std::time::Duration;

use laravel::Application;
use laravel::event::Event;
use laravel_agi::{Agi, AmiEventReceived, RegistersAgi as _};

/// Ask the caller for a digit, and tell the dialplan which queue to use.
async fn support(mut agi: Agi) -> laravel::Result<()> {
    agi.answer().await?;

    let choice = agi.get_data("vm-enter-num-to-call", Duration::from_secs(5), 1).await?;
    agi.set_variable("QUEUE", if choice.digits == "1" { "sales" } else { "support" }).await?;

    Ok(())
}

fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(laravel_agi::service_provider());
        })
        .with_services(|app| {
            app.agi().script("support", support);
        })
        .with_events(|events, _| {
            events.listen(async |event: Event<AmiEventReceived>| {
                tracing::info!(channel = event.message.get("Channel"), "{}", event.name);
            });
        })
        .run()
}
