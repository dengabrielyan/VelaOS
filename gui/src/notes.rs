//! Plain text documents backed by the mounted home tree.
use crate::{ui::Effect, Key, Ui, WindowKind};
use rustos_console::Rect;
use rustos_text_editor::TextEditor;

pub struct Note {
    pub id: Option<u16>,
    pub buffer: TextEditor,
    pub message: &'static str,
}
pub const ROW: usize = 21;
pub const ADV: usize = 8;

pub fn controls(c: Rect) -> [Rect; 4] {
    let pad = crate::theme::spacing::WINDOW_PAD_X;
    let gap = crate::theme::spacing::CONTROL_GAP;
    let h = crate::theme::spacing::PREFERRED_HIT_TARGET;
    [
        Rect::new(c.x + pad, c.y + 6, 58, h),
        Rect::new(c.x + pad + 58 + gap, c.y + 6, 58, h),
        Rect::new(c.right().saturating_sub(88 + pad), c.y + 6, 88, h),
        Rect::new(
            c.x + pad,
            c.y + 42,
            c.w.saturating_sub(pad * 2),
            c.h.saturating_sub(76),
        ),
    ]
}
impl Note {
    pub(crate) fn new() -> Self {
        Self {
            id: None,
            buffer: TextEditor::new(),
            message: "",
        }
    }
    pub fn origin(&self, r: Rect) -> (usize, usize) {
        let (row, col) = self.buffer.cursor_line_column();
        let lines = (r.h / ROW).max(1);
        let cols = (r.w.saturating_sub(16) / ADV).max(1);
        // Keep the caret visible without jumping to a new page at every wrap.
        (row.saturating_sub(lines - 1), col.saturating_sub(cols - 1))
    }
}
impl Ui {
    pub fn open_item(&mut self, id: u16) -> Effect {
        let Some(bytes) = self.desk.home.file(id) else {
            return self.open_folder(id);
        };
        let Ok(text) = core::str::from_utf8(bytes) else {
            return Effect::None;
        };
        if self.note.id != Some(id) {
            if !self.note.buffer.load(text) {
                return Effect::None;
            }
            self.note.id = Some(id);
            self.note.message = "";
        }
        self.open_window(WindowKind::Editor)
    }
    pub(crate) fn note_click(&mut self, window: u32, control: usize) {
        let Some(w) = self.wm.get(window) else {
            return;
        };
        let c = w.client_rect();
        let r = controls(c)[3];
        match control {
            0 => {
                self.note_key(Key::Char(26), false, true);
            }
            1 => {
                self.note_key(Key::Char(25), false, true);
            }
            2 => {
                self.note_key(Key::Char(19), false, true);
            }
            _ => {
                let (top, left) = self.note.origin(r);
                let row = top + (self.cursor.y as usize).saturating_sub(r.y) / ROW;
                let col = left + (self.cursor.x as usize + ADV / 2).saturating_sub(r.x + 8) / ADV;
                let b = &mut self.note.buffer;
                let offset = b.line_range(row).map_or(b.len(), |(a, z)| {
                    b.text()[a..z]
                        .char_indices()
                        .nth(col)
                        .map_or(z, |(i, _)| a + i)
                });
                b.set_cursor(offset);
                self.damage(c);
            }
        }
    }

    pub(crate) fn note_key(&mut self, key: Key, shift: bool, ctrl: bool) -> bool {
        let Some(id) = self.note.id else {
            return false;
        };
        let Some(w) = self.wm.find_kind(WindowKind::Editor) else {
            return false;
        };
        let c = w.client_rect();
        let b = &mut self.note.buffer;
        let mut writing = false;
        let mut save = false;
        let changed = match key {
            Key::Char(3 | 24) if ctrl => {
                if b.has_selection()
                    && self.desk.clipboard.set_text(b.selected_text())
                    && key == Key::Char(24)
                {
                    b.delete_selection()
                } else {
                    false
                }
            }
            Key::Char(22) if ctrl => {
                if let Some(s) = self.desk.clipboard.text() {
                    writing = true;
                    b.insert_str(s)
                } else {
                    false
                }
            }
            Key::Char(1) if ctrl => b.select_all(),
            Key::Char(26) if ctrl => b.undo(),
            Key::Char(25) if ctrl => b.redo(),
            Key::Char(19) if ctrl => {
                save = true;
                true
            }
            Key::Char(byte @ 32..=126) if !ctrl => {
                writing = true;
                b.insert_char(byte as char)
            }
            Key::Enter => {
                writing = true;
                b.insert_char('\n')
            }
            Key::Backspace => b.backspace(),
            Key::Delete => b.delete(),
            Key::Up => b.move_up(shift),
            Key::Down => b.move_down(shift),
            Key::Left => b.move_left(shift),
            Key::Right => b.move_right(shift),
            Key::Home if ctrl => b.move_doc_start(shift),
            Key::End if ctrl => b.move_doc_end(shift),
            Key::Home => b.move_home(shift),
            Key::End => b.move_end(shift),
            _ => return false,
        };
        self.note.message = if writing && !changed {
            "Document full"
        } else {
            ""
        };
        if save {
            self.desk.save_after = 0;
        }
        if changed && self.desk.home.file(id) != Some(b.text().as_bytes()) {
            if self.desk.home.write(id, b.text().as_bytes()).is_ok() {
                self.desk.dirty = true;
                self.desk.save_after = if save {
                    0
                } else {
                    self.ticks.saturating_add(50)
                };
                if let Some(w) = self.wm.find_kind(WindowKind::Files) {
                    let client = w.client_rect();
                    if let Some(file) = self
                        .desk
                        .home
                        .entry(id)
                        .filter(|e| Some(e.parent) == self.desk.folder)
                    {
                        self.files.set_size(file.name, file.size as u64);
                        self.damage(client);
                    }
                }
            } else {
                // Roll back a failed edit rather than claiming a successful save.
                if ctrl && key == Key::Char(26) {
                    b.redo();
                } else {
                    b.undo();
                }
                self.note.message = "Storage full · edit cancelled";
            }
        }
        self.damage(c);
        true
    }
}
