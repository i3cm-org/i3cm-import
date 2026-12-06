//! i3cm-import: bring scanned files into an i3cm scan source and take over texts that already
//! exist, through the operations of the `dms` module; bring mails from mirror trees into mailboxes
//! through the operation `mail:import`.
//!
//! Every import runs as `check` → `simulate` (report) → `apply`. The source is only ever read.

pub mod api;
pub mod common;
pub mod config;
pub mod engine;
pub mod errors;
pub mod keys;
pub mod log;
pub mod mail;
pub mod mailmap;
pub mod mirror;
pub mod paths;
pub mod render;
pub mod report;
pub mod scan;
pub mod source;
pub mod state;
pub mod textindex;
pub mod transport;
pub mod upload;
