//! The Asterisk Manager Interface: [`Ami`] sends actions, and [`Events`] receives events.

mod client;
mod connection;
mod message;

pub use client::Ami;
pub use connection::Events;
pub use message::{Action, Message, Response};

/// Why an action or an event stream failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AmiError {
    /// Asterisk can't be reached.
    #[error("unable to reach the Asterisk manager at {address}")]
    Connect {
        /// The address that was tried.
        address: String,
        /// Why it failed.
        source: std::io::Error,
    },

    /// Asterisk refused the username or the secret.
    #[error("the Asterisk manager rejected the login: {0}")]
    Login(String),

    /// Asterisk answered the action with an error.
    #[error("the AMI action `{action}` failed: {message}")]
    Failed {
        /// The name of the action.
        action: String,
        /// What Asterisk answered.
        message: String,
    },

    /// Asterisk didn't answer in time. The action may still have run.
    #[error("the Asterisk manager didn't answer in time")]
    TimedOut,

    /// The connection was lost. An action that was being sent may still have run.
    #[error("the connection to the Asterisk manager was lost")]
    Disconnected(#[source] Option<std::io::Error>),

    /// A field contains a line break, which would add fields to the action.
    #[error("the AMI field `{0}` contains a line break")]
    InvalidField(String),
}

impl From<std::io::Error> for AmiError {
    fn from(error: std::io::Error) -> Self {
        Self::Disconnected(Some(error))
    }
}
