use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use super::connection::Connection;
use super::{Action, AmiError, Events, Message, Response};
use crate::config::AmiConfig;

/// Sends actions to Asterisk. Inject it with `Inject<Ami>`.
///
/// It connects on first use, and connects again when the connection was lost. Actions are sent one
/// at a time.
///
/// ```no_run
/// use laravel::container::Inject;
/// use laravel_agi::{Action, Ami};
///
/// async fn call_customer(ami: Inject<Ami>) -> laravel::Result<()> {
///     ami.send(
///         Action::new("Originate")
///             .with("Channel", "PJSIP/100")
///             .with("Context", "default")
///             .with("Exten", "200")
///             .with("Priority", 1)
///             .with("Variable", "ORDER_ID=42")
///             .with("Async", true),
///     )
///     .await?;
///
///     Ok(())
/// }
/// ```
#[derive(Debug)]
pub struct Ami(Mode);

#[derive(Debug)]
enum Mode {
    Live { config: AmiConfig, connection: tokio::sync::Mutex<Option<Box<Connection>>> },
    Fake(Mutex<Fake>),
}

#[derive(Debug, Default)]
struct Fake {
    sent: Vec<Action>,
    responses: Vec<(String, VecDeque<Response>)>,
}

impl Ami {
    /// Create a client. It doesn't connect yet.
    #[must_use]
    pub fn new(config: AmiConfig) -> Self {
        Self(Mode::Live { config, connection: tokio::sync::Mutex::default() })
    }

    /// Create a client that records actions instead of sending them. Every action succeeds.
    #[must_use]
    pub fn fake() -> Self {
        Self(Mode::Fake(Mutex::default()))
    }

    /// Send an action, and wait for Asterisk's response.
    ///
    /// # Errors
    ///
    /// Fails when Asterisk can't be reached, rejects the login or the action, or doesn't answer
    /// in time. An action is never sent twice, so after a timeout or a lost connection, check
    /// whether it ran before you send it again.
    pub async fn send(&self, action: Action) -> Result<Response, AmiError> {
        let (config, connection) = match &self.0 {
            Mode::Live { config, connection } => (config, connection),
            Mode::Fake(fake) => return Ok(fake.lock().unwrap_or_else(PoisonError::into_inner).answer(action)),
        };

        // The connection goes back only after a whole exchange, so an abandoned one is closed...
        let mut slot = connection.lock().await;
        let mut connection = match slot.take() {
            Some(connection) if !connection.is_closed() => connection,
            _ => Box::new(Connection::open(config, false).await?),
        };

        let result = connection.send(&action).await;
        if matches!(result, Ok(_) | Err(AmiError::Failed { .. } | AmiError::InvalidField(_))) {
            *slot = Some(connection);
        }

        result
    }

    /// Run a command of the Asterisk console, such as `core show channels`, and return its output.
    ///
    /// # Errors
    ///
    /// Fails like [`send`](Self::send).
    pub async fn command(&self, command: &str) -> Result<String, AmiError> {
        let response = self.send(Action::new("Command").with("Command", command)).await?;

        Ok(response.message.get_all("Output").collect::<Vec<_>>().join("\n"))
    }

    /// Open a connection of its own that receives events. The `ami:listen` command does this, and
    /// dispatches each one as an [`AmiEventReceived`](crate::AmiEventReceived).
    ///
    /// # Errors
    ///
    /// Fails when Asterisk can't be reached or rejects the login.
    ///
    /// # Panics
    ///
    /// Panics on a [`fake`](Self::fake), which has no events.
    pub async fn events(&self) -> Result<Events, AmiError> {
        match &self.0 {
            Mode::Live { config, .. } => Connection::open(config, true).await.map(Events::new),
            Mode::Fake(_) => panic!("a fake `Ami` has no events; dispatch `AmiEventReceived` in the test instead"),
        }
    }

    /// Set the response that a fake gives to an action. Call it again to queue responses. The last
    /// one is then repeated.
    ///
    /// # Panics
    ///
    /// Panics when this isn't a [`fake`](Self::fake).
    #[must_use]
    pub fn respond(self, action: &str, response: Response) -> Self {
        let mut fake = self.expect_fake();
        match fake.responses.iter_mut().find(|(name, _)| name == action) {
            Some((_, responses)) => responses.push_back(response),
            None => fake.responses.push((action.to_owned(), VecDeque::from([response]))),
        }
        drop(fake);
        self
    }

    /// The actions that a fake recorded, in order.
    ///
    /// # Panics
    ///
    /// Panics when this isn't a [`fake`](Self::fake).
    #[must_use]
    pub fn sent(&self) -> Vec<Action> {
        self.expect_fake().sent.clone()
    }

    fn expect_fake(&self) -> std::sync::MutexGuard<'_, Fake> {
        match &self.0 {
            Mode::Fake(fake) => fake.lock().unwrap_or_else(PoisonError::into_inner),
            Mode::Live { .. } => panic!("this `Ami` isn't a fake"),
        }
    }
}

impl Fake {
    fn answer(&mut self, action: Action) -> Response {
        let queued = self.responses.iter_mut().find(|(name, _)| name == action.name());
        let response = match queued {
            Some((_, responses)) if responses.len() > 1 => responses.pop_front().unwrap_or_default(),
            Some((_, responses)) => responses[0].clone(),
            None => Response { message: Message::new([("Response", "Success")]), events: Vec::new() },
        };
        self.sent.push(action);

        response
    }
}
