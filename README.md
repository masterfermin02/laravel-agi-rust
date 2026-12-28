# Laravel AGI for Rust

Build Asterisk telephony applications with [Laravel for Rust](https://github.com/laravel/rust). It's the counterpart of [laravel-agi](https://github.com/masterfermin02/laravel-agi), written in Rust from the protocol up, with no PHP:

- **AGI handlers**: async functions that receive the call and your services.
- **A FastAGI server**: `agi:serve` handles every call in one process.
- **An AMI client**: `Ami` sends actions, and `ami:listen` turns Asterisk events into Laravel events.
- **Fakes for tests**: `FakeAgi` and `Ami::fake()` run your code without Asterisk.

## Requirements

- Rust 1.99 or higher
- Laravel for Rust 0.4 or higher
- Asterisk 16 or higher. It's tested with Asterisk 22

## Installation

The package isn't on crates.io yet, so add it from Git:

```toml
[dependencies]
laravel-agi = { git = "https://github.com/masterfermin02/laravel-agi-rust" }
```

Then add its service provider, and your scripts, in `src/app.rs`:

```rust
use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel_agi::RegistersAgi;

# mod routes { pub mod agi { pub fn routes(_: &mut laravel_agi::AgiRouter) {} } }
pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_providers(|providers| {
            providers.add(laravel_agi::service_provider());
        })
        .with_services(|app| {
            routes::agi::routes(app.agi());
        })
}
```

## Handling calls

A handler is an async function that takes the call, and up to six [services](https://laravel.com/rust/docs/container) as `Inject<T>`:

```rust
use std::time::Duration;

use laravel::container::Inject;
use laravel_agi::{Agi, AgiRouter};

# pub struct Customers;
# impl Customers { async fn find(&self, _: Option<&str>) -> laravel::Result<u64> { Ok(1) } }
pub async fn support(mut agi: Agi, customers: Inject<Customers>) -> laravel::Result<()> {
    let customer = customers.find(agi.request().caller_id()).await?;

    agi.answer().await?;
    agi.set_variable("CUSTOMER_ID", customer).await?;

    let choice = agi.get_data("support-menu", Duration::from_secs(5), 1).await?;
    agi.set_variable("QUEUE", if choice.digits == "1" { "sales" } else { "support" }).await?;

    Ok(())
}

// src/routes/agi.rs
pub fn routes(agi: &mut AgiRouter) {
    agi.script("support", support);
}
```

Commands without a method of their own go through `agi.command("SAY PHONETIC", ["asterisk", ""])`.

Asterisk can then run the handler in either of two ways.

### FastAGI

Start the server:

```shell
laravel agi:serve
```

Then call it from `extensions.conf`. Read the query string with `agi.request().query("lang")`:

```ini
exten => 100,1,AGI(agi://127.0.0.1:4573/support?lang=es)
 same => n,Queue(${QUEUE})
```

| Variable | What it sets | Default |
| --- | --- | --- |
| `FASTAGI_HOST` | The address to listen on | `127.0.0.1` |
| `FASTAGI_PORT` | The port to listen on | `4573` |
| `FASTAGI_MAX_CONNECTIONS` | How many calls to handle at the same time | `1000` |

Calls over the limit are refused, and the dialplan continues.

FastAGI has no authentication. If Asterisk is on another machine, bind to a private address and restrict the port with a firewall.

### AGI

When both share a machine, Asterisk can start your application for each call instead. Laravel reads `.env` from the directory it starts in, so use a small script:

```shell
#!/bin/sh
cd /var/www/app && exec ./app agi:run "$@"
```

Extra arguments are in `agi.request().arguments()`:

```ini
exten => 100,1,AGI(/var/www/app/agi.sh,support,es)
```

The handler owns standard output, so don't print to it. Logs go to standard error by default.

### Hangups and errors

When the caller hangs up, commands that need the channel fail with `AgiError::Hangup`. Return it with `?`, and the handler ends without an error report. To save something first, catch it:

```rust
# use std::time::Duration;
# use laravel_agi::Agi;
# async fn save(_: &str) -> laravel::Result<()> { Ok(()) }
pub async fn voicemail(mut agi: Agi) -> laravel::Result<()> {
    agi.answer().await?;

    match agi.record_file("/tmp/message", "wav", "#", Duration::from_secs(60), None).await {
        Err(error) if !error.is_hangup() => return Err(error.into()),
        _ => save("/tmp/message.wav").await,
    }
}
```

`AGISIGHUP=no` isn't needed for FastAGI. Asterisk's hangup notice is told apart from the replies.

Any other error is reported to your Laravel log and ends the script. Asterisk then continues with the next dialplan step and still sets `AGISTATUS` to `SUCCESS`, so set a channel variable when the dialplan needs to know that a handler finished.

## Asterisk Manager Interface (AMI)

Set the credentials of a `manager.conf` user:

```ini
AMI_HOST=127.0.0.1
AMI_PORT=5038
AMI_USER=laravel
AMI_SECRET=secret
AMI_TIMEOUT=10
```

### Sending actions

```rust
use laravel::container::Inject;
use laravel_agi::{Action, Ami};

pub async fn call_customer(ami: Inject<Ami>) -> laravel::Result<()> {
    ami.send(
        Action::new("Originate")
            .with("Channel", "PJSIP/100")
            .with("Context", "default")
            .with("Exten", "200")
            .with("Priority", 1)
            .with("Variable", "ORDER_ID=42")
            .with("Variable", "LANG=es")
            .with("Async", true),
    )
    .await?;

    let version = ami.command("core show version").await?;

    Ok(())
}
```

Actions that return a list, such as `CoreShowChannels`, have it in the response's `events`.

The client connects on first use, and again when the connection was lost. It never sends an action twice: after `AmiError::TimedOut` or `AmiError::Disconnected`, check whether the action ran before you repeat it.

### Receiving events

```shell
laravel ami:listen
```

```rust
use laravel::event::{Event, listener};
use laravel_agi::AmiEventReceived;

#[listener]
pub async fn log_hangup(event: Event<AmiEventReceived>) {
    if event.name == "Hangup" {
        tracing::info!(channel = event.message.get("Channel"), "Call ended");
    }
}
# fn main() {}
```

Listeners run one at a time inside the command, so queue any slow work. The command exits with an error when it loses Asterisk, so run it under a process manager that restarts it.

## Running in production

Example Supervisor configuration:

```ini
[program:agi-serve]
command=/var/www/app/app agi:serve
directory=/var/www/app
user=www-data
autorestart=true
stopwaitsecs=3600

[program:ami-listen]
command=/var/www/app/app ami:listen
directory=/var/www/app
user=www-data
autorestart=true
```

On `SIGTERM`, `agi:serve` stops accepting calls and waits for the active ones to end. Set `stopwaitsecs` to longer than your longest call. A second `SIGTERM` ends them at once. Restart the server when you deploy.

## Testing your handlers

```rust
use laravel_agi::{Agi, FakeAgi};
# async fn support(mut agi: Agi) -> laravel::Result<()> {
#     let choice = agi.get_data("support-menu", std::time::Duration::from_secs(5), 1).await?;
#     agi.set_variable("QUEUE", if choice.digits == "1" { "sales" } else { "support" }).await?;
#     Ok(())
# }

#[laravel::test]
async fn callers_who_press_1_go_to_sales() {
    let call = FakeAgi::new()
        .with("agi_callerid", "8095550100")
        .enters("GET DATA support-menu", "1");

    support(call.agi()).await.unwrap();

    call.assert_sent("SET VARIABLE QUEUE sales");
}
# fn main() {}
```

`hangs_up_on("GET DATA")` tests what happens when the caller leaves. For AMI, swap the client with `let ami = app.swap(Ami::fake())`, and check `ami.sent()`.

## Using it without Laravel's commands

`laravel_agi::agi` has no Laravel in it. `Agi::connect` runs a session over any pair of Tokio byte streams.

## Contributing

```shell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`cargo run --example demo agi:serve` starts a small application to try with a real Asterisk.

## License

MIT. See [LICENSE.md](LICENSE.md).
