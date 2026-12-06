//! Clock and event log.
//!
//! The log writes one line per event to stderr: time, level, event, path hash, error code, HTTP
//! status and object id. It never writes paths, file names, kernel texts or tokens.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};

use crate::errors::{Fail, lookup};

/// Time and pauses; tests use [`MockClock`] so that no test really waits.
pub trait Clock {
    fn now(&self) -> DateTime<Utc>;
    fn sleep(&self, d: Duration);
}

/// The system clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d)
    }
}

/// A clock that only moves on `sleep` or `advance`; it records every pause.
pub struct MockClock {
    now: Cell<DateTime<Utc>>,
    pub sleeps: RefCell<Vec<u64>>,
}

impl MockClock {
    pub fn new(start: DateTime<Utc>) -> Self {
        MockClock {
            now: Cell::new(start),
            sleeps: RefCell::new(Vec::new()),
        }
    }
    pub fn advance(&self, d: Duration) {
        self.now.set(self.now.get() + chrono::Duration::from_std(d).unwrap_or_default());
    }
    pub fn set(&self, t: DateTime<Utc>) {
        self.now.set(t);
    }
}

impl Clock for MockClock {
    fn now(&self) -> DateTime<Utc> {
        self.now.get()
    }
    fn sleep(&self, d: Duration) {
        self.sleeps.borrow_mut().push(d.as_secs());
        self.advance(d);
    }
}

/// RFC 3339 in UTC with seconds, e.g. `2026-01-31T10:00:00Z`.
pub fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Fields of one log line.
#[derive(Default)]
pub struct Event<'a> {
    pub path_hash: Option<&'a str>,
    pub code: Option<&'a str>,
    pub http: Option<u16>,
    pub object: Option<&'a str>,
    pub context: Option<&'a str>,
}

/// Output sinks: `err` for the event log, `out` for command results.
pub struct Log {
    err: RefCell<Box<dyn Write>>,
    out: RefCell<Box<dyn Write>>,
}

impl Log {
    pub fn new(out: Box<dyn Write>, err: Box<dyn Write>) -> Self {
        Log {
            err: RefCell::new(err),
            out: RefCell::new(out),
        }
    }

    pub fn stdio() -> Self {
        Log::new(Box::new(std::io::stdout()), Box::new(std::io::stderr()))
    }

    /// One event line on the error sink.
    pub fn event(&self, now: DateTime<Utc>, level: &str, what: &str, e: Event<'_>) {
        let mut line = format!("{} {level} {what}", rfc3339(now));
        if let Some(p) = e.path_hash {
            line.push_str(&format!(" path={p}"));
        }
        if let Some(c) = e.code {
            line.push_str(&format!(" code={c}"));
        }
        if let Some(h) = e.http {
            line.push_str(&format!(" http={h}"));
        }
        if let Some(o) = e.object {
            line.push_str(&format!(" object={o}"));
        }
        if let Some(c) = e.context {
            line.push_str(&format!(" at={c}"));
        }
        if let Some(code) = e.code.and_then(lookup) {
            line.push_str(&format!(" | {} Remedy: {}", code.explanation, code.remedy));
        }
        let _ = writeln!(self.err.borrow_mut(), "{line}");
    }

    /// The line for a failure that ends a command.
    pub fn fail(&self, now: DateTime<Utc>, f: &Fail) {
        self.event(
            now,
            "ERROR",
            "stop",
            Event {
                code: Some(&f.code),
                http: f.http,
                context: f.context.as_deref(),
                ..Default::default()
            },
        );
    }

    /// A result line on the output sink.
    pub fn out(&self, line: &str) {
        let _ = writeln!(self.out.borrow_mut(), "{line}");
    }
}

/// Emits a progress line at most every 30 seconds.
pub struct Progress {
    last: Cell<Option<DateTime<Utc>>>,
}

impl Default for Progress {
    fn default() -> Self {
        Self::new()
    }
}

impl Progress {
    pub fn new() -> Self {
        Progress { last: Cell::new(None) }
    }
    pub fn tick(&self, log: &Log, now: DateTime<Utc>, what: &str, counters: &str) {
        let due = match self.last.get() {
            None => {
                self.last.set(Some(now));
                false
            }
            Some(t) => now - t >= chrono::Duration::seconds(30),
        };
        if due {
            self.last.set(Some(now));
            let _ = writeln!(log.err.borrow_mut(), "{} INFO progress {what} {counters}", rfc3339(now));
        }
    }
}
