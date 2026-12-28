//! The Asterisk Gateway Interface: one [`Agi`] session for each call.
//!
//! Nothing in this module depends on Laravel. [`Agi::connect`] runs a session over any pair of
//! byte streams, such as a FastAGI socket or a process's standard input and output.

mod error;
mod fake;
mod reply;
mod request;
mod session;

pub use error::AgiError;
pub use fake::FakeAgi;
pub use reply::Reply;
pub use request::Request;
pub use session::{Agi, Digits};
