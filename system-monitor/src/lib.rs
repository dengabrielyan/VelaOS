//! Data model for the RustOS Task Manager.
//!
//! The crate is strictly `#![no_std]`, allocates no heap memory, uses no
//! `unsafe` and has no dependencies. The caller invokes [`Monitor::sample`]
//! once per second with cumulative TSC/context-switch counters and current
//! frame/heap totals. The monitor computes integer percentages, keeps up to
//! 60 one-second history samples and stores the 16 most recent Windows PE
//! exits in a fixed-capacity ring.
//!
//! # Samples and resets
//!
//! The first valid call to [`Monitor::sample`] only establishes the TSC and
//! context-switch baselines. The second valid call produces the first
//! readings. A call whose TSC does not advance, moves backwards, or reports
//! more idle TSC than elapsed TSC is treated as a discontinuity: it
//! re-baselines without appending history and resets the current CPU reading
//! to zero. Memory and heap keep their last valid readings. Thus a counter
//! wrap, restart or reset cannot produce an arithmetic overflow or a bogus
//! spike.
//!
//! # Example
//!
//! ```
//! use rustos_system_monitor::Monitor;
//!
//! let mut monitor = Monitor::new();
//! monitor.sample(1_000, 200, 50, 100, 10, 100, 3);
//! assert_eq!(monitor.cpu_history().count(), 0); // baseline only
//!
//! monitor.sample(2_000, 500, 50, 100, 25, 100, 11);
//! assert_eq!(monitor.cpu_percent(), 50);
//! assert_eq!(monitor.memory_percent(), 50);
//! assert_eq!(monitor.heap_percent(), 25);
//! assert_eq!(monitor.context_switches_per_second(), 8);
//! assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [50]);
//! ```

#![no_std]

/// Maximum number of one-second points retained by CPU and memory histories.
pub const HISTORY_CAPACITY: usize = 60;

/// Maximum number of Windows PE exits retained by the recent-run ring.
pub const RECENT_CAPACITY: usize = 16;

/// Maximum UTF-8 byte length stored for one run name.
///
/// Longer names are truncated at a UTF-8 character boundary.
pub const MAX_RUN_NAME_BYTES: usize = 64;

/// One completed Windows PE run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    name: [u8; MAX_RUN_NAME_BYTES],
    name_len: usize,
    /// Exit code, or `None` when the run ended without one.
    pub code: Option<u32>,
    /// Wall elapsed time of the run in milliseconds.
    pub elapsed_ms: u64,
}

impl Run {
    const EMPTY: Self = Self {
        name: [0; MAX_RUN_NAME_BYTES],
        name_len: 0,
        code: None,
        elapsed_ms: 0,
    };

    /// Stored run name.
    ///
    /// Names longer than [`MAX_RUN_NAME_BYTES`] were truncated on a UTF-8
    /// character boundary when recorded.
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }
}

/// Task Manager sampling state, bounded histories and recent-run ring.
#[derive(Clone, Debug)]
pub struct Monitor {
    last_tsc: u64,
    have_tsc: bool,
    last_context_switches: u64,
    have_context_switches: bool,
    context_switches_per_second: u64,

    cpu_percent: u8,
    memory_percent: u8,
    heap_percent: u8,

    cpu_history: [u8; HISTORY_CAPACITY],
    memory_history: [u8; HISTORY_CAPACITY],
    history_head: usize,
    history_len: usize,

    runs: [Run; RECENT_CAPACITY],
    runs_head: usize,
    runs_len: usize,
}

impl Monitor {
    /// Creates an empty monitor.
    pub const fn new() -> Self {
        Self {
            last_tsc: 0,
            have_tsc: false,
            last_context_switches: 0,
            have_context_switches: false,
            context_switches_per_second: 0,
            cpu_percent: 0,
            memory_percent: 0,
            heap_percent: 0,
            cpu_history: [0; HISTORY_CAPACITY],
            memory_history: [0; HISTORY_CAPACITY],
            history_head: 0,
            history_len: 0,
            runs: [Run::EMPTY; RECENT_CAPACITY],
            runs_head: 0,
            runs_len: 0,
        }
    }

    /// Feeds one sample; the caller is expected to call this at 1 Hz.
    ///
    /// `now_tsc` and `context_switches` are cumulative counters.
    /// `idle_tsc_since_previous_sample` is the idle delta for the interval.
    /// Frames and heap are current totals for this sample.
    ///
    /// The first valid call records baselines only. Later valid calls update
    /// the current values and append one CPU and one memory point to their
    /// histories. If `now_tsc` does not advance, wraps or goes backwards, or
    /// if `idle_tsc_since_previous_sample` exceeds the TSC delta, no history
    /// point is appended: the call re-baselines for the next interval and
    /// clears the current CPU and context-switch-rate readings to zero.
    /// Memory and heap retain their last valid readings.
    ///
    /// All divisions are overflow-safe. Percentages are rounded down and
    /// clamped to `0..=100`; a zero denominator yields zero. `free_frames`
    /// above `total_frames` and `heap_used` above `heap_total` are clamped.
    /// A decreasing `context_switches` counter produces a zero rate for that
    /// interval instead of wrapping.
    #[allow(clippy::too_many_arguments)]
    pub fn sample(
        &mut self,
        now_tsc: u64,
        idle_tsc_since_previous_sample: u64,
        free_frames: usize,
        total_frames: usize,
        heap_used: usize,
        heap_total: usize,
        context_switches: u64,
    ) {
        if !self.have_tsc {
            self.last_tsc = now_tsc;
            self.have_tsc = true;
            self.last_context_switches = context_switches;
            self.have_context_switches = true;
            self.context_switches_per_second = 0;
            return;
        }

        let Some(elapsed_tsc) = now_tsc.checked_sub(self.last_tsc) else {
            self.rebaseline(now_tsc, context_switches);
            return;
        };
        if elapsed_tsc == 0 || idle_tsc_since_previous_sample > elapsed_tsc {
            self.rebaseline(now_tsc, context_switches);
            return;
        }

        let busy_tsc = elapsed_tsc - idle_tsc_since_previous_sample;
        let cpu = percent_u64(busy_tsc, elapsed_tsc);
        let memory = percent_usize(total_frames.saturating_sub(free_frames), total_frames);
        let heap = percent_usize(heap_used, heap_total);
        let context_delta = if self.have_context_switches {
            context_switches.saturating_sub(self.last_context_switches)
        } else {
            0
        };

        self.cpu_percent = cpu;
        self.memory_percent = memory;
        self.heap_percent = heap;
        self.context_switches_per_second = context_delta;
        self.push_history(cpu, memory);

        self.last_tsc = now_tsc;
        self.last_context_switches = context_switches;
        self.have_context_switches = true;
    }

