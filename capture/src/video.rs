//! Video capture controller trait and preview session.
//!
//! Like the audio session, preview starts OFF: `poll` before `start` never
//! touches the transport and `stop` releases the streaming interface.

use crate::state::{CaptureError, LinkState, SourceKind, Verification};
use crate::uvc::{SelectedFormat, UvcFormatKind, VideoConfig};

/// Description of a delivered frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameInfo {
    /// Monotonic preview frame counter starting at 1.
    pub sequence: u32,
    /// Valid bytes in `frame()`.
    pub bytes: usize,
    /// Frame width in pixels.
    pub width: u16,
    /// Frame height in pixels.
    pub height: u16,
    /// Codec of the frame bytes.
    pub kind: UvcFormatKind,
    /// UVC presentation timestamp when present.
    pub pts: Option<u32>,
    /// UVC frame ID bit.
    pub fid: bool,
}

/// Static description of a video capture controller.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VideoCaptureInfo {
    /// Real hardware or virtual camera.
    pub source: SourceKind,
    /// Verification level that may be claimed for this path.
    pub verification: Verification,
    /// Short ASCII label for diagnostics.
    pub label: &'static str,
    /// Size of the frame buffer available to the controller.
    pub max_frame_bytes: usize,
}

/// Camera interface consumed by [`VideoPreviewSession`]. UVC over xHCI and the
/// virtual camera both implement it.
pub trait VideoCaptureController {
    /// Describe source and verification level.
    fn info(&self) -> VideoCaptureInfo;
    /// Current link state.
    fn state(&self) -> LinkState;
    /// Explicit enable: negotiate and start streaming. Releases everything on
    /// failure.
    fn start_preview(&mut self, config: VideoConfig) -> Result<SelectedFormat, CaptureError>;
    /// Stop streaming and release the interface. Idempotent.
    fn stop_preview(&mut self) -> Result<(), CaptureError>;
    /// Non-blocking: pump the transport and return the next validated frame.
    fn poll_frame(&mut self) -> Result<Option<FrameInfo>, CaptureError>;
    /// Bytes of the most recent frame, or an empty slice.
    fn frame(&self) -> &[u8];
    /// Metadata of the most recent frame.
    fn frame_info(&self) -> Option<FrameInfo>;
}

/// Preview session wrapping a [`VideoCaptureController`] with explicit
/// start/stop and privacy indicator state.
pub struct VideoPreviewSession<C: VideoCaptureController> {
    controller: C,
    active: bool,
    frames_seen: u64,
    polls: u64,
    last_error: Option<CaptureError>,
}

impl<C: VideoCaptureController> VideoPreviewSession<C> {
    /// Wrap a controller. Preview stays off until `start`.
    pub fn new(controller: C) -> Self {
        Self {
            controller,
            active: false,
            frames_seen: 0,
            polls: 0,
            last_error: None,
        }
    }

    /// Underlying controller.
    pub fn controller(&self) -> &C {
        &self.controller
    }

    /// Mutable underlying controller (diagnostics/tests only).
    pub fn controller_mut(&mut self) -> &mut C {
        &mut self.controller
    }

    /// Explicit enable: start preview and return the negotiated format.
    pub fn start(&mut self, config: VideoConfig) -> Result<SelectedFormat, CaptureError> {
        if self.active {
            return Err(CaptureError::AlreadyActive);
        }
        let selected = self.controller.start_preview(config)?;
        self.active = true;
        self.frames_seen = 0;
        self.polls = 0;
        self.last_error = None;
        Ok(selected)
    }

    /// Whether preview is active (the visible camera indicator value).
    pub fn is_previewing(&self) -> bool {
        self.active
    }

    /// Pump the controller once. Before `start` this is `Ok(None)` and does not
    /// touch the transport.
    pub fn poll(&mut self) -> Result<Option<FrameInfo>, CaptureError> {
        if !self.active {
            return Ok(None);
        }
        self.polls += 1;
        match self.controller.poll_frame() {
            Ok(Some(info)) => {
                self.frames_seen += 1;
                Ok(Some(info))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                self.active = false;
                self.last_error = Some(error);
                let _ = self.controller.stop_preview();
                Err(error)
            }
        }
    }

    /// Stop preview and release the camera. Idempotent.
    pub fn stop(&mut self) -> Result<(), CaptureError> {
        self.active = false;
        match self.controller.stop_preview() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.last_error = Some(error);
                Err(error)
            }
        }
    }

    /// Bytes of the latest preview frame.
    pub fn frame(&self) -> &[u8] {
        self.controller.frame()
    }

    /// Metadata of the latest preview frame.
    pub fn frame_info(&self) -> Option<FrameInfo> {
        self.controller.frame_info()
    }

    /// Frames delivered during the current/last preview.
    pub fn frames_seen(&self) -> u64 {
        self.frames_seen
    }

    /// Poll calls made while preview was active.
    pub fn polls(&self) -> u64 {
        self.polls
    }

    /// Last error reported by the controller.
    pub fn last_error(&self) -> Option<CaptureError> {
        self.last_error
    }
}
