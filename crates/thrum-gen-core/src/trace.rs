//! Timing zones: where the time of a run goes.
//!
//! `zone!("name")` returns a guard that covers the code until it is dropped. Zones cost one
//! atomic load when nothing listens. Two listeners exist:
//!
//! - The text report: with the environment variable `ONTOGEN_ZONES` set, every zone's calls and
//!   inclusive time are summed and [`report`] returns them as a table (the CLI prints it to
//!   standard error when a command ends).
//! - Tracy: built with the `tracy` feature, every zone is also a Tracy zone, visible live in the
//!   Tracy profiler once [`start`] has been called.
//!
//! `zone_hot!("name")` is for code called millions of times: it is a Tracy zone only and is left
//! out of the text report, whose bookkeeping would dominate it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(feature = "tracy")]
#[doc(hidden)]
pub use tracy_client;

#[cfg(feature = "tracy")]
#[doc(hidden)]
pub type TracySpan = tracy_client::Span;
#[cfg(not(feature = "tracy"))]
#[doc(hidden)]
pub type TracySpan = ();

/// 0 unknown, 1 off, 2 on.
static TEXT: AtomicU8 = AtomicU8::new(0);
static TOTALS: Mutex<BTreeMap<&'static str, (u64, Duration)>> = Mutex::new(BTreeMap::new());

fn text_on() -> bool {
    match TEXT.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let on = std::env::var_os("ONTOGEN_ZONES").is_some();
            TEXT.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
    }
}

/// Turns the text report on or off, overriding `ONTOGEN_ZONES`.
pub fn set_text_report(on: bool) {
    TEXT.store(if on { 2 } else { 1 }, Ordering::Relaxed);
}

/// Connects to the Tracy profiler when built with the `tracy` feature; otherwise does nothing.
pub fn start() {
    #[cfg(feature = "tracy")]
    {
        tracy_client::Client::start();
    }
}

/// True when this build sends zones to Tracy.
pub fn tracy_enabled() -> bool {
    cfg!(feature = "tracy")
}

/// A running zone; it ends when dropped.
#[must_use = "a zone covers the code until its guard is dropped"]
pub struct Zone {
    name: &'static str,
    start: Option<Instant>,
    _span: TracySpan,
}

impl Zone {
    #[doc(hidden)]
    pub fn new(name: &'static str, span: TracySpan) -> Self {
        Zone { name, start: text_on().then(Instant::now), _span: span }
    }
}

impl Drop for Zone {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            let took = start.elapsed();
            if let Ok(mut totals) = TOTALS.lock() {
                let e = totals.entry(self.name).or_insert((0, Duration::ZERO));
                e.0 += 1;
                e.1 += took;
            }
        }
    }
}

/// The zones recorded so far: name, calls, inclusive milliseconds; longest first.
pub fn totals() -> Vec<(&'static str, u64, f64)> {
    let mut rows: Vec<_> = TOTALS.lock().map(|t| t.iter().map(|(n, (c, d))| (*n, *c, d.as_secs_f64() * 1000.0)).collect()).unwrap_or_default();
    rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    rows
}

/// The text report, or `None` when no zone was recorded. Times are inclusive: a zone's time
/// contains the zones opened inside it.
pub fn report() -> Option<String> {
    let rows = totals();
    if rows.is_empty() {
        return None;
    }
    let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(4).max(4);
    let mut out = format!("{:<width$}  {:>8}  {:>12}  {:>12}\n", "zone", "calls", "total ms", "ms/call");
    for (name, calls, ms) in rows {
        out.push_str(&format!("{name:<width$}  {calls:>8}  {ms:>12.2}  {:>12.3}\n", ms / calls.max(1) as f64));
    }
    Some(out)
}

#[cfg(feature = "tracy")]
#[doc(hidden)]
#[macro_export]
macro_rules! __tracy_span {
    ($name:literal) => {
        $crate::trace::tracy_client::span!($name)
    };
}

#[cfg(not(feature = "tracy"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __tracy_span {
    ($name:literal) => {
        ()
    };
}

/// Opens a timing zone that lasts until the returned guard is dropped.
#[macro_export]
macro_rules! zone {
    ($name:literal) => {
        $crate::trace::Zone::new($name, $crate::__tracy_span!($name))
    };
}

/// A zone for very hot code: visible in Tracy only, absent from the text report.
#[macro_export]
macro_rules! zone_hot {
    ($name:literal) => {
        $crate::__tracy_span!($name)
    };
}
