use super::AmiError;

/// An action for Asterisk, such as `Originate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    name: String,
    fields: Vec<(String, String)>,
}

impl Action {
    /// Start an action by its name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), fields: Vec::new() }
    }

    /// Add a field. A field such as `Variable` can be added more than once.
    #[must_use]
    pub fn with(mut self, name: impl Into<String>, value: impl ToString) -> Self {
        self.fields.push((name.into(), value.to_string()));
        self
    }

    /// The action's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The first value of a field, whatever the case of its name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        first(&self.fields, name)
    }

    pub(super) fn encode(&self, id: &str) -> Result<String, AmiError> {
        let mut text = String::new();
        let own = [("Action", self.name.as_str()), ("ActionID", id)];
        let fields = self.fields.iter().map(|(name, value)| (name.as_str(), value.as_str()));

        for (name, value) in own.into_iter().chain(fields) {
            if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
                return Err(AmiError::InvalidField(name.to_owned()));
            }
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        text.push_str("\r\n");

        Ok(text)
    }
}

/// The fields of an event or a response, in the order that Asterisk sent them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message(pub(super) Vec<(String, String)>);

impl Message {
    /// Build a message from its fields, such as to test an event listener.
    pub fn new<K: Into<String>, V: Into<String>>(fields: impl IntoIterator<Item = (K, V)>) -> Self {
        Self(fields.into_iter().map(|(name, value)| (name.into(), value.into())).collect())
    }

    /// The first value of a field, whatever the case of its name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        first(&self.0, name)
    }

    /// Every value of a field that can appear more than once, such as `Output`.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.0.iter().filter(move |(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// Every field and its value.
    pub fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub(super) fn push_line(&mut self, line: &str) {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        self.0.push((name.to_owned(), value.strip_prefix(' ').unwrap_or(value).to_owned()));
    }
}

/// Asterisk's answer to an action.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    /// The fields of the response, such as `Message`.
    pub message: Message,
    /// The events that an action such as `CoreShowChannels` lists its results in.
    pub events: Vec<Message>,
}

impl Response {
    /// The first value of a field of the response.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.message.get(name)
    }
}

fn first<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_repeated_fields() {
        let action = Action::new("Originate").with("Variable", "A=1").with("Variable", "B=x: y").with("Priority", 1);

        assert_eq!(
            action.encode("7").unwrap(),
            "Action: Originate\r\nActionID: 7\r\nVariable: A=1\r\nVariable: B=x: y\r\nPriority: 1\r\n\r\n"
        );
    }

    #[test]
    fn refuses_line_breaks() {
        for action in [
            Action::new("Ping\r\nAction: Logoff"),
            Action::new("Ping").with("Channel", "a\nb"),
            Action::new("Ping").with("Channel\r\nX", "a"),
        ] {
            assert!(matches!(action.encode("1"), Err(AmiError::InvalidField(_))));
        }
    }
}
