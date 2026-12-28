use std::io;

/// Why an AGI command didn't succeed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AgiError {
    /// The caller hung up, so Asterisk no longer runs commands that need the channel.
    #[error("the caller hung up")]
    Hangup,

    /// Asterisk closed the connection.
    #[error("Asterisk closed the AGI connection")]
    Disconnected,

    /// Asterisk ran the command, and it failed. A sound file that doesn't exist is one cause.
    #[error("the AGI command `{0}` failed")]
    Failed(String),

    /// Asterisk doesn't have the command, or didn't accept its arguments.
    #[error("Asterisk rejected the AGI command `{command}`: {message}")]
    Rejected {
        /// The command as it was sent.
        command: String,
        /// What Asterisk answered.
        message: String,
    },

    /// An argument can't be sent, because it contains a line break or makes the command too long.
    #[error("invalid AGI argument: {0}")]
    InvalidArgument(&'static str),

    /// Asterisk sent something that isn't AGI.
    #[error("unexpected AGI data: {0:?}")]
    Protocol(String),

    /// The connection failed.
    #[error("the AGI connection failed")]
    Io(#[from] io::Error),
}

impl AgiError {
    /// Whether the call is over, which is a normal way for a handler to end.
    #[must_use]
    pub fn is_hangup(&self) -> bool {
        matches!(self, Self::Hangup | Self::Disconnected)
    }
}
