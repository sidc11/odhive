//! Running a program inside a container: `POST /containers/{id}/exec`, then
//! `POST /exec/{id}/start` on a connection the engine hands over to a raw
//! stream, then `GET /exec/{id}/json` for the exit code.
//!
//! The program is an argument vector given to the engine as `Cmd`; no shell
//! runs inside or outside the container. Without a TTY the engine sends
//! stdout and stderr as frames: one byte for the stream (`1` stdout, `2`
//! stderr), three zero bytes, a big-endian `u32` length, then the payload.

use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;

use super::http::{self, HttpError, MAX_HEAD_BYTES, Method};
use super::{API_PREFIX, ContainerError, Engine, classify};

/// Most stderr bytes kept; the rest is dropped (the start is what explains).
pub const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Largest frame accepted from the engine.
const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecSpec {
    /// Program and arguments; never passed through a shell.
    pub argv: Vec<String>,
    /// `KEY=value` pairs added to the program's environment.
    pub env: Vec<String>,
    /// User inside the container (e.g. `postgres`); `None` = the image's.
    pub user: Option<String>,
}

/// How the program ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// Exit code; `None` when the engine did not report one.
    pub exit_code: Option<i64>,
    /// The start of what it wrote to stderr (up to [`MAX_STDERR_BYTES`]).
    pub stderr: String,
}

impl ExecOutput {
    /// Whether it exited with `0`.
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// Checks the argument vector: a program name and no NUL bytes.
///
/// # Errors
/// [`ContainerError::Invalid`].
pub fn check_spec(spec: &ExecSpec) -> Result<(), ContainerError> {
    let Some(program) = spec.argv.first() else {
        return Err(ContainerError::Invalid("nothing to run".into()));
    };
    if program.is_empty() || program.contains('/') {
        return Err(ContainerError::Invalid(format!(
            "{program:?} is not a program name"
        )));
    }
    let bad = |s: &String| s.contains('\0');
    if spec.argv.iter().any(bad) || spec.env.iter().any(bad) {
        return Err(ContainerError::Invalid(
            "arguments may not hold NUL bytes".into(),
        ));
    }
    if spec
        .env
        .iter()
        .any(|e| !e.contains('=') || e.starts_with('='))
    {
        return Err(ContainerError::Invalid(
            "environment entries must be KEY=value".into(),
        ));
    }
    Ok(())
}

/// Runs `spec` in container `id` (already checked to be OdHive's by the
/// caller) and waits for it, within `timeout`. `stdin`, when given, is copied
/// to the program and then closed; its stdout goes to `stdout`.
///
/// # Errors
/// Bad spec, engine or transport errors, [`HttpError::Timeout`].
pub async fn run<R, W>(
    engine: &Engine,
    id: &str,
    spec: &ExecSpec,
    stdin: Option<R>,
    stdout: &mut W,
    timeout: Duration,
) -> Result<ExecOutput, ContainerError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    check_spec(spec)?;
    let mut create = json!({
        "AttachStdin": stdin.is_some(),
        "AttachStdout": true,
        "AttachStderr": true,
        "Tty": false,
        "Cmd": spec.argv,
        "Env": spec.env,
    });
    if let Some(user) = &spec.user {
        create["User"] = json!(user);
    }
    let r = engine
        .call(
            Method::Post,
            &format!("/containers/{id}/exec"),
            Some(&create),
        )
        .await?;
    let exec_id = parse_exec_id(&r.body)?;

    let stderr = tokio::time::timeout(timeout, attach(engine, &exec_id, stdin, stdout))
        .await
        .map_err(|_| ContainerError::Http(HttpError::Timeout))??;

