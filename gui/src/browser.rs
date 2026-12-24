//! GUI adapter for the RustOS browser widget.
//!
//! The bounded state machine, HTML parser, page layout, renderer and download
//! manager live in the `rustos-browser` crate. This adapter keeps shell-ui
//! decoupled from host I/O: shell-ui forwards keys/mouse/wheel and calls
//! `paint`, while release/kernel feeds network/exchange events through a
//! [`BrowserDriver`] implementation and handles [`OpenInFiles`] requests.

use rustos_console::surface::Surface;
use rustos_console::Rect;

use crate::geom::Point;
use crate::input::Key;

pub use rustos_browser::{
    BrowserCommand, BrowserDriver, BrowserErrorKind, BrowserKey, BrowserLayout, DownloadInfo,
    DownloadState, DriverError, DriverSink, FetchCommand, FetchKind, LoadState, OpenInFiles,
    PageViewport, Text, MAX_DOWNLOAD_ERROR_BYTES, MAX_DOWNLOADS, MAX_ERROR_BYTES, MAX_HISTORY,
    MAX_LINKS, MAX_LINK_URL_BYTES, MAX_NAME_BYTES, MAX_PAGE_TEXT_BYTES, MAX_PATH_BYTES,
    MAX_STATUS_BYTES, MAX_TITLE_BYTES, MAX_URL_BYTES,
};

/// Browser window state owned by `Ui`.
pub struct Browser {
    core: rustos_browser::Browser,
}

impl Default for Browser {
    fn default() -> Self {
        Self::new()
    }
}

impl Browser {
    pub const fn new() -> Self {
        Self {
            core: rustos_browser::Browser::new(),
        }
    }

    /// Underlying state machine (status/accessors for release and tests).
    pub fn core(&self) -> &rustos_browser::Browser {
        &self.core
    }

    pub fn core_mut(&mut self) -> &mut rustos_browser::Browser {
        &mut self.core
    }

    /// Client rectangle used by the browser (leaves room for the rounded
    /// lower window corners, matching the viewer).
    pub fn bounds(client: Rect) -> Rect {
        crate::layout::viewer_bounds(client)
    }

    /// Paint into the client rectangle; only `bounds ∩ dirty ∩ surface` is
    /// touched and partial dirty redraws equal a full repaint inside dirty.
    pub fn paint(&self, surface: &mut Surface<'_>, client: Rect, dirty: Rect) {
        let bounds = Self::bounds(client);
        if bounds.is_empty() || dirty.is_empty() {
            return;
        }
        self.core.paint(surface, bounds, dirty);
    }

    /// Route a semantic shell key to the browser. Returns `true` when the
    /// window should be damaged/repainted.
    pub fn handle_key(&mut self, key: Key, shift: bool, ctrl: bool, client: Rect) -> bool {
        let Some(key) = map_key(key) else {
            return false;
        };
        self.core.handle_key(key, shift, ctrl, Self::bounds(client))
    }

    /// Route a left-button click (on release) to the browser.
    pub fn handle_click(&mut self, point: Point, client: Rect) -> bool {
        self.core
            .handle_click(Self::bounds(client), point.x, point.y)
    }

    /// Route a PS/2 wheel notch while the cursor is over the browser.
    pub fn handle_wheel(&mut self, wheel: i8, client: Rect) -> bool {
        self.core.handle_wheel(wheel, Self::bounds(client))
    }

    /// Poll the host network/exchange driver; returns `true` if visible state
    /// changed. Release should call this from the GUI main loop and damage the
    /// browser window when it returns true.
    pub fn poll(&mut self, driver: &mut dyn BrowserDriver) -> bool {
        self.core.poll(driver)
    }

    pub fn layout(&self, client: Rect) -> BrowserLayout {
        self.core.layout(Self::bounds(client))
    }

    pub fn take_open_in_files(&mut self) -> Option<OpenInFiles> {
        self.core.take_open_in_files()
    }

    pub fn status_line(&self) -> Text<MAX_STATUS_BYTES> {
        self.core.status_line()
    }

    pub fn navigate(&mut self, url: &str) -> bool {
        self.core.navigate(url)
    }

