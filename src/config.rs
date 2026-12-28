use std::fmt;

use laravel::config::Section;
use laravel::time::ExactDuration;

/// Where `agi:serve` listens.
#[derive(Clone, Debug, Section)]
pub struct FastAgiConfig {
    /// The address to listen on. FastAGI has no authentication, so nothing but Asterisk should be
    /// able to reach it.
    #[env("FASTAGI_HOST", default = "127.0.0.1")]
    pub host: String,

    /// The port to listen on.
    #[env("FASTAGI_PORT", default = 4573)]
    pub port: u16,

    /// How many calls to handle at the same time. More calls are refused, and go on in the
    /// dialplan.
    #[env("FASTAGI_MAX_CONNECTIONS", default = 1000)]
    pub max_connections: usize,
}

/// The `manager.conf` user that [`Ami`](crate::Ami) logs in with.
#[derive(Clone, Section)]
pub struct AmiConfig {
    /// The address of Asterisk.
    #[env("AMI_HOST", default = "127.0.0.1")]
    pub host: String,

    /// The port of the manager interface.
    #[env("AMI_PORT", default = 5038)]
    pub port: u16,

    /// The name of the user.
    #[env("AMI_USER", default = "")]
    pub username: String,

    /// The user's secret.
    #[env("AMI_SECRET", default = "")]
    pub secret: String,

    /// How long to wait for a connection, and for each response.
    #[env("AMI_TIMEOUT", seconds, default = 10)]
    pub timeout: ExactDuration,
}

impl fmt::Debug for AmiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AmiConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}