    Ok(ExecOutput {
        exit_code: exit_code_after_output(engine, &exec_id).await?,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Longest wait, after the output has ended, for the engine to record the
/// program's exit.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// Pause between two looks at a program the engine still calls running.
const EXIT_POLL: Duration = Duration::from_millis(50);

/// The exit code of exec `exec_id`, whose output has ended. The engine may
/// not have recorded the exit yet: when the attach connection is reset (a
/// program that exits with stdin unread, on rootless Podman) the stream ends
/// before Podman has read conmon's exit status. It is asked again for up to
/// [`EXIT_WAIT`]; still running after that = `None`.
async fn exit_code_after_output(
    engine: &Engine,
    exec_id: &str,
) -> Result<Option<i64>, ContainerError> {
    let deadline = tokio::time::Instant::now() + EXIT_WAIT;
    loop {
        let r = engine
            .call(Method::Get, &format!("/exec/{exec_id}/json"), None)
            .await?;
        let code = parse_exit_code(&r.body)?;
        if code.is_some() || tokio::time::Instant::now() + EXIT_POLL > deadline {
            return Ok(code);
        }
        tokio::time::sleep(EXIT_POLL).await;
    }
}

/// Starts `spec` in container `id` (already checked to be OdHive's by the
/// caller) and returns at once, without its output: it runs until it exits
/// or the container stops.
///
/// # Errors
/// Bad spec, engine or transport errors.
pub async fn spawn_detached(
    engine: &Engine,
    id: &str,
    spec: &ExecSpec,
) -> Result<(), ContainerError> {
    check_spec(spec)?;
    let mut create = json!({
        "AttachStdin": false,
        "AttachStdout": false,
        "AttachStderr": false,
        "Tty": false,
        "Cmd": spec.argv,
        "Env": spec.env,
    });
    if let Some(user) = &spec.user {
        create["User"] = json!(user);
    }
    let r = engine
        .call(
            Method::Post,
            &format!("/containers/{id}/exec"),
            Some(&create),
        )
        .await?;
    let exec_id = parse_exec_id(&r.body)?;
    engine
        .call(
            Method::Post,
            &format!("/exec/{exec_id}/start"),
            Some(&json!({ "Detach": true, "Tty": false })),
        )
        .await?;
    Ok(())
}

/// The exec id from a `POST /containers/{id}/exec` answer; only an id made
/// of hex digits is used in a later path.
fn parse_exec_id(body: &[u8]) -> Result<String, ContainerError> {
    #[derive(Deserialize)]
    struct Created {
        #[serde(rename = "Id")]
        id: String,
    }
    let c: Created =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    if c.id.is_empty() || !c.id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ContainerError::BadResponse(format!(
            "exec id {:?} is not hex",
            c.id
        )));
    }
    Ok(c.id)
}

fn parse_exit_code(body: &[u8]) -> Result<Option<i64>, ContainerError> {
    #[derive(Deserialize)]
    struct Inspect {
        #[serde(rename = "ExitCode", default)]
        exit_code: Option<i64>,
        #[serde(rename = "Running", default)]
        running: bool,
    }
    let i: Inspect =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    Ok(if i.running { None } else { i.exit_code })
}

/// Starts the exec on its own connection, feeds stdin, demultiplexes the
/// output. Returns the kept stderr bytes.
async fn attach<R, W>(
    engine: &Engine,
    exec_id: &str,
    stdin: Option<R>,
    stdout: &mut W,
) -> Result<Vec<u8>, ContainerError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let target = format!("{API_PREFIX}/exec/{exec_id}/start");
    let body = json!({ "Detach": false, "Tty": false }).to_string();
    let req = http::encode_upgrade_request(Method::Post, &target, Some(body.as_bytes()))?;
    let socket = engine.socket().to_path_buf();
    let mut stream = UnixStream::connect(&socket)
        .await
        .map_err(|e| classify(HttpError::Io(e), &socket))?;
    stream.write_all(&req).await.map_err(HttpError::Io)?;
    stream.flush().await.map_err(HttpError::Io)?;
    let (mut rd, mut wr) = stream.into_split();

    let (status, leftover) = read_head(&mut rd).await?;
    if status != 101 && status != 200 {
        return Err(ContainerError::Api {
            status,
            message: "the engine refused to start the command".into(),
        });
    }

    // Without stdin the write half is kept (not dropped, which would close
    // it) until the output has ended: rootless Podman passes that EOF on to
    // conmon and resets the connection when the program has already exited.
    let mut unused_write_half = None;
    let reset_ends_output = stdin.is_some();
    let feeder = match stdin {
        Some(mut input) => Some(tokio::spawn(async move {
            tokio::io::copy(&mut input, &mut wr).await?;
            wr.shutdown().await
        })),
        None => {
            unused_write_half = Some(wr);
            None
        }
    };

