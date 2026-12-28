use std::time::Duration;

use md5::{Digest as _, Md5};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::{Action, AmiError, Message, Response};
use crate::config::AmiConfig;

/// The most bytes that one line may take.
const MAX_LINE: u64 = 1024 * 1024;

/// How long an event stream may be silent before it checks that Asterisk is still there.
const IDLE: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(super) struct Connection {
    stream: BufReader<TcpStream>,
    timeout: Duration,
    last_id: u64,
    /// What was read of the next message, so that an abandoned read loses nothing.
    line: Vec<u8>,
    message: Message,
}

impl Connection {
    pub(super) async fn open(config: &AmiConfig, events: bool) -> Result<Self, AmiError> {
        let limit = config.timeout.into();
        timeout(limit, Self::log_in(config, limit, events)).await.map_err(|_| AmiError::TimedOut)?
    }

    async fn log_in(config: &AmiConfig, timeout: Duration, events: bool) -> Result<Self, AmiError> {
        let stream = TcpStream::connect((config.host.as_str(), config.port))
            .await
            .map_err(|source| AmiError::Connect { address: format!("{}:{}", config.host, config.port), source })?;
        stream.set_nodelay(true)?;

        let mut connection =
            Self { stream: BufReader::new(stream), timeout, last_id: 0, line: Vec::new(), message: Message::default() };

        // The greeting is one line, such as "Asterisk Call Manager/11.0.0"...
        connection.read_line().await?;

        let rejected = |error| match error {
            AmiError::Failed { message, .. } => AmiError::Login(message),
            error => error,
        };

        // The challenge keeps the secret off the network...
        let challenge = Action::new("Challenge").with("AuthType", "MD5");
        let challenge = connection.exchange(&challenge).await.map_err(rejected)?;
        let mut hash = Md5::new();
        hash.update(challenge.get("Challenge").unwrap_or_default());
        hash.update(&config.secret);
        let key: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();

        let login = Action::new("Login")
            .with("AuthType", "MD5")
            .with("Username", &config.username)
            .with("Key", key)
            .with("Events", if events { "on" } else { "off" });
        connection.exchange(&login).await.map_err(rejected)?;

        Ok(connection)
    }

    /// Whether Asterisk closed the connection while it wasn't in use.
    pub(super) fn is_closed(&self) -> bool {
        // Nothing arrives between actions, so anything but "nothing yet" means it can't be used...
        !matches!(self.stream.get_ref().try_read(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    }

    pub(super) async fn send(&mut self, action: &Action) -> Result<Response, AmiError> {
        let limit = self.timeout;
        timeout(limit, self.exchange(action)).await.map_err(|_| AmiError::TimedOut)?
    }

    async fn exchange(&mut self, action: &Action) -> Result<Response, AmiError> {
        let id = self.write(action).await?;
        let is_ours = |message: &Message| message.get("ActionID") == Some(&id);

        let message = loop {
            let message = self.read_message().await?;
            if message.get("Response").is_some() && is_ours(&message) {
                break message;
            }
        };

        if message.get("Response") == Some("Error") {
            // A console command explains the error in its output...
            let reason = message.get("Output").or(message.get("Message")).unwrap_or("Asterisk gave no reason");
            return Err(AmiError::Failed { action: action.name().to_owned(), message: reason.to_owned() });
        }

        let mut events = Vec::new();
        if message.get("EventList").is_some_and(|list| list.eq_ignore_ascii_case("start")) {
            loop {
                let event = self.read_message().await?;
                if !is_ours(&event) {
                    continue;
                }
                if event.get("EventList").is_some_and(|list| !list.eq_ignore_ascii_case("start")) {
                    break;
                }
                events.push(event);
            }
        }

        Ok(Response { message, events })
    }

    async fn write(&mut self, action: &Action) -> Result<String, AmiError> {
        self.last_id += 1;
        let id = self.last_id.to_string();
        self.stream.get_mut().write_all(action.encode(&id)?.as_bytes()).await?;

        Ok(id)
    }

    async fn read_message(&mut self) -> Result<Message, AmiError> {
        loop {
            let line = self.read_line().await?;
            if !line.is_empty() {
                self.message.push_line(&line);
            } else if !self.message.0.is_empty() {
                return Ok(std::mem::take(&mut self.message));
            }
        }
    }

    async fn read_line(&mut self) -> Result<String, AmiError> {
        (&mut self.stream).take(MAX_LINE).read_until(b'\n', &mut self.line).await?;
        if self.line.last() != Some(&b'\n') {
            return Err(AmiError::Disconnected(None));
        }

        let line = String::from_utf8_lossy(&self.line).trim_end_matches(['\r', '\n']).to_owned();
        self.line.clear();

        Ok(line)
    }
}

/// The events that Asterisk sends, from [`Ami::events`](super::Ami::events).
#[derive(Debug)]
pub struct Events {
    connection: Connection,
    pinged: bool,
}

impl Events {
    pub(super) fn new(connection: Connection) -> Self {
        Self { connection, pinged: false }
    }

    /// Wait for the next event. Dropping the future early loses no events.
    ///
    /// # Errors
    ///
    /// Fails when the connection is lost, or when Asterisk stops answering.
    pub async fn next(&mut self) -> Result<Message, AmiError> {
        loop {
            let limit = if self.pinged { self.connection.timeout } else { IDLE };
            let Ok(message) = timeout(limit, self.connection.read_message()).await else {
                if self.pinged {
                    return Err(AmiError::TimedOut);
                }
                self.pinged = true;
                self.connection.write(&Action::new("Ping")).await?;
                continue;
            };

            self.pinged = false;
            let message = message?;
            if message.get("Event").is_some() {
                return Ok(message);
            }
        }
    }
}
