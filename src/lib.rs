//! i3cm-import: bring scanned files into an i3cm scan source and take over texts that already
//! exist, through the operations of the `dms` module.
//!
//! Every import runs as `check` → `simulate` (report) → `apply`. The source is only ever read.

pub mod api;
pub mod config;
pub mod errors;
pub mod log;
pub mod paths;
pub mod report;
pub mod scan;
pub mod source;
pub mod state;
pub mod textindex;
pub mod transport;
pub mod upload;
