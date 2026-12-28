use std::time::Duration;

use laravel::Application;
use laravel::container::Inject;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::agi::{Agi, AgiError};
use crate::router::AgiRouter;

/// How long a new connection may take to send the AGI variables.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// How far a server is in stopping.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub(crate) enum Stop {
    No,
    /// Accept no calls, and wait for the active ones.
    Gracefully,
    /// End the active calls too.
    Now,
}

/// Wait until the server is told to stop, or to stop faster.
pub(crate) async fn reached(stop: &mut watch::Receiver<Stop>, level: Stop) {
    let _ = stop.wait_for(|stop| *stop >= level).await;
}

/// Serve calls until `stop` asks to stop. Each call runs in an application context of its own.
pub(crate) async fn serve(
    listener: TcpListener,
    app: &Application,
    router: Inject<AgiRouter>,
    max_connections: usize,
    mut stop: watch::Receiver<Stop>,
) {
    let mut calls = JoinSet::new();

    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            Some(ended) = calls.join_next() => {
                log_panic(ended);
                continue;
            }
            () = reached(&mut stop, Stop::Gracefully) => break,
        };

        match accepted {
            Ok(_) if calls.len() >= max_connections => {
                tracing::warn!(max_connections, "Refused a call, because too many are active");
            }
            Ok((stream, _)) => {
                let (app, router) = (app.clone(), router.clone());
                calls.spawn(async move { app.scope(async || answer(stream, &router).await).await });
            }
            // Such as when the process has too many open files...
            Err(error) => {
                tracing::error!(%error, "Unable to accept a call");
                sleep(Duration::from_millis(100)).await;
            }
        }
    }

    drop(listener);

    loop {
        tokio::select! {
            ended = calls.join_next() => match ended {
                Some(ended) => log_panic(ended),
                None => return,
            },
            () = reached(&mut stop, Stop::Now) => {
                calls.shutdown().await;
                return;
            }
        }
    }
}

async fn answer(stream: TcpStream, router: &AgiRouter) {
    let agi = match timeout(HANDSHAKE, connect(stream)).await {
        Ok(Ok(agi)) => agi,
        Ok(Err(error)) => {
            tracing::debug!(%error, "Ignored a connection that isn't a call");
            return;
        }
        Err(_) => {
            tracing::debug!("Ignored a connection that sent no call");
            return;
        }
    };

    let script = agi.request().script().to_owned();
    if let Err(error) = run(router, &script, agi).await {
        laravel::report(error);
    }
}

async fn connect(stream: TcpStream) -> Result<Agi, AgiError> {
    stream.set_nodelay(true)?;
    let (reader, writer) = stream.into_split();

    Agi::connect(reader, writer).await
}

/// Run a script, where a hangup is a normal end.
pub(crate) async fn run(router: &AgiRouter, script: &str, agi: Agi) -> laravel::Result<()> {
    laravel::context::add("agi_script", script.to_owned());
    laravel::context::add("agi_channel", agi.request().channel().to_owned());

    match router.dispatch(script, agi).await {
        Err(error) if error.downcast_ref::<AgiError>().is_some_and(AgiError::is_hangup) => {
            tracing::debug!("The caller hung up");
            Ok(())
        }
        result => result,
    }
}

fn log_panic(ended: Result<(), tokio::task::JoinError>) {
    if let Err(error) = ended {
        tracing::error!(%error, "An AGI handler panicked");
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    use super::*;
    use crate::router::RegistersAgi as _;

    fn create() -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_providers(|providers| {
                providers.add(crate::service_provider());
            })
            .with_services(|app| {
                app.agi()
                    .script("answer", async |mut agi: Agi| Ok(agi.answer().await?))
                    .script("panic", async |_: Agi| panic!("the handler failed"));
            })
            .create()
    }

    struct Server {
        address: std::net::SocketAddr,
        stop: watch::Sender<Stop>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn start(app: &Application, max_connections: usize) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, receiver) = watch::channel(Stop::No);
        let (app, router) = (app.clone(), app.resolve::<AgiRouter>().await);
        let task = tokio::spawn(async move { serve(listener, &app, router, max_connections, receiver).await });

        Server { address, stop, task }
    }

    async fn call(server: &Server, script: &str) -> BufReader<TcpStream> {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        let headers = format!("agi_network: yes\nagi_network_script: {script}\n\n");
        stream.write_all(headers.as_bytes()).await.unwrap();

        BufReader::new(stream)
    }

    /// The next command, or an empty string when the server closed the connection.
    async fn command(call: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(5), call.read_line(&mut line)).await.expect("the server is stuck");
        if read.is_err() { String::new() } else { line }
    }

    #[laravel::test(app = create)]
    async fn serves_calls_at_the_same_time(app: Application) {
        let server = start(&app, 10).await;
        let (mut first, mut second) = (call(&server, "answer").await, call(&server, "answer").await);

        for call in [&mut second, &mut first] {
            assert_eq!(command(call).await, "ANSWER\n");
            call.write_all(b"200 result=0\n").await.unwrap();
            assert_eq!(command(call).await, "");
        }
    }

    #[laravel::test(app = create)]
    async fn survives_bad_calls(app: Application) {
        let server = start(&app, 10).await;

        for script in ["panic", "missing"] {
            assert_eq!(command(&mut call(&server, script).await).await, "");
        }
        let mut http = TcpStream::connect(server.address).await.unwrap();
        http.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        assert_eq!(command(&mut BufReader::new(http)).await, "");

        assert_eq!(command(&mut call(&server, "answer").await).await, "ANSWER\n");
    }

    #[laravel::test(app = create)]
    async fn refuses_calls_over_the_limit(app: Application) {
        let server = start(&app, 1).await;
        let mut active = call(&server, "answer").await;
        command(&mut active).await;

        assert_eq!(command(&mut call(&server, "answer").await).await, "");

        active.write_all(b"200 result=0\n").await.unwrap();
        command(&mut active).await;
        assert_eq!(command(&mut call(&server, "answer").await).await, "ANSWER\n");
    }

    #[laravel::test(app = create)]
    async fn stops_after_the_active_calls(app: Application) {
        let server = start(&app, 10).await;
        let mut active = call(&server, "answer").await;
        command(&mut active).await;

        server.stop.send(Stop::Gracefully).unwrap();
        while TcpStream::connect(server.address).await.is_ok() {
            sleep(Duration::from_millis(5)).await;
        }
        assert!(!server.task.is_finished());

        active.write_all(b"200 result=0\n").await.unwrap();
        timeout(Duration::from_secs(5), server.task).await.unwrap().unwrap();
    }

    #[laravel::test(app = create)]
    async fn stops_at_once_when_told_twice(app: Application) {
        let server = start(&app, 10).await;
        let mut active = call(&server, "answer").await;
        command(&mut active).await;

        server.stop.send(Stop::Gracefully).unwrap();
        server.stop.send(Stop::Now).unwrap();

        timeout(Duration::from_secs(5), server.task).await.unwrap().unwrap();
        assert_eq!(command(&mut active).await, "");
    }
}
