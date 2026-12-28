use std::fmt;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader};

use super::{AgiError, Reply, Request};

/// Asterisk reads a command into a buffer of 2,048 bytes, and takes the rest for another command.
const MAX_COMMAND: usize = 2046;

/// The most bytes that one line of a reply may take.
const MAX_LINE: u64 = 1024 * 1024;

type Result<T> = std::result::Result<T, AgiError>;

/// The digits that a caller entered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digits {
    /// The digits, which may include `*`. It's empty when the caller pressed nothing.
    pub digits: String,
    /// Whether the time ran out, rather than the caller pressing `#` or the last digit.
    pub timed_out: bool,
}

/// One call, and the commands that control it.
///
/// Asterisk runs one command at a time, and each method waits for its command to end. When a
/// method's future is dropped early, such as by a timeout, Asterisk still finishes that command,
/// and the next method waits for it first.
///
/// Dropping the `Agi` ends the session, and the call goes on in the dialplan.
pub struct Agi {
    request: Request,
    reader: BufReader<Box<dyn AsyncRead + Send + Unpin>>,
    writer: Box<dyn AsyncWrite + Send + Unpin>,
    /// The bytes of a line, and then the lines of a reply, that were read so far.
    line: Vec<u8>,
    partial: String,
    /// The replies that Asterisk still owes, including those of abandoned commands.
    owed: usize,
    /// Whether a command may have been sent in part, so that nothing can follow it.
    broken: bool,
    hung_up: bool,
}

impl Agi {
    /// Start a session by reading what Asterisk says about the call.
    ///
    /// # Errors
    ///
    /// Fails when the connection ends early or doesn't speak AGI.
    pub async fn connect(
        reader: impl AsyncRead + Send + Unpin + 'static,
        writer: impl AsyncWrite + Send + Unpin + 'static,
    ) -> Result<Self> {
        let mut agi = Self::with_request(Request::default(), reader, writer);
        agi.request = Request::read(&mut agi.reader).await?;

        Ok(agi)
    }

    pub(super) fn with_request(
        request: Request,
        reader: impl AsyncRead + Send + Unpin + 'static,
        writer: impl AsyncWrite + Send + Unpin + 'static,
    ) -> Self {
        Self {
            request,
            reader: BufReader::new(Box::new(reader)),
            writer: Box::new(writer),
            line: Vec::new(),
            partial: String::new(),
            owed: 0,
            broken: false,
            hung_up: false,
        }
    }

    /// What Asterisk said about the call when the session started.
    #[must_use]
    pub fn request(&self) -> &Request {
        &self.request
    }

    pub(crate) fn request_mut(&mut self) -> &mut Request {
        &mut self.request
    }

    /// Whether Asterisk has reported that the caller hung up.
    ///
    /// It's updated when a command runs, so it can still be `false` just after a hangup.
    #[must_use]
    pub fn is_hung_up(&self) -> bool {
        self.hung_up
    }

    /// Send any AGI command, and return Asterisk's reply whatever its result is.
    ///
    /// `command` is sent as it is, and each argument is quoted when it needs to be.
    ///
    /// # Errors
    ///
    /// Fails when Asterisk rejects the command, when the caller hung up and the command needs the
    /// channel, or when the connection is lost.
    pub async fn command<A: AsRef<str>>(
        &mut self,
        command: &str,
        arguments: impl IntoIterator<Item = A>,
    ) -> Result<Reply> {
        let mut line = command.to_owned();
        for argument in arguments {
            line.push(' ');
            push_quoted(&mut line, argument.as_ref());
        }

        self.send(line).await
    }

    async fn send(&mut self, mut line: String) -> Result<Reply> {
        if line.contains(['\r', '\n', '\0']) {
            return Err(AgiError::InvalidArgument("it contains a line break or a null byte"));
        }
        if line.len() > MAX_COMMAND {
            return Err(AgiError::InvalidArgument("the command is longer than Asterisk accepts"));
        }
        if self.broken {
            return Err(AgiError::Disconnected);
        }

        // Replies to abandoned commands come first...
        while self.owed > 0 {
            self.read_reply().await?;
        }

        line.push('\n');
        self.broken = true;
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;
        self.broken = false;
        self.owed += 1;
        line.pop();

        let text = self.read_reply().await?;
        let reply = Reply::parse(&line, &text);
        if matches!(reply, Err(AgiError::Hangup)) {
            self.hung_up = true;
        }

        reply
    }

