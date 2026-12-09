//! The receive-only SMTP conversation, without any I/O.
//!
//! [`Session::feed`] takes whatever bytes arrived and appends the replies to
//! send, the finished messages to keep and the end of the conversation to an
//! output list, in order. Bytes may arrive in any split (one byte at a time or
//! many pipelined commands at once); the outputs are the same.
//!
//! What it speaks (RFC 5321, the parts a local Odoo needs):
//!
//! - `EHLO`/`HELO`, `MAIL FROM`, `RCPT TO`, `DATA`, `RSET`, `NOOP`, `QUIT`,
//!   `HELP`; `EHLO` advertises `SIZE`, `8BITMIME`, `PIPELINING` and
//!   `AUTH PLAIN LOGIN`.
//! - `AUTH PLAIN` / `AUTH LOGIN` accept any credentials. The credential lines
//!   are read and dropped at once: never decoded, kept or logged.
//! - `STARTTLS`, `VRFY`, `EXPN`, `TURN`, `ETRN`, `BDAT` are refused (`502`).
//!
//! Nothing is ever relayed: a finished message is only handed to the caller
//! ([`Output::Deliver`]) to be kept on this machine.
//!
//! A command line that looks like HTTP (a request line such as `POST / HTTP/1.1`
//! or a header line such as `Host: …`) closes the connection at once (`421`),
//! the way Postfix does: a web page can make the browser send an HTTP request
//! to any loopback port, and its body must not be read as SMTP commands
//! (cross-protocol mail injection into the inbox).
//!
//! Limits: command lines up to [`MAX_LINE`] bytes (`500` past it), messages
//! up to [`Limits::max_message_bytes`] after dot-unstuffing (`552`, the rest of
//! the `DATA` is read and dropped, never buffered), [`Limits::max_recipients`]
//! per message (`452`), and the connection is closed after [`MAX_ERRORS`]
//! refused commands (`421`).

use std::fmt::Write as _;

/// Longest command line, in bytes including the line ending.
pub const MAX_LINE: usize = 1000;
/// Refused commands after which the connection is closed.
pub const MAX_ERRORS: u32 = 20;
/// Longest address kept from `MAIL FROM` / `RCPT TO` (RFC 5321 path limit).
pub const MAX_PATH: usize = 256;
/// Name the catcher gives itself in replies.
pub const HOSTNAME: &str = "odhive";

/// Reply after a message was kept.
pub const REPLY_KEPT: &str = "250 2.0.0 OK: kept on this machine, not relayed\r\n";
/// Reply when keeping a message failed.
pub const REPLY_NOT_KEPT: &str = "451 4.3.0 Could not keep the message, try again later\r\n";
/// Reply before closing a connection that spoke HTTP.
pub const REPLY_HTTP: &str = "421 5.7.0 odhive This is a mail port, not a web server, closing\r\n";
/// Reply before closing an idle connection.
pub const REPLY_IDLE: &str = "421 4.4.2 odhive Idle for too long, closing\r\n";
/// Reply when the service closes the connection (shutting down).
pub const REPLY_SHUTDOWN: &str = "421 4.3.2 odhive Shutting down, closing\r\n";

/// What one session accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest message, in bytes after dot-unstuffing (CRLF line endings).
    pub max_message_bytes: u64,
    /// Recipients accepted per message.
    pub max_recipients: usize,
}

impl Limits {
    /// The limits of a project's `[mail]` settings.
    #[must_use]
    pub fn from_settings(settings: &super::MailSettings) -> Self {
        Self {
            max_message_bytes: settings.max_message_bytes(),
            max_recipients: super::MAX_RECIPIENTS,
        }
    }
}

/// A finished message: the envelope and the message text as received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// `MAIL FROM` path; empty for the null sender `<>`.
    pub from: String,
    /// `RCPT TO` paths, in order (Bcc recipients included).
    pub to: Vec<String>,
    /// Message text, dot-unstuffed, every line ending in CRLF.
    pub data: Vec<u8>,
}

/// Something the caller has to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Send this reply (ends in CRLF).
    Reply(String),
    /// Keep this message, then send [`REPLY_KEPT`] or [`REPLY_NOT_KEPT`].
    Deliver(Envelope),
    /// Close the connection (after the replies before it are sent).
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Command,
    Data,
    AuthPlain,
    AuthUser,
    AuthPass,
}