    /// Latest CPU activity percentage (`0..=100`), or zero until two valid
    /// samples have been observed.
    pub fn cpu_percent(&self) -> u8 {
        self.cpu_percent
    }

    /// Latest physical-memory usage percentage (`0..=100`), or zero until two
    /// valid samples have been observed.
    pub fn memory_percent(&self) -> u8 {
        self.memory_percent
    }

    /// Latest heap usage percentage (`0..=100`), or zero until two valid
    /// samples have been observed.
    pub fn heap_percent(&self) -> u8 {
        self.heap_percent
    }

    /// Context switches per one-second sample interval, or zero when the
    /// counter decreased or no valid interval has completed yet.
    pub fn context_switches_per_second(&self) -> u64 {
        self.context_switches_per_second
    }

    /// Up to 60 CPU history points in chronological order, oldest first.
    pub fn cpu_history(&self) -> impl Iterator<Item = u8> + '_ {
        let values = &self.cpu_history;
        let head = self.history_head;
        let len = self.history_len;
        (0..len).map(move |offset| values[(head + offset) % HISTORY_CAPACITY])
    }

    /// Up to 60 memory history points in chronological order, oldest first.
    pub fn memory_history(&self) -> impl Iterator<Item = u8> + '_ {
        let values = &self.memory_history;
        let head = self.history_head;
        let len = self.history_len;
        (0..len).map(move |offset| values[(head + offset) % HISTORY_CAPACITY])
    }

    /// Records a completed Windows PE run in the 16-entry ring.
    ///
    /// The newest run replaces the oldest once the ring is full. Names longer
    /// than [`MAX_RUN_NAME_BYTES`] are truncated at a UTF-8 character boundary.
    pub fn record_exit(&mut self, name: &str, code: Option<u32>, elapsed_ms: u64) {
        let mut bytes = [0u8; MAX_RUN_NAME_BYTES];
        let mut len = name.len().min(MAX_RUN_NAME_BYTES);
        while !name.is_char_boundary(len) {
            len -= 1;
        }
        bytes[..len].copy_from_slice(&name.as_bytes()[..len]);

        let run = Run {
            name: bytes,
            name_len: len,
            code,
            elapsed_ms,
        };
        if self.runs_len < RECENT_CAPACITY {
            let index = (self.runs_head + self.runs_len) % RECENT_CAPACITY;
            self.runs[index] = run;
            self.runs_len += 1;
        } else {
            self.runs[self.runs_head] = run;
            self.runs_head = (self.runs_head + 1) % RECENT_CAPACITY;
        }
    }

    /// Up to 16 recent runs, newest first.
    pub fn recent(&self) -> impl Iterator<Item = &Run> + '_ {
        let runs = &self.runs;
        let head = self.runs_head;
        let len = self.runs_len;
        (0..len).map(move |offset| {
            let index = (head + len - 1 - offset) % RECENT_CAPACITY;
            &runs[index]
        })
    }

    fn rebaseline(&mut self, now_tsc: u64, context_switches: u64) {
        self.last_tsc = now_tsc;
        self.last_context_switches = context_switches;
        self.have_context_switches = true;
        self.cpu_percent = 0;
        self.context_switches_per_second = 0;
    }

    fn push_history(&mut self, cpu: u8, memory: u8) {
        if self.history_len < HISTORY_CAPACITY {
            let index = (self.history_head + self.history_len) % HISTORY_CAPACITY;
            self.cpu_history[index] = cpu;
            self.memory_history[index] = memory;
            self.history_len += 1;
        } else {
            let index = self.history_head;
            self.cpu_history[index] = cpu;
            self.memory_history[index] = memory;
            self.history_head = (self.history_head + 1) % HISTORY_CAPACITY;
        }
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

fn percent_u64(part: u64, whole: u64) -> u8 {
    if whole == 0 {
        return 0;
    }
    let part = part.min(whole);
    ((part as u128 * 100) / whole as u128) as u8
}

fn percent_usize(part: usize, whole: usize) -> u8 {
    if whole == 0 {
        return 0;
    }
    let part = part.min(whole);
    ((part as u128 * 100) / whole as u128) as u8
}