    pub fn focus_address(&mut self) -> bool {
        self.core.focus_address()
    }

    pub fn cancel(&mut self) -> bool {
        self.core.cancel()
    }

    pub fn open_download_in_files(&mut self, index: usize) -> bool {
        self.core.open_download_in_files(index)
    }
}

fn map_key(key: Key) -> Option<BrowserKey> {
    Some(match key {
        Key::Char(byte) => BrowserKey::Char(byte),
        Key::Enter => BrowserKey::Enter,
        Key::Escape => BrowserKey::Escape,
        Key::Backspace => BrowserKey::Backspace,
        Key::Delete => BrowserKey::Delete,
        Key::Up => BrowserKey::Up,
        Key::Down => BrowserKey::Down,
        Key::Left => BrowserKey::Left,
        Key::Right => BrowserKey::Right,
        Key::PageUp => BrowserKey::PageUp,
        Key::PageDown => BrowserKey::PageDown,
        Key::Home => BrowserKey::Home,
        Key::End => BrowserKey::End,
        Key::Tab => BrowserKey::Tab,
        Key::Start => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Buttons, MousePacket};
    use crate::wm::WindowKind;
    use crate::{paint::paint_scene, theme, Ui};
    use rustos_console::gop::PixelLayout;

    fn packet(dx: i32, dy: i32, left: bool) -> MousePacket {
        MousePacket {
            dx,
            dy,
            wheel: 0,
            buttons: Buttons {
                left,
                ..Buttons::default()
            },
            overflow: false,
        }
    }

    #[test]
    fn shell_routes_browser_keys_click_stop_and_paints() {
        let mut ui = Ui::new(900, 680);
        assert_eq!(
            ui.open_window(WindowKind::Browser),
            crate::ui::Effect::WindowOpened(WindowKind::Browser)
        );
        let window = *ui.wm.find_kind(WindowKind::Browser).unwrap();
        let client = window.client_rect();

        // Ctrl+L focuses/selects the address bar; typing replaces it; Enter
        // starts navigation and leaves the browser in Connecting.
        assert_eq!(ui.handle_key(Key::Char(0x0c), false, true), crate::ui::Effect::None);
        assert!(ui.browser.core().is_editing_address());
        for byte in b"example.test/page" {
            let _ = ui.handle_key(Key::Char(*byte), false, false);
        }
        assert_eq!(ui.browser.core().address(), "example.test/page");
        let _ = ui.handle_key(Key::Enter, false, false);
        assert_eq!(ui.browser.core().state(), LoadState::Connecting);
        assert_eq!(ui.browser.core().current_url(), "http://example.test/page");
        assert!(!ui.browser.core().is_editing_address());

        // The toolbar Stop/Reload button is clickable through shell routing.
        let layout = ui.browser.layout(client);
        let stop = layout.reload;
        let target = Point::new(
            (stop.x + stop.w / 2) as i32,
            (stop.y + stop.h / 2) as i32,
        );
        let delta = Point::new(target.x - ui.cursor.x, target.y - ui.cursor.y);
        let _ = ui.handle_mouse(packet(delta.x, delta.y, false));
        let _ = ui.handle_mouse(packet(0, 0, true));
        let _ = ui.handle_mouse(packet(0, 0, false));
        assert_eq!(ui.browser.core().state(), LoadState::Cancelled);

        // Painting the whole scene includes the Browser client without panic.
        const W: usize = 900;
        const H: usize = 680;
        let mut memory = vec![0u8; W * H * 4];
        let mut surface = unsafe {
            Surface::new(&mut memory, W, H, W * 4, PixelLayout::Bgrx32)
        };
        paint_scene(&mut surface, Rect::new(0, 0, W, H), &ui);
        let mut colored = 0usize;
        for y in client.y..client.bottom().min(H) {
            for x in client.x..client.right().min(W) {
                let pixel = surface.read_color(x, y).unwrap().to_u32();
                if pixel != theme::WINDOW_CLIENT.to_u32() {
                    colored += 1;
                }
            }
        }
        assert!(colored > 200, "browser did not paint inside its client");
    }
}
