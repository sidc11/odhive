//! The PostgreSQL server log of an OdHive PostgreSQL container: the lines
//! the engine kept from the server's stderr ([`crate::container::logs`]).
//!
//! [`ContainerLogTail`] does no I/O itself: the engine is asked
//! asynchronously by the caller. [`ContainerLogTail::request`] says what to
//! ask for (the last [`INITIAL_LINES`] first, then the lines since the last
//! time seen) and [`ContainerLogTail::feed`] takes the answer, dropping
//! lines it already has. Each line is parsed with [`PgParser`]; lines
//! without PostgreSQL's prefix (the image's start-up script, `initdb`) get
//! their header from the engine's time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::parse::{LOGGER, PgParser};
use super::tz::Zones;
use super::{BUFFER_BYTES, BUFFER_ENTRIES, INITIAL_LINES};
use crate::container::logs::{LogLine, LogTime};
use crate::logs::parse::{Header, Level, Timestamp};
use crate::logs::store::{Limits, LogBuffer, Page, Record};

/// Most lines asked for by one poll after the first.
pub const POLL_LINES: usize = 5_000;

/// Polls closer together than this do not ask the engine again.
pub const MIN_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// What to ask the engine for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogRequest {
    /// From this second on (the last time seen, rounded down).
    pub since: Option<i64>,
    /// At most this many lines.
    pub tail: usize,
}

/// A container's server log, followed by polling.
#[derive(Debug)]
pub struct ContainerLogTail {
    name: String,
    parser: PgParser,
    buffer: LogBuffer,
    last: Option<LogTime>,
    initial: usize,
    asked: Option<Instant>,
    min_interval: Duration,
}

impl ContainerLogTail {
    /// An empty tail of OdHive PostgreSQL `name`.
    #[must_use]
    pub fn new(name: &str, zones: Zones) -> Self {
        Self::with_limits(
            name,
            zones,
            INITIAL_LINES,
            Limits {
                max_entries: BUFFER_ENTRIES,
                max_bytes: BUFFER_BYTES,
            },
        )
    }

    /// [`ContainerLogTail::new`] with other limits.
    #[must_use]
    pub fn with_limits(name: &str, zones: Zones, initial: usize, limits: Limits) -> Self {
        Self {
            name: name.to_owned(),
            parser: PgParser::new(zones),
            buffer: LogBuffer::new(limits),
            last: None,
            initial,
            asked: None,
            min_interval: MIN_POLL_INTERVAL,
        }
    }

    /// The container's OdHive name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to ask the engine for now; `None` when it was asked less than
    /// [`MIN_POLL_INTERVAL`] ago.
    pub fn request(&mut self) -> Option<LogRequest> {
        if self.asked.is_some_and(|t| t.elapsed() < self.min_interval) {
            return None;
        }
        self.asked = Some(Instant::now());
        Some(match self.last {
            None if self.buffer.next_seq() <= 1 => LogRequest {
                since: None,
                tail: self.initial,
            },
            last => LogRequest {
                since: last.map(|t| t.secs),
                tail: POLL_LINES,
            },
        })
    }

    /// Takes the engine's answer to the last [`ContainerLogTail::request`].
    /// Lines not newer than the last one seen are dropped; an entry still
    /// waiting for more lines is completed when nothing new came.
    pub fn feed(&mut self, lines: Vec<LogLine>) {
        let mut any = false;
        for line in lines {
            if let (Some(t), Some(last)) = (line.time, self.last)
                && t <= last
            {
                continue;
            }
            any = true;
            let header = Header {
                timestamp: Timestamp::from_unix_millis(line.time.map_or(0, LogTime::unix_millis)),
                pid: 0,
                level: Level::Info,
                db: None,
                logger: LOGGER.to_owned(),
            };
            if let Some(entry) = self.parser.push_with(&line.text, Some(header)) {
                self.buffer.push(entry);
            }
            if line.time.is_some() {
                self.last = line.time;
            }
        }
        if !any && let Some(entry) = self.parser.flush() {
            self.buffer.push(entry);
        }
    }

    /// Up to `limit` entries from sequence number `from`.
    #[must_use]
    pub fn read_from(&self, from: u64, limit: usize) -> Page {
        self.buffer.read_from(from, limit)
    }

    /// The last `n` entries.
    #[must_use]
    pub fn tail(&self, n: usize) -> Vec<Arc<Record>> {
        self.buffer.tail(n)
    }

    /// The sequence number of the next entry.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.buffer.next_seq()
    }

    /// Sets how close together polls may ask the engine.
    pub fn set_min_interval(&mut self, interval: Duration) {
        self.min_interval = interval;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::logs::parse_body;

    fn tail() -> ContainerLogTail {
        let mut t = ContainerLogTail::with_limits(
            "shop",
            Zones::from_pairs(&[("UTC", 0)]),
            100,
            Limits {
                max_entries: 1000,
                max_bytes: 1 << 20,
            },
        );
        t.set_min_interval(Duration::ZERO);
        t
    }

    #[test]
    fn first_the_last_lines_then_what_is_new() {
        let mut t = tail();
        assert_eq!(
            t.request(),
            Some(LogRequest {
                since: None,
                tail: 100
            })
        );
        t.feed(parse_body(
            b"2026-12-04T10:00:00.1Z 2026-12-04 10:00:00.100 UTC [1] LOG:  starting PostgreSQL 17.6\n\
              2026-12-04T10:00:00.2Z PostgreSQL init process complete; ready for start up.\n",
        ));
        assert_eq!(
            t.request(),
            Some(LogRequest {
                since: Some(1_796_378_400),
                tail: POLL_LINES
            })
        );
        // The engine sends the second again (since is in whole seconds).
        t.feed(parse_body(
            b"2026-12-04T10:00:00.2Z PostgreSQL init process complete; ready for start up.\n\
              2026-12-04T10:00:01Z 2026-12-04 10:00:01.000 UTC [1] LOG:  database system is ready to accept connections\n",
        ));
        t.feed(Vec::new());
        let records = t.tail(10);
        assert_eq!(records.len(), 3, "{records:?}");
        assert_eq!(t.next_seq(), 4);
    }

    #[test]
    fn polls_close_together_do_not_ask_again() {
        let mut t = tail();
        t.set_min_interval(Duration::from_secs(60));
        assert!(t.request().is_some());
        assert!(t.request().is_none());
        assert_eq!(t.name(), "shop");
    }
}
