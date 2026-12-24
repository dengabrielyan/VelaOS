//! Prove the editing model performs no heap allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rustos_text_editor::*;

struct CountingAlloc;

static TRACK: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn note_alloc() {
    if TRACK.load(Ordering::Relaxed) {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_alloc();
        System.realloc(ptr, layout, new_size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

#[test]
fn editing_model_operations_do_not_allocate() {
    // Allocate the editor and test inputs before enabling the tracker.
    let mut boxed = Box::new(TextEditor::new());
    let editor = &mut *boxed;
    let big = "x".repeat(MAX_TEXT_BYTES);
    const TEXT: &str = "Привет, мир!\nЁлка — 100 ₽\nabc";

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);

    let loaded = editor.load(TEXT);
    let moved_end = editor.move_doc_end(false);
    let typed = editor.insert_char('!');
    let typed_more = editor.insert_str(" Ещё");
    let extended = editor.move_left(true);
    let selected_nonempty = !editor.selected_text().is_empty();
    let selection_present = editor.selection().is_some();
    let text_before_edit_has_bang = editor.text().contains('!');
    let lines = editor.line_count();
    let range = editor.line_range(0);
    let column = editor.cursor_line_column();
    let backspaced = editor.backspace();
    let undone = editor.undo();
    let redone = editor.redo();
    let all = editor.select_all();
    let removed = editor.delete_selection();
    let cleared = editor.clear_selection();
    let loaded_again = editor.load(TEXT);
    let moved_down = editor.move_down(false);
    let typed_again = editor.insert_char('z');
    let undone_again = editor.undo();
    let all_again = editor.select_all();
    let replaced = editor.insert_str(&big);
    let undo_big = editor.undo();
    let redo_big = editor.redo();
    let undone_big = editor.undo();
    let undo_last = editor.undo();
    let undo_none = editor.undo();
    let cleared_doc = {
        editor.clear();
        editor.is_empty()
    };

    TRACK.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);
    assert_eq!(allocs, 0, "editing operations allocated {allocs} times");

    assert!(loaded);
    assert!(moved_end);
    assert!(typed);
    assert!(typed_more);
    assert!(extended);
    assert!(selection_present);
    assert!(selected_nonempty);
    assert!(text_before_edit_has_bang);
    assert_eq!(lines, 3);
    assert_eq!(range, Some((0, TEXT.find('\n').unwrap())));
    assert!(column.0 <= 2);
    assert!(backspaced);
    assert!(undone);
    assert!(redone);
    assert!(all);
    assert!(removed);
    assert!(!cleared);
    assert!(loaded_again);
    assert!(moved_down);
    assert!(typed_again);
    assert!(undone_again);
    assert!(all_again);
    assert!(replaced);
    assert!(undo_big);
    assert!(redo_big);
    assert!(undone_big);
    assert!(!undo_last);
    assert!(!undo_none);
    assert!(cleared_doc);
}
