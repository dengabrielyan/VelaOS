//! Audio properties shared by the Task Manager/system settings and HDA driver.

/// Conservative default volume (percent) used before the user changes it.
///
/// Matches the shell's persisted `SettingsPrefs` default so changing another
/// setting before touching the volume slider does not alter the volume on the
/// next boot.
pub const DEFAULT_VOLUME: u8 = 50;

/// Output selection, master volume and mute state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioState {
    volume: u8,
    muted: bool,
    output: usize,
}

impl AudioState {
    /// Default state: 50 %, unmuted, first output selected.
    pub const fn new() -> Self {
        Self {
            volume: DEFAULT_VOLUME,
            muted: false,
            output: 0,
        }
    }

    /// Master volume in percent, clamped to `0..=100`.
    pub const fn volume(&self) -> u8 {
        self.volume
    }

    /// Sets master volume, returning the value actually stored.
    pub fn set_volume(&mut self, percent: u8) -> u8 {
        self.volume = percent.min(100);
        self.volume
    }

    /// Whether output is muted.
    pub const fn muted(&self) -> bool {
        self.muted
    }

    /// Mutes or unmutes output without changing the stored volume.
    pub fn set_muted(&mut self, muted: bool) -> bool {
        self.muted = muted;
        muted
    }

    /// Selected output index.
    pub const fn output(&self) -> usize {
        self.output
    }

    /// Selects an output if `index < count`; returns `false` unchanged otherwise.
    pub fn select_output(&mut self, index: usize, count: usize) -> bool {
        if index >= count {
            return false;
        }
        self.output = index;
        true
    }

    /// Gain applied to PCM samples (`0..=100`), zero while muted.
    pub const fn effective_percent(&self) -> u8 {
        if self.muted {
            0
        } else {
            self.volume
        }
    }
}

impl Default for AudioState {
    fn default() -> Self {
        Self::new()
    }
}
