use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use super::{Agi, Request};

/// A stand-in for Asterisk that lets tests run a handler without a call.
///
/// It answers every command with `result=0`, unless the test sets up another reply. Prefixes are
/// matched against the command as it's sent, where arguments with spaces are in double quotes.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// use laravel_agi::{Agi, FakeAgi};
///
/// async fn greet(mut agi: Agi) -> laravel::Result<()> {
///     agi.answer().await?;
///     agi.set_variable("GREETING", "Good morning").await?;
///
///     Ok(())
/// }
///
/// let fake = FakeAgi::new();
/// greet(fake.agi()).await.unwrap();
///
/// fake.assert_sent("ANSWER");
/// fake.assert_sent(r#"SET VARIABLE GREETING "Good morning""#);
/// # }
/// ```
#[derive(Clone, Debug, Default)]
pub struct FakeAgi {
    request: Vec<(String, String)>,
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    commands: Vec<String>,
    replies: Vec<(String, VecDeque<String>)>,
    hangup_on: Option<String>,
    hung_up: bool,
}

impl FakeAgi {
    /// Create a call from an unknown caller.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set an AGI variable, such as `agi_callerid`.
    #[must_use]
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.request.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Set the result of commands that start with `prefix`.
    ///
    /// Call it again with the same prefix to queue results. The last one is then repeated.
    #[must_use]
    pub fn reply(self, prefix: &str, result: impl std::fmt::Display) -> Self {
        self.push(prefix, format!("200 result={result}"))
    }

    /// Set the digits that the caller enters when a command such as `GET DATA` asks for them.
    #[must_use]
    pub fn enters(self, prefix: &str, digits: &str) -> Self {
        self.reply(prefix, digits)
    }

    /// Set the digit that the caller presses during a command such as `STREAM FILE`.
    #[must_use]
    pub fn presses(self, prefix: &str, digit: char) -> Self {
        self.reply(prefix, u32::from(digit))
    }

    /// Set the value of a channel variable that the handler reads.
    #[must_use]
    pub fn variable(self, name: &str, value: &str) -> Self {
        self.push(&format!("GET VARIABLE {name}"), format!("200 result=1 ({value})"))
    }

    /// Hang up when a command that starts with `prefix` runs.
    #[must_use]
    pub fn hangs_up_on(self, prefix: &str) -> Self {
        self.state().hangup_on = Some(prefix.to_owned());
        self
    }

    fn push(self, prefix: &str, line: String) -> Self {
        let mut state = self.state();
        match state.replies.iter_mut().find(|(known, _)| known == prefix) {
            Some((_, lines)) => lines.push_back(line),
            None => state.replies.push((prefix.to_owned(), VecDeque::from([line]))),
        }
        drop(state);
        self
    }

    /// Start the call, and return the session to pass to a handler. It needs a Tokio runtime,
    /// which `#[laravel::test]` provides to async tests.
    #[must_use]
    pub fn agi(&self) -> Agi {
        let (handler, asterisk) = tokio::io::duplex(64 * 1024);
        let (from_handler, mut to_handler) = tokio::io::split(asterisk);

        let fake = self.clone();
        tokio::spawn(async move {
            let mut commands = BufReader::new(from_handler).lines();
            while let Ok(Some(command)) = commands.next_line().await {
                if to_handler.write_all(fake.answer(command).as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        let (reader, writer) = tokio::io::split(handler);
        let request = Request::new(self.request.iter().cloned());

        Agi::with_request(request, reader, writer)
    }

    fn answer(&self, command: String) -> String {
        let mut state = self.state();
        let notice = if !state.hung_up && state.hangup_on.as_ref().is_some_and(|prefix| command.starts_with(prefix)) {
            state.hung_up = true;
            "HANGUP\n"
        } else {
            ""
        };

        let reply = if state.hung_up {
            "511 Command Not Permitted on a dead channel or intercept routine".to_owned()
        } else {
            match state.replies.iter_mut().find(|(prefix, _)| command.starts_with(prefix.as_str())) {
                Some((_, lines)) if lines.len() > 1 => lines.pop_front().unwrap_or_default(),
                Some((_, lines)) => lines[0].clone(),
                None => "200 result=0".to_owned(),
            }
        };
        state.commands.push(command);

        format!("{notice}{reply}\n")
    }

    /// The commands that were sent, in order.
    #[must_use]
    pub fn commands(&self) -> Vec<String> {
        self.state().commands.clone()
    }

    /// Assert that a command that starts with `prefix` was sent.
    ///
    /// # Panics
    ///
    /// Panics when it wasn't.
    #[track_caller]
    pub fn assert_sent(&self, prefix: &str) -> &Self {
        let commands = self.commands();
        assert!(
            commands.iter().any(|command| command.starts_with(prefix)),
            "the AGI command `{prefix}` was not sent. Sent: {commands:#?}"
        );
        self
    }

    /// Assert that no command that starts with `prefix` was sent.
    ///
    /// # Panics
    ///
    /// Panics when one was.
    #[track_caller]
    pub fn assert_not_sent(&self, prefix: &str) -> &Self {
        let commands = self.commands();
        assert!(
            !commands.iter().any(|command| command.starts_with(prefix)),
            "the AGI command `{prefix}` was sent. Sent: {commands:#?}"
        );
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
