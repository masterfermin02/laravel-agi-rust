use std::collections::BTreeMap;

use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _};

use super::AgiError;

/// The most bytes that the variables at the start of a session may take.
const MAX_BYTES: u64 = 64 * 1024;

/// What Asterisk says about the call when a session starts.
#[derive(Clone, Debug, Default)]
pub struct Request {
    variables: BTreeMap<String, String>,
    script: String,
    query: Vec<(String, String)>,
    arguments: Vec<String>,
}

impl Request {
    /// Build a request from AGI variables, such as `agi_callerid`.
    pub fn new<K: Into<String>, V: Into<String>>(variables: impl IntoIterator<Item = (K, V)>) -> Self {
        let variables: BTreeMap<String, String> =
            variables.into_iter().map(|(name, value)| (name.into(), value.into())).collect();

        // For agi://host/ivr/menu?lang=es, Asterisk sends "ivr/menu?lang=es"...
        let target = variables.get("agi_network_script").map_or("", String::as_str);
        let (script, query) = target.split_once('?').unwrap_or((target, ""));
        let script = script.trim_matches('/').to_owned();
        let query = form_urlencoded::parse(query.as_bytes()).into_owned().collect();
        let arguments = (1..).map_while(|n| variables.get(&format!("agi_arg_{n}")).cloned()).collect();

        Self { variables, script, query, arguments }
    }

    pub(super) async fn read(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Self, AgiError> {
        let mut reader = reader.take(MAX_BYTES);
        let mut variables = Vec::new();

        loop {
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).await?;
            if line.last() != Some(&b'\n') {
                return Err(if reader.limit() == 0 {
                    AgiError::Protocol("the AGI variables are too long".to_owned())
                } else {
                    AgiError::Disconnected
                });
            }

            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                return Ok(Self::new(variables));
            }

            match line.split_once(':') {
                Some((name, value)) if name.starts_with("agi_") => {
                    variables.push((name.to_owned(), value.strip_prefix(' ').unwrap_or(value).to_owned()));
                }
                _ => return Err(AgiError::Protocol(line.to_owned())),
            }
        }
    }

    /// An AGI variable by its full name, such as `agi_context`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.variables.get(name).map(String::as_str)
    }

    /// The path in the FastAGI URL, such as `ivr/menu` for `agi://host/ivr/menu?lang=es`.
    #[must_use]
    pub fn script(&self) -> &str {
        &self.script
    }

    /// A value from the query string of the FastAGI URL.
    #[must_use]
    pub fn query(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// The arguments that follow the script in the dialplan's `AGI()`.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    pub(crate) fn set_arguments(&mut self, arguments: Vec<String>) {
        self.arguments = arguments;
    }

    /// The caller's number, or `None` when it's withheld.
    #[must_use]
    pub fn caller_id(&self) -> Option<&str> {
        self.known("agi_callerid")
    }

    /// The caller's name, if the call has one.
    #[must_use]
    pub fn caller_name(&self) -> Option<&str> {
        self.known("agi_calleridname")
    }

    /// The name of the channel, such as `PJSIP/100-00000001`.
    #[must_use]
    pub fn channel(&self) -> &str {
        self.get("agi_channel").unwrap_or_default()
    }

    /// The channel's unique ID.
    #[must_use]
    pub fn unique_id(&self) -> &str {
        self.get("agi_uniqueid").unwrap_or_default()
    }

    /// The dialplan extension that the call is in.
    #[must_use]
    pub fn extension(&self) -> &str {
        self.get("agi_extension").unwrap_or_default()
    }

    fn known(&self, name: &str) -> Option<&str> {
        self.get(name).filter(|value| !value.is_empty() && *value != "unknown")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_the_variables_script_and_parameters() {
        let mut input: &[u8] = b"agi_network: yes\nagi_network_script: ivr/menu?lang=es&name=Jos%C3%A9+P\n\
            agi_callerid: 8095550100\nagi_calleridname: unknown\nagi_arg_1: a: b\nagi_arg_2: \n\n200 rest";
        let request = Request::read(&mut input).await.unwrap();

        assert_eq!(request.script(), "ivr/menu");
        assert_eq!(request.query("lang"), Some("es"));
        assert_eq!(request.query("name"), Some("José P"));
        assert_eq!(request.query("missing"), None);
        assert_eq!(request.caller_id(), Some("8095550100"));
        assert_eq!(request.caller_name(), None);
        assert_eq!(request.arguments(), ["a: b", ""]);
        assert_eq!(input, b"200 rest");
    }

    #[tokio::test]
    async fn refuses_other_protocols_and_endless_input() {
        let mut http: &[u8] = b"GET / HTTP/1.1\r\n\r\n";
        assert!(matches!(Request::read(&mut http).await, Err(AgiError::Protocol(_))));

        let endless = vec![b'a'; 100_000];
        assert!(matches!(Request::read(&mut endless.as_slice()).await, Err(AgiError::Protocol(_))));

        let mut cut: &[u8] = b"agi_network: yes\n";
        assert!(matches!(Request::read(&mut cut).await, Err(AgiError::Disconnected)));
    }
}
