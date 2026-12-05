//! Reading an OdHive PostgreSQL container's log: `GET
//! /containers/{id}/logs?stdout=1&stderr=1&timestamps=1`, without following.
//!
//! The PostgreSQL image logs to the container's stderr, so the engine keeps
//! the server log; nothing is written inside the container. Without a TTY
//! the engine sends the log as frames (see [`super::exec`]); each line starts
//! with the time the engine received it (RFC 3339, UTC). A reader polls with
//! `since` set to the last time seen and drops lines it already has.

pub mod follow;

use super::exec::parse_frame_header;
use super::http::Method;
use super::postgres::get;
use super::{ContainerError, Engine};

/// When the engine received a line: seconds since the Unix epoch and the
/// nanoseconds after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LogTime {
    /// Seconds since 1970-01-01T00:00:00Z.
    pub secs: i64,
    /// Nanoseconds, 0–999 999 999.
    pub nanos: u32,
}

impl LogTime {
    /// Milliseconds since the epoch (0 before it).
    #[must_use]
    pub fn unix_millis(self) -> u64 {
        u64::try_from(self.secs).map_or(0, |s| s * 1000 + u64::from(self.nanos / 1_000_000))
    }
}

/// One line of the container's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// When the engine got it; `None` when the line had no readable time.
    pub time: Option<LogTime>,
    /// The line, without the time and the line end.
    pub text: String,
}

/// Days from 1970-01-01 to `y-m-d` (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Reads `2026-12-04T10:00:00.123456789Z` (fraction optional, any length up
/// to 9 digits; `Z` or a `±HH:MM` offset).
#[must_use]
pub fn parse_time(s: &str) -> Option<LogTime> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        let part = s.get(from..to)?;
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    let mut nanos = 0u32;
    if let Some(frac) = rest.strip_prefix('.') {
        let end = frac
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(frac.len());
        if end == 0 || end > 9 {
            return None;
        }
        let digits: u32 = frac[..end].parse().ok()?;
        nanos = digits * 10u32.pow(9 - u32::try_from(end).ok()?);
        rest = &frac[end..];
    }
    let offset = match rest {
        "Z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":" => {
            let hh: i64 = o[1..3].parse().ok()?;
            let mm: i64 = o[4..6].parse().ok()?;
            let v = hh * 3600 + mm * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset;
    Some(LogTime { secs, nanos })
}

/// Splits `line` (`<time> <text>`) into its time and text.
fn split_line(line: &str) -> LogLine {
    if let Some((ts, text)) = line.split_once(' ')
        && let Some(time) = parse_time(ts)
    {
        return LogLine {
            time: Some(time),
            text: text.to_owned(),
        };
    }
    LogLine {
        time: None,
        text: line.to_owned(),
    }
}

/// The payload of a framed log body (stdout and stderr, in order); a body
/// that does not start with a frame header is taken as it is.
fn unframe(body: &[u8]) -> Vec<u8> {
    let header = |b: &[u8]| -> Option<usize> {
        let head: [u8; 8] = b.get(..8)?.try_into().ok()?;
        let (_, len) = parse_frame_header(head).ok()?;
        usize::try_from(len).ok()
    };
    if header(body).is_none() {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len());
    let mut rest = body;
    while let Some(len) = header(rest) {
        let end = 8usize.saturating_add(len).min(rest.len());
        out.extend_from_slice(&rest[8..end]);
        rest = &rest[end..];
    }
    out
}

/// The lines of a `logs` answer.
#[must_use]
pub fn parse_body(body: &[u8]) -> Vec<LogLine> {
    let text = unframe(body);
    String::from_utf8_lossy(&text)
        .lines()
        .map(|l| split_line(l.strip_suffix('\r').unwrap_or(l)))
        .collect()
}

/// The `logs` request for the container `id`: at most `tail` lines, from
/// the second `since` on when given.
#[must_use]
pub fn logs_path(id: &str, since: Option<i64>, tail: usize) -> String {
    let mut p = format!("/containers/{id}/logs?stdout=1&stderr=1&timestamps=1&tail={tail}");
    if let Some(s) = since {
        p.push_str(&format!("&since={}", s.max(0)));
    }
    p
}

/// The last `tail` lines of OdHive PostgreSQL `name`'s log, from second
/// `since` on when given. Only a container with OdHive's labels is read.
///
/// # Errors
/// Not found, not ours, or engine errors.
pub async fn read(
    engine: &Engine,
    name: &str,
    since: Option<i64>,
    tail: usize,
) -> Result<Vec<LogLine>, ContainerError> {
    let c = get(engine, name).await?;
    let r = engine
        .call(Method::Get, &logs_path(&c.id, since, tail), None)
        .await?;
    Ok(parse_body(&r.body))
}

#[cfg(test)]
mod tests;
