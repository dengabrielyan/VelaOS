//! Parallel track groups with a shared elapsed-time clock.

use crate::tween::{AnimValue, Tween};

/// One animation placed on a timeline.
///
/// A track adds a timeline-relative start offset to a [`Tween`]. Sampling
/// before `start_ms` returns the tween's starting pose and still reports the
/// track as active, because it has a scheduled animation that has not
/// finished yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Track<T> {
    tween: Tween<T>,
    start_ms: u64,
}

impl<T> Track<T> {
    /// Create a track that starts at timeline time zero.
    pub const fn new(tween: Tween<T>) -> Self {
        Self { tween, start_ms: 0 }
    }

    /// Create a track with a start offset on its timeline.
    pub const fn starting_at(tween: Tween<T>, start_ms: u64) -> Self {
        Self { tween, start_ms }
    }

    /// Set the timeline-relative start offset in milliseconds.
    pub const fn with_start(mut self, start_ms: u64) -> Self {
        self.start_ms = start_ms;
        self
    }

    /// Timeline-relative start offset in milliseconds.
    pub const fn start_ms(&self) -> u64 {
        self.start_ms
    }

    /// Inspect the underlying tween.
    pub const fn tween(&self) -> &Tween<T> {
        &self.tween
    }

    /// Consume the track and return its tween.
    pub fn into_tween(self) -> Tween<T> {
        self.tween
    }

    /// True while this track is pending, delaying or still running.
    ///
    /// Before `start_ms`, the track is considered active because its future
    /// animation still needs repainting. After the start offset, the
    /// underlying tween's predicate decides.
    pub fn is_active_at(&self, elapsed_ms: u64) -> bool {
        if elapsed_ms < self.start_ms {
            true
        } else {
            self.tween.is_active_at(elapsed_ms - self.start_ms)
        }
    }

    /// The inverse of [`Track::is_active_at`].
    pub fn is_finished_at(&self, elapsed_ms: u64) -> bool {
        !self.is_active_at(elapsed_ms)
    }
}

impl<T: AnimValue> Track<T> {
    /// Sample the track at timeline time `elapsed_ms`.
    pub fn value_at(&self, elapsed_ms: u64) -> T {
        if elapsed_ms < self.start_ms {
            self.tween.value_at(0)
        } else {
            self.tween.value_at(elapsed_ms - self.start_ms)
        }
    }
}

/// A fixed-capacity group of parallel animation tracks.
///
/// `N` is chosen by the caller, so no allocator is needed. Use separate
/// timelines when different properties have different value types (for
/// example a `Fix` scale/fade group and an `i32` slide/opacity group).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeline<T, const N: usize> {
    tracks: [Track<T>; N],
}

/// Alias for [`Timeline`], emphasizing a group of related tracks.
pub type Group<T, const N: usize> = Timeline<T, N>;

impl<T, const N: usize> Timeline<T, N> {
    /// Build a timeline from its track array.
    pub const fn new(tracks: [Track<T>; N]) -> Self {
        Self { tracks }
    }

    /// Access all tracks.
    pub const fn tracks(&self) -> &[Track<T>; N] {
        &self.tracks
    }

    /// Mutably access all tracks.
    pub fn tracks_mut(&mut self) -> &mut [Track<T>; N] {
        &mut self.tracks
    }

    /// Access one track by index.
    pub fn track(&self, index: usize) -> Option<&Track<T>> {
        self.tracks.get(index)
    }

    /// Mutably access one track by index.
    pub fn track_mut(&mut self, index: usize) -> Option<&mut Track<T>> {
        self.tracks.get_mut(index)
    }

    /// True when at least one track is pending, delaying or animating.
    ///
    /// This is the predicate a compositor can use to decide whether it must
    /// keep repainting the rectangles affected by this group. An empty
    /// timeline is never active.
    pub fn is_active_at(&self, elapsed_ms: u64) -> bool {
        self.tracks
            .iter()
            .any(|track| track.is_active_at(elapsed_ms))
    }

    /// The inverse of [`Timeline::is_active_at`].
    pub fn is_finished_at(&self, elapsed_ms: u64) -> bool {
        !self.is_active_at(elapsed_ms)
    }

    /// Number of tracks still active at `elapsed_ms`.
    pub fn active_count(&self, elapsed_ms: u64) -> usize {
        self.tracks
            .iter()
            .filter(|track| track.is_active_at(elapsed_ms))
            .count()
    }
}

impl<T: AnimValue, const N: usize> Timeline<T, N> {
    /// Sample one track by index.
    pub fn value_at(&self, index: usize, elapsed_ms: u64) -> Option<T> {
        self.tracks
            .get(index)
            .map(|track| track.value_at(elapsed_ms))
    }

    /// Sample every track at the same timeline time.
    pub fn values_at(&self, elapsed_ms: u64) -> [T; N] {
        core::array::from_fn(|index| self.tracks[index].value_at(elapsed_ms))
    }
}