    let mut reader = std::io::Cursor::new(leftover).chain(rd);
    let mut stderr = Vec::new();
    while let Some((kind, len)) = read_frame_header(&mut reader, reset_ends_output).await? {
        let mut left = u64::from(len);
        let mut buf = vec![0u8; 64 * 1024];
        while left > 0 {
            let want = usize::try_from(left.min(buf.len() as u64)).unwrap_or(buf.len());
            reader
                .read_exact(&mut buf[..want])
                .await
                .map_err(HttpError::Io)?;
            match kind {
                1 => stdout
                    .write_all(&buf[..want])
                    .await
                    .map_err(HttpError::Io)?,
                2 => {
                    let room = MAX_STDERR_BYTES.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&buf[..want.min(room)]);
                }
                _ => {}
            }
            left -= want as u64;
        }
    }
    stdout.flush().await.map_err(HttpError::Io)?;
    if let Some(f) = feeder {
        // The program may exit without reading all its input: that is its
        // answer, not a transport error.
        let _ = f.await;
    }
    drop(unused_write_half);
    Ok(stderr)
}

/// Reads the response head; returns its status and the bytes read past it.
async fn read_head<R: AsyncRead + Unpin>(rd: &mut R) -> Result<(u16, Vec<u8>), ContainerError> {
    let (status, _, rest) = read_head_full(rd).await?;
    Ok((status, rest))
}

/// Reads the response head; returns its status, the head (lossy text,
/// without the blank line) and the bytes read past it. An error status is
/// turned into the engine's message.
pub(crate) async fn read_head_full<R: AsyncRead + Unpin>(
    rd: &mut R,
) -> Result<(u16, String, Vec<u8>), ContainerError> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(end) = http::find(&raw, b"\r\n\r\n") {
            let status = status_of(&raw[..end])?;
            if !(status == 101 || (200..300).contains(&status)) {
                // An error answer carries a JSON body: read it for the message.
                let mut rest = raw.clone();
                let _ = rd.take(64 * 1024).read_to_end(&mut rest).await;
                if let Ok(full) = http::parse_response(&rest) {
                    return Err(super::api_error(&full));
                }
            }
            let head = String::from_utf8_lossy(&raw[..end]).into_owned();
            return Ok((status, head, raw[end + 4..].to_vec()));
        }
        if raw.len() > MAX_HEAD_BYTES {
            return Err(ContainerError::Http(HttpError::TooLarge));
        }
        let n = rd.read(&mut buf).await.map_err(HttpError::Io)?;
        if n == 0 {
            return Err(ContainerError::Http(HttpError::Malformed(
                "incomplete head",
            )));
        }
        raw.extend_from_slice(&buf[..n]);
    }
}

/// The status code of a response head.
fn status_of(head: &[u8]) -> Result<u16, ContainerError> {
    let line = head.split(|b| *b == b'\r').next().unwrap_or_default();
    let text = std::str::from_utf8(line).unwrap_or_default();
    let mut parts = text.split(' ');
    let version = parts.next().unwrap_or_default();
    let status = parts.next().and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(s) if version.starts_with("HTTP/1.") && (100..600).contains(&s) => Ok(s),
        _ => Err(ContainerError::Http(HttpError::Malformed("status line"))),
    }
}

/// The next frame's stream and length; `None` at a clean end.
///
/// With `reset_is_end`, a connection reset before the first byte of a header
/// is an end too: a program may exit without reading all its stdin (`pg_restore
/// --list` reads only the table of contents), and rootless Podman then closes
/// the connection with our unread input in it, which resets it after the last
/// frame. The exit code (read afterwards) still tells whether it succeeded.
async fn read_frame_header<R: AsyncRead + Unpin>(
    rd: &mut R,
    reset_is_end: bool,
) -> Result<Option<(u8, u32)>, ContainerError> {
    let mut head = [0u8; 8];
    let mut got = 0;
    while got < head.len() {
        let n = match rd.read(&mut head[got..]).await {
            Ok(n) => n,
            Err(e)
                if got == 0
                    && reset_is_end
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                    ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(HttpError::Io(e).into()),
        };
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(ContainerError::Http(HttpError::Malformed("cut frame")))
            };
        }
        got += n;
    }
    parse_frame_header(head).map(Some)
}

/// Checks and splits an 8-byte frame header.
///
/// # Errors
/// [`HttpError::Malformed`] for an unknown stream or bad padding,
/// [`HttpError::TooLarge`] past 16 MiB.
pub fn parse_frame_header(head: [u8; 8]) -> Result<(u8, u32), ContainerError> {
    if head[0] > 2 || head[1..4] != [0, 0, 0] {
        return Err(ContainerError::Http(HttpError::Malformed("frame header")));
    }
    let len = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
    if len > MAX_FRAME_BYTES {
        return Err(ContainerError::Http(HttpError::TooLarge));
    }
    Ok((head[0], len))
}

#[cfg(test)]
mod tests;