    async fn read_reply(&mut self) -> Result<String> {
        loop {
            (&mut self.reader).take(MAX_LINE).read_until(b'\n', &mut self.line).await?;
            if self.line.last() != Some(&b'\n') {
                self.broken = true;
                return Err(AgiError::Disconnected);
            }

            let line = String::from_utf8_lossy(&self.line).trim_end_matches(['\r', '\n']).to_owned();
            self.line.clear();

            // Unless the channel has AGISIGHUP=no, FastAGI reports a hangup between replies...
            if self.partial.is_empty() && line == "HANGUP" {
                self.hung_up = true;
                continue;
            }

            if !self.partial.is_empty() {
                self.partial.push('\n');
            }
            self.partial.push_str(&line);

            if Reply::is_complete(&self.partial) {
                self.owed -= 1;
                return Ok(std::mem::take(&mut self.partial));
            }
        }
    }

    /// Run a command that reports a failure with the result -1.
    async fn run<const N: usize>(&mut self, command: &str, arguments: [&str; N]) -> Result<Reply> {
        let reply = self.command(command, arguments).await?;
        if reply.result != "-1" {
            return Ok(reply);
        }

        // A hangup during the command has the same result as a failure, but after it, Asterisk
        // refuses commands that need the channel. This one doesn't wait...
        if !self.hung_up {
            self.command("WAIT FOR DIGIT", ["0"]).await?;
        }

        Err(if self.hung_up { AgiError::Hangup } else { AgiError::Failed(command.to_owned()) })
    }

    /// Answer the call.
    ///
    /// # Errors
    ///
    /// Fails when the call can't be answered or the session ended.
    pub async fn answer(&mut self) -> Result<()> {
        self.run("ANSWER", []).await.map(drop)
    }

