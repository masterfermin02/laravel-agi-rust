use laravel::Application;
use laravel::config::Section;
use laravel::console::{Console, Signal, command};
use laravel::container::Inject;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::agi::Agi;
use crate::ami::Ami;
use crate::config::FastAgiConfig;
use crate::events::AmiEventReceived;
use crate::router::AgiRouter;
use crate::server::{self, Stop};

/// Start the FastAGI server.
#[command("agi:serve", long_running)]
pub(crate) async fn serve(
    /// The address to listen on.
    #[arg(long)]
    host: Option<String>,
    /// The port to listen on.
    #[arg(long)]
    port: Option<u16>,
    /// How many calls to handle at the same time.
    #[arg(long)]
    max_connections: Option<usize>,
    app: &Application,
    config: Section<FastAgiConfig>,
    router: Inject<AgiRouter>,
    console: &mut Console,
) -> laravel::Result<()> {
    let host = host.unwrap_or_else(|| config.host.clone());
    let listener = TcpListener::bind((host.as_str(), port.unwrap_or(config.port))).await?;
    let stop = trap_stop(console)?;

    console.info(format!("FastAGI server listening on [agi://{}].", listener.local_addr()?));

    server::serve(listener, app, router, max_connections.unwrap_or(config.max_connections), stop).await;

    Ok(())
}

/// Handle one AGI call over standard input and output.
#[command("agi:run")]
pub(crate) async fn run(
    /// The AGI script to run.
    script: String,
    /// Values for the handler.
    arguments: Vec<String>,
    router: Inject<AgiRouter>,
    console: &mut Console,
) -> laravel::Result<()> {
    // Asterisk sends SIGHUP when the caller hangs up. Commands then fail, which ends the handler...
    #[cfg(unix)]
    console.trap(Signal::Hangup, |_| {})?;

    let mut agi = Agi::connect(tokio::io::stdin(), tokio::io::stdout()).await?;
    agi.request_mut().set_arguments(arguments);

    server::run(&router, &script, agi).await
}

/// Dispatch a Laravel event for every Asterisk manager event.
#[command("ami:listen", long_running)]
pub(crate) async fn listen(app: &Application, ami: Inject<Ami>, console: &mut Console) -> laravel::Result<()> {
    let mut stop = trap_stop(console)?;
    let mut events = ami.events().await?;

    console.info("Listening for Asterisk events.");

    loop {
        let message = tokio::select! {
            message = events.next() => message?,
            () = server::reached(&mut stop, Stop::Gracefully) => return Ok(()),
        };

        app.scope(async || {
            if let Err(error) = AmiEventReceived::new(message).dispatch().await {
                laravel::report(error);
            }
        })
        .await;
    }
}

/// Stop gracefully on the first signal, and at once on the second.
fn trap_stop(console: &Console) -> laravel::Result<watch::Receiver<Stop>> {
    let (sender, receiver) = watch::channel(Stop::No);
    let signals = [
        Signal::Interrupt,
        #[cfg(unix)]
        Signal::Terminate,
    ];

    console.trap(signals, move |_| {
        sender.send_modify(|stop| {
            *stop = if *stop == Stop::No { Stop::Gracefully } else { Stop::Now };
        });
    })?;

    Ok(receiver)
}