/// One SMTP conversation.
#[derive(Debug)]
pub struct Session {
    limits: Limits,
    mode: Mode,
    /// The line read so far (without its `\n`).
    line: Vec<u8>,
    /// The current line got too long: drop it up to its `\n`.
    dropping_line: bool,
    greeted: bool,
    authed: bool,
    from: Option<String>,
    to: Vec<String>,
    data: Vec<u8>,
    /// The message passed the size limit: the rest of `DATA` is dropped.
    too_big: bool,
    errors: u32,
    closed: bool,
}

impl Session {
    /// A new conversation; send [`Session::greeting`] first.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            mode: Mode::Command,
            line: Vec::new(),
            dropping_line: false,
            greeted: false,
            authed: false,
            from: None,
            to: Vec::new(),
            data: Vec::new(),
            too_big: false,
            errors: 0,
            closed: false,
        }
    }

    /// The `220` greeting.
    #[must_use]
    pub fn greeting() -> String {
        format!("220 {HOSTNAME} ESMTP OdHive mail catcher, nothing is relayed\r\n")
    }

    /// Whether the conversation is over (after `QUIT` or too many errors).
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Bytes of the current line and message held in memory.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.line.len() + self.data.len()
    }

    /// Reads `input` and appends what to do to `out`. Input after the
    /// conversation is closed is ignored.
    pub fn feed(&mut self, mut input: &[u8], out: &mut Vec<Output>) {
        while !input.is_empty() && !self.closed {
            if let Some(i) = input.iter().position(|b| *b == b'\n') {
                self.push(&input[..i]);
                input = &input[i + 1..];
                self.end_of_line(out);
            } else {
                self.push(input);
                return;
            }
        }
    }

    /// Longest line kept in memory in the current mode.
    fn line_cap(&self) -> usize {
        match self.mode {
            // Past the size limit only the closing "." is looked for.
            Mode::Data if self.too_big => 2,
            // A data line longer than what is left of the size limit makes
            // the message too big anyway.
            Mode::Data => usize::try_from(self.limits.max_message_bytes)
                .unwrap_or(usize::MAX)
                .saturating_sub(self.data.len())
                .saturating_add(2),
            _ => MAX_LINE - 1,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if self.dropping_line {
            return;
        }
        if self.line.len() + chunk.len() > self.line_cap() {
            self.dropping_line = true;
            self.line = Vec::new();
            if self.mode == Mode::Data {
                self.drop_message();
            }
            return;
        }
        self.line.extend_from_slice(chunk);
    }

    fn drop_message(&mut self) {
        self.too_big = true;
        self.data = Vec::new();
    }

    fn end_of_line(&mut self, out: &mut Vec<Output>) {
        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let dropped = std::mem::replace(&mut self.dropping_line, false);
        match self.mode {
            Mode::Data => self.data_line(&line, out),
            _ if dropped => {
                // An overlong line ends any AUTH exchange as well.
                self.mode = Mode::Command;
                self.refuse(out, "500 5.5.2 Line too long");
            }
            Mode::Command => self.command(&line, out),
            Mode::AuthPlain | Mode::AuthPass => self.auth_line(&line, out, None),
            Mode::AuthUser => self.auth_line(&line, out, Some("334 UGFzc3dvcmQ6")),
        }
    }

    fn reply(out: &mut Vec<Output>, text: &str) {
        out.push(Output::Reply(format!("{text}\r\n")));
    }

    fn refuse(&mut self, out: &mut Vec<Output>, text: &str) {
        Self::reply(out, text);
        self.errors += 1;
        if self.errors >= MAX_ERRORS {
            Self::reply(out, "421 4.7.0 odhive Too many errors, closing");
            self.close(out);
        }
    }

    fn close(&mut self, out: &mut Vec<Output>) {
        self.closed = true;
        self.line = Vec::new();
        self.data = Vec::new();
        out.push(Output::Close);
    }

    fn reset_transaction(&mut self) {
        self.from = None;
        self.to.clear();
        self.data = Vec::new();
        self.too_big = false;
    }

    fn data_line(&mut self, line: &[u8], out: &mut Vec<Output>) {
        if line == b"." {
            self.mode = Mode::Command;
            if self.too_big {
                Self::reply(
                    out,
                    &format!(
                        "552 5.3.4 Message too big: the limit is {} bytes",
                        self.limits.max_message_bytes
                    ),
                );
            } else {
                out.push(Output::Deliver(Envelope {
                    from: self.from.take().unwrap_or_default(),
                    to: std::mem::take(&mut self.to),
                    data: std::mem::take(&mut self.data),
                }));
            }
            self.reset_transaction();
            return;
        }
        if self.too_big {
            return;
        }
        let line = line.strip_prefix(b".").unwrap_or(line);
        let len = (self.data.len() + line.len() + 2) as u64;
        if len > self.limits.max_message_bytes {
            self.drop_message();
            return;
        }
        self.data.extend_from_slice(line);
        self.data.extend_from_slice(b"\r\n");
    }

    fn auth_line(&mut self, line: &[u8], out: &mut Vec<Output>, next: Option<&str>) {
        // The line holds a credential: it is not looked at beyond "*".
        if line == b"*" {
            self.mode = Mode::Command;
            self.refuse(out, "501 5.7.0 Authentication cancelled");
            return;
        }
        if let Some(prompt) = next {
            self.mode = Mode::AuthPass;
            Self::reply(out, prompt);
        } else {
            self.accept_auth(out);
        }
    }

    fn accept_auth(&mut self, out: &mut Vec<Output>) {
        self.mode = Mode::Command;
        self.authed = true;
        Self::reply(
            out,
            "235 2.7.0 Accepted (any login works, nothing is checked)",
        );
    }

    fn command(&mut self, line: &[u8], out: &mut Vec<Output>) {
        let text = String::from_utf8_lossy(line);
        let (verb, arg) = match text.find(' ') {
            Some(i) => (&text[..i], text[i + 1..].trim()),
            None => (&*text, ""),
        };
        if looks_like_http(verb, &text) {
            out.push(Output::Reply(REPLY_HTTP.to_owned()));
            self.close(out);
            return;
        }
        match verb.to_ascii_uppercase().as_str() {
            "EHLO" | "HELO" if arg.is_empty() => {
                self.refuse(out, "501 5.5.4 Say who you are: EHLO <name>");
            }
            "EHLO" => {
                self.greeted = true;
                self.reset_transaction();
                let mut reply = String::new();
                let _ = write!(
                    reply,
                    "250-{HOSTNAME} Hello\r\n250-SIZE {}\r\n250-8BITMIME\r\n250-PIPELINING\r\n250 AUTH PLAIN LOGIN\r\n",
                    self.limits.max_message_bytes
                );
                out.push(Output::Reply(reply));
            }
            "HELO" => {
                self.greeted = true;
                self.reset_transaction();
                Self::reply(out, &format!("250 {HOSTNAME}"));
            }
            "MAIL" => self.mail(arg, out),
            "RCPT" => self.rcpt(arg, out),
            "DATA" => {
                if !arg.is_empty() {
                    self.refuse(out, "501 5.5.4 DATA takes no arguments");
                } else if self.from.is_none() || self.to.is_empty() {
                    self.refuse(out, "503 5.5.1 Need MAIL and RCPT first");
                } else {
                    self.mode = Mode::Data;
                    self.data = Vec::new();
                    self.too_big = false;
                    Self::reply(out, "354 Send the message, end with <CRLF>.<CRLF>");
                }
            }
            "RSET" => {
                self.reset_transaction();
                Self::reply(out, "250 2.0.0 OK");
            }
            "NOOP" => Self::reply(out, "250 2.0.0 OK"),
            "QUIT" => {
                Self::reply(out, &format!("221 2.0.0 {HOSTNAME} Bye"));
                self.close(out);
            }
            "HELP" => Self::reply(out, "214 2.0.0 OdHive mail catcher: nothing is relayed"),
            "AUTH" => self.auth(arg, out),
            "STARTTLS" | "VRFY" | "EXPN" | "TURN" | "ETRN" | "BDAT" => {
                self.refuse(out, "502 5.5.1 Not available here");
            }
            _ => self.refuse(out, "500 5.5.2 Unknown command"),
        }
    }

    fn mail(&mut self, arg: &str, out: &mut Vec<Output>) {
        if !self.greeted {
            return self.refuse(out, "503 5.5.1 Say EHLO first");
        }
        if self.from.is_some() {
            return self.refuse(out, "503 5.5.1 Sender already given, RSET first");
        }
        let Some((path, params)) = parse_path(arg, "FROM:") else {
            return self.refuse(out, "501 5.5.4 Syntax: MAIL FROM:<address>");
        };
        for param in params.split_ascii_whitespace() {
            let (key, value) = param.split_once('=').unwrap_or((param, ""));
            if key.eq_ignore_ascii_case("SIZE") {
                match value.parse::<u64>() {
                    Ok(size) if size > self.limits.max_message_bytes => {
                        return self.refuse(
                            out,
                            &format!(
                                "552 5.3.4 Message too big: the limit is {} bytes",
                                self.limits.max_message_bytes
                            ),
                        );
                    }
                    Ok(_) => {}
                    Err(_) => return self.refuse(out, "501 5.5.4 Bad SIZE value"),
                }
            }
            // BODY=8BITMIME and anything else: accepted and ignored.
        }
        self.from = Some(path);
        self.to.clear();
        Self::reply(out, "250 2.1.0 OK");
    }

    fn rcpt(&mut self, arg: &str, out: &mut Vec<Output>) {
        if self.from.is_none() {
            return self.refuse(out, "503 5.5.1 Need MAIL first");
        }
        match parse_path(arg, "TO:") {
            Some((path, _)) if !path.is_empty() => {
                if self.to.len() >= self.limits.max_recipients {
                    // A temporary refusal: the client sends the rest later.
                    Self::reply(out, "452 4.5.3 Too many recipients");
                } else {
                    self.to.push(path);
                    Self::reply(out, "250 2.1.5 OK");
                }
            }
            _ => self.refuse(out, "501 5.5.4 Syntax: RCPT TO:<address>"),
        }
    }

    fn auth(&mut self, arg: &str, out: &mut Vec<Output>) {
        if !self.greeted {
            return self.refuse(out, "503 5.5.1 Say EHLO first");
        }
        if self.authed || self.from.is_some() {
            return self.refuse(out, "503 5.5.1 AUTH not allowed now");
        }
        let (mech, initial) = match arg.split_once(' ') {
            Some((m, i)) => (m, Some(i.trim())),
            None => (arg, None),
        };
        match mech.to_ascii_uppercase().as_str() {
            "PLAIN" => match initial {
                Some("*") => self.refuse(out, "501 5.7.0 Authentication cancelled"),
                Some(_) => self.accept_auth(out),
                None => {
                    self.mode = Mode::AuthPlain;
                    Self::reply(out, "334 ");
                }
            },
            "LOGIN" => match initial {
                Some("*") => self.refuse(out, "501 5.7.0 Authentication cancelled"),
                Some(_) => {
                    self.mode = Mode::AuthPass;
                    Self::reply(out, "334 UGFzc3dvcmQ6");
                }
                None => {
                    self.mode = Mode::AuthUser;
                    Self::reply(out, "334 VXNlcm5hbWU6");
                }
            },
            _ => self.refuse(out, "504 5.5.4 Use AUTH PLAIN or AUTH LOGIN"),
        }
    }
}