    /// Hang up the call.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn hangup(&mut self) -> Result<()> {
        self.run("HANGUP", []).await.map(drop)
    }

    /// Play a sound file, without its extension, until it ends or the caller presses one of
    /// `escape_digits`. Returns the digit that was pressed.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be played or the caller hangs up.
    pub async fn stream_file(&mut self, file: &str, escape_digits: &str) -> Result<Option<char>> {
        digit(&self.run("STREAM FILE", [file, escape_digits]).await?)
    }

    /// Play a sound file while collecting up to `max_digits` digits. The caller can end early with
    /// `#`. `timeout` is how long to wait for each digit.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be played or the caller hangs up.
    pub async fn get_data(&mut self, file: &str, timeout: Duration, max_digits: u32) -> Result<Digits> {
        let reply = self.run("GET DATA", [file, &milliseconds(timeout), &max_digits.to_string()]).await?;

        Ok(Digits { digits: reply.result, timed_out: reply.data.as_deref() == Some("timeout") })
    }

    /// Wait for the caller to press a digit. Returns `None` when the time runs out.
    ///
    /// # Errors
    ///
    /// Fails when the caller hangs up.
    pub async fn wait_for_digit(&mut self, timeout: Duration) -> Result<Option<char>> {
        digit(&self.run("WAIT FOR DIGIT", [&milliseconds(timeout)]).await?)
    }

    /// Record the caller to `file`, which has no extension, in a format such as `wav`. Recording
    /// stops at `max_duration`, after `silence` without speech, or when the caller presses one of
    /// `escape_digits`. Returns the digit that was pressed.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be written or the caller hangs up. Asterisk keeps what it
    /// recorded before a hangup.
    pub async fn record_file(
        &mut self,
        file: &str,
        format: &str,
        escape_digits: &str,
        max_duration: Duration,
        silence: Option<Duration>,
    ) -> Result<Option<char>> {
        let mut arguments = vec![
            file.to_owned(),
            format.to_owned(),
            escape_digits.to_owned(),
            milliseconds(max_duration),
            "BEEP".to_owned(),
        ];
        if let Some(silence) = silence {
            arguments.push(format!("s={}", silence.as_secs().max(1)));
        }

        let reply = self.command("RECORD FILE", arguments).await?;
        match reply.data.as_deref() {
            Some("hangup") => {
                self.hung_up = true;
                Err(AgiError::Hangup)
            }
            _ if reply.result == "-1" => Err(AgiError::Failed("RECORD FILE".to_owned())),
            Some("timeout") => Ok(None),
            _ => digit(&reply),
        }
    }

    /// Say each digit of `digits`. Returns the escape digit that was pressed.
    ///
    /// # Errors
    ///
    /// Fails when the caller hangs up.
    pub async fn say_digits(&mut self, digits: &str, escape_digits: &str) -> Result<Option<char>> {
        digit(&self.run("SAY DIGITS", [digits, escape_digits]).await?)
    }

    /// Say a number, such as "forty-two". Returns the escape digit that was pressed.
    ///
    /// # Errors
    ///
    /// Fails when the caller hangs up.
    pub async fn say_number(&mut self, number: i64, escape_digits: &str) -> Result<Option<char>> {
        digit(&self.run("SAY NUMBER", [&number.to_string(), escape_digits]).await?)
    }

    /// Spell out `text`. Returns the escape digit that was pressed.
    ///
    /// # Errors
    ///
    /// Fails when the caller hangs up.
    pub async fn say_alpha(&mut self, text: &str, escape_digits: &str) -> Result<Option<char>> {
        digit(&self.run("SAY ALPHA", [text, escape_digits]).await?)
    }

    /// Set a channel variable, which the dialplan reads as `${NAME}`.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn set_variable(&mut self, name: &str, value: impl fmt::Display) -> Result<()> {
        self.run("SET VARIABLE", [name, &value.to_string()]).await.map(drop)
    }

    /// Read a channel variable, or a function such as `CHANNEL(language)`. Returns `None` when it
    /// isn't set.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn get_variable(&mut self, name: &str) -> Result<Option<String>> {
        self.run("GET VARIABLE", [name]).await.map(found)
    }

    /// Evaluate a dialplan expression, such as `${CALLERID(num)}`. Returns `None` when the channel
    /// is gone.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn get_full_variable(&mut self, expression: &str) -> Result<Option<String>> {
        self.run("GET FULL VARIABLE", [expression]).await.map(found)
    }

    /// Run a dialplan application, such as `exec("Dial", "PJSIP/100,20")`.
    ///
    /// # Errors
    ///
    /// Fails when Asterisk doesn't have the application, when the application ends the call, or
    /// when the caller hangs up.
    pub async fn exec(&mut self, application: &str, options: &str) -> Result<Reply> {
        let reply = self.run("EXEC", [application, options]).await?;
        if reply.result == "-2" {
            return Err(AgiError::Failed(format!("EXEC {application}")));
        }

        Ok(reply)
    }

    /// Choose where the call goes in the dialplan when the session ends.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn go_to(&mut self, context: &str, extension: &str, priority: &str) -> Result<()> {
        self.run("SET CONTEXT", [context]).await?;
        self.run("SET EXTENSION", [extension]).await?;
        self.run("SET PRIORITY", [priority]).await.map(drop)
    }

    /// Change the caller ID of the call.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn set_caller_id(&mut self, number: &str) -> Result<()> {
        self.run("SET CALLERID", [number]).await.map(drop)
    }

    /// Read a value from Asterisk's database. Returns `None` when the key doesn't exist.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn database_get(&mut self, family: &str, key: &str) -> Result<Option<String>> {
        self.run("DATABASE GET", [family, key]).await.map(found)
    }

    /// Store a value in Asterisk's database.
    ///
    /// # Errors
    ///
    /// Fails when Asterisk can't store it or the session ended.
    pub async fn database_put(&mut self, family: &str, key: &str, value: &str) -> Result<()> {
        match self.run("DATABASE PUT", [family, key, value]).await?.result.as_str() {
            "0" => Err(AgiError::Failed("DATABASE PUT".to_owned())),
            _ => Ok(()),
        }
    }

    /// Delete a value from Asterisk's database. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn database_delete(&mut self, family: &str, key: &str) -> Result<bool> {
        self.run("DATABASE DEL", [family, key]).await.map(|reply| reply.result == "1")
    }

    /// Write a message to the Asterisk console, at a verbosity from 1 to 4.
    ///
    /// # Errors
    ///
    /// Fails when the session ended.
    pub async fn verbose(&mut self, message: &str, level: u8) -> Result<()> {
        self.run("VERBOSE", [message, &level.to_string()]).await.map(drop)
    }
}

impl fmt::Debug for Agi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Agi").field("request", &self.request).field("hung_up", &self.hung_up).finish_non_exhaustive()
    }
}

fn push_quoted(line: &mut String, argument: &str) {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@,=+*#$(){}".contains(c);
    if !argument.is_empty() && argument.chars().all(is_plain) {
        line.push_str(argument);
        return;
    }

    line.push('"');
    for c in argument.chars() {
        if matches!(c, '"' | '\\') {
            line.push('\\');
        }
        line.push(c);
    }
    line.push('"');
}

fn milliseconds(duration: Duration) -> String {
    // Asterisk reads zero as "use the default", and a signed 32-bit number...
    duration.as_millis().clamp(1, i32::MAX as u128).to_string()
}

/// The digit in a reply that holds its character code, or zero for none.
fn digit(reply: &Reply) -> Result<Option<char>> {
    match reply.result.parse::<u8>() {
        Ok(0) => Ok(None),
        Ok(code) => Ok(Some(char::from(code))),
        Err(_) => Err(AgiError::Protocol(reply.result.clone())),
    }
}

/// The value in a reply whose result says whether it exists.
fn found(reply: Reply) -> Option<String> {
    if reply.result == "1" { Some(reply.data.unwrap_or_default()) } else { None }
}
