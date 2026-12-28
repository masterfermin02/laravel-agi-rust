use laravel::event::Event;

use crate::ami::Message;

/// Dispatched by `ami:listen` for every event that Asterisk sends.
///
/// ```
/// use laravel::event::{Event, listener};
/// use laravel_agi::AmiEventReceived;
///
/// #[listener]
/// pub async fn log_hangup(event: Event<AmiEventReceived>) {
///     if event.name == "Hangup" {
///         tracing::info!(channel = event.message.get("Channel"), "Call ended");
///     }
/// }
/// # fn main() {}
/// ```
#[derive(Clone, Debug, Event)]
pub struct AmiEventReceived {
    /// The name of the event as Asterisk sends it, such as `Hangup`.
    pub name: String,
    /// Every field of the event.
    pub message: Message,
}

impl AmiEventReceived {
    /// Create the event from the message that Asterisk sent.
    #[must_use]
    pub fn new(message: Message) -> Self {
        Self { name: message.get("Event").unwrap_or_default().to_owned(), message }
    }
}