/// Whether a command line is an HTTP request or header line rather than SMTP:
/// an HTTP method, a line ending in an HTTP version, or a verb ending in `:`
/// (`Host:`, `Content-Type:`; no SMTP verb has one).
fn looks_like_http(verb: &str, line: &str) -> bool {
    const METHODS: [&str; 9] = [
        "GET", "POST", "PUT", "HEAD", "OPTIONS", "CONNECT", "DELETE", "PATCH", "TRACE",
    ];
    METHODS.iter().any(|m| verb.eq_ignore_ascii_case(m))
        || verb.ends_with(':')
        || line
            .trim_end()
            .rsplit(' ')
            .next()
            .and_then(|last| last.get(..5))
            .is_some_and(|v| v.eq_ignore_ascii_case("HTTP/"))
}

/// Splits `FROM:<path> params` (prefix matched without case, spaces after the
/// colon allowed). The path must be in angle brackets, at most [`MAX_PATH`]
/// bytes, without control characters or spaces. Returns the path without
/// brackets and the parameters.
fn parse_path<'a>(arg: &'a str, prefix: &str) -> Option<(String, &'a str)> {
    let head = arg.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = arg[prefix.len()..].trim_start();
    let rest = rest.strip_prefix('<')?;
    let end = rest.find('>')?;
    let path = &rest[..end];
    let params = &rest[end + 1..];
    if path.len() > MAX_PATH
        || path.chars().any(|c| c.is_control() || c == ' ' || c == '<')
        || !(params.is_empty() || params.starts_with(' '))
    {
        return None;
    }
    Some((path.to_owned(), params.trim()))
}

#[cfg(test)]
mod tests;
