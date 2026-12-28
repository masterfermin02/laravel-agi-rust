use super::AgiError;

/// Asterisk's reply to a command it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// The text after `result=`. It's text because it may hold digits such as `0042` or `12*`.
    pub result: String,
    /// The text in parentheses, such as a variable's value.
    pub data: Option<String>,
    /// The sample that playback or a recording stopped at.
    pub end_position: Option<u64>,
}

impl Reply {
    /// Whether `text` is a whole reply. A variable's value, or a usage message, may span lines.
    pub(super) fn is_complete(text: &str) -> bool {
        if text.starts_with("520-") {
            return text.lines().skip(1).any(|line| line.starts_with("520 "));
        }

        !(text.starts_with("200 ") && text.contains(" (")) || text.ends_with(')') || text.contains(") endpos=")
    }

    pub(super) fn parse(command: &str, text: &str) -> Result<Self, AgiError> {
        let rejected = || AgiError::Rejected {
            command: command.to_owned(),
            message: text.get(4..).unwrap_or_default().trim_end_matches("\n520 End of proper usage.").to_owned(),
        };

        match text.get(..3) {
            Some("200") => {}
            Some("511") => return Err(AgiError::Hangup),
            Some("510" | "520") => return Err(rejected()),
            _ => return Err(AgiError::Protocol(text.to_owned())),
        }

        let body = text.strip_prefix("200 result=").ok_or_else(|| AgiError::Protocol(text.to_owned()))?;
        let (result, mut rest) = body.split_once(' ').unwrap_or((body, ""));

        let mut end_position = None;
        if let Some((before, position)) = rest.rsplit_once("endpos=")
            && let Ok(position) = position.parse()
        {
            end_position = Some(position);
            rest = before.trim_end();
        }

        Ok(Self {
            result: result.to_owned(),
            data: rest.strip_prefix('(').and_then(|data| data.strip_suffix(')')).map(str::to_owned),
            end_position,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> (String, Option<String>, Option<u64>) {
        assert!(Reply::is_complete(text), "{text:?} is complete");
        let reply = Reply::parse("TEST", text).unwrap();
        (reply.result, reply.data, reply.end_position)
    }

    #[test]
    fn parses_the_replies_that_asterisk_sends() {
        let data = |text: &str| Some(text.to_owned());

        assert_eq!(parse("200 result=0"), ("0".into(), None, None));
        assert_eq!(parse("200 result=0042"), ("0042".into(), None, None));
        assert_eq!(parse("200 result=12*"), ("12*".into(), None, None));
        assert_eq!(parse("200 result= (timeout)"), (String::new(), data("timeout"), None));
        assert_eq!(parse("200 result=1 (a (b) c)"), ("1".into(), data("a (b) c"), None));
        assert_eq!(parse("200 result=1 (one\ntwo)"), ("1".into(), data("one\ntwo"), None));
        assert_eq!(parse("200 result=1 ()"), ("1".into(), data(""), None));
        assert_eq!(parse("200 result=0 endpos=8000"), ("0".into(), None, Some(8000)));
        assert_eq!(parse("200 result=0 (timeout) endpos=160"), ("0".into(), data("timeout"), Some(160)));
    }

    #[test]
    fn waits_for_the_rest_of_a_reply() {
        assert!(!Reply::is_complete("200 result=1 (one"));
        assert!(!Reply::is_complete("520-Invalid command syntax.  Proper usage follows:\n Usage: ANSWER"));
        assert!(Reply::is_complete("520-Invalid\n Usage: ANSWER\n520 End of proper usage."));
    }

    #[test]
    fn turns_error_codes_into_errors() {
        let error = |text| Reply::parse("TEST", text).unwrap_err();

        assert!(matches!(error("510 Invalid or unknown command"), AgiError::Rejected { .. }));
        assert!(matches!(error("511 Command Not Permitted on a dead channel"), AgiError::Hangup));
        assert!(matches!(error("520 Invalid command syntax."), AgiError::Rejected { .. }));
        assert!(matches!(error("hello"), AgiError::Protocol(_)));
        assert!(matches!(error("é"), AgiError::Protocol(_)));
    }
}
