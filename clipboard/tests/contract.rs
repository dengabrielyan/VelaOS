use rustos_clipboard::{Clipboard, TEXT_CAPACITY};

const CONST_CLIPBOARD: Clipboard = Clipboard::new();

#[test]
fn const_and_runtime_constructors_start_empty() {
    assert_eq!(CONST_CLIPBOARD.text(), None);
    assert_eq!(CONST_CLIPBOARD.item(), None);

    let clipboard = Clipboard::new();
    assert_eq!(clipboard.text(), None);
    assert_eq!(clipboard.item(), None);
}

#[test]
fn set_text_stores_utf8_and_empty_text() {
    let mut clipboard = Clipboard::new();

    assert!(clipboard.set_text(""));
    assert_eq!(clipboard.text(), Some(""));
    assert_eq!(clipboard.item(), None);

    assert!(clipboard.set_text("Привет, RustOS!"));
    assert_eq!(clipboard.text(), Some("Привет, RustOS!"));

    clipboard.clear();
    assert_eq!(clipboard.text(), None);
    assert_eq!(clipboard.item(), None);
}

#[test]
fn exact_capacity_is_accepted() {
    let mut clipboard = Clipboard::new();
    let exact = [b'a'; TEXT_CAPACITY];

    assert!(clipboard.set_text(core::str::from_utf8(&exact).unwrap()));
    assert_eq!(
        clipboard.text(),
        Some(core::str::from_utf8(&exact).unwrap())
    );
}

#[test]
fn oversized_text_is_rejected_without_truncation_or_data_loss() {
    let mut clipboard = Clipboard::new();
    assert!(clipboard.set_text("keep me"));

    let too_long = [b'x'; TEXT_CAPACITY + 1];
    assert!(!clipboard.set_text(core::str::from_utf8(&too_long).unwrap()));
    assert_eq!(clipboard.text(), Some("keep me"));
    assert_eq!(clipboard.item(), None);

    clipboard.clear();
    assert!(!clipboard.set_text(core::str::from_utf8(&too_long).unwrap()));
    assert_eq!(clipboard.text(), None);
    assert_eq!(clipboard.item(), None);
}

#[test]
fn utf8_multibyte_limit_is_measured_in_bytes() {
    let mut clipboard = Clipboard::new();
    let exact = "é".repeat(TEXT_CAPACITY / 2);
    assert_eq!(exact.len(), TEXT_CAPACITY);
    assert!(clipboard.set_text(&exact));
    assert_eq!(clipboard.text(), Some(exact.as_str()));

    let too_long = "é".repeat(TEXT_CAPACITY / 2 + 1);
    assert!(too_long.len() > TEXT_CAPACITY);
    assert!(!clipboard.set_text(&too_long));
    assert_eq!(clipboard.text(), Some(exact.as_str()));
}

#[test]
fn item_replaces_text_and_vice_versa() {
    let mut clipboard = Clipboard::new();

    clipboard.set_item(42, true);
    assert_eq!(clipboard.item(), Some((42, true)));
    assert_eq!(clipboard.text(), None);

    clipboard.set_item(7, false);
    assert_eq!(clipboard.item(), Some((7, false)));

    assert!(clipboard.set_text("replacement"));
    assert_eq!(clipboard.text(), Some("replacement"));
    assert_eq!(clipboard.item(), None);

    clipboard.set_item(u16::MAX, true);
    assert_eq!(clipboard.item(), Some((u16::MAX, true)));
    assert_eq!(clipboard.text(), None);
}

#[test]
fn oversized_text_preserves_item_entry() {
    let mut clipboard = Clipboard::new();
    clipboard.set_item(99, true);
    let too_long = [b'z'; TEXT_CAPACITY + 1];

    assert!(!clipboard.set_text(core::str::from_utf8(&too_long).unwrap()));
    assert_eq!(clipboard.item(), Some((99, true)));
    assert_eq!(clipboard.text(), None);
}

#[test]
fn invalidate_clears_only_matching_item() {
    let mut clipboard = Clipboard::new();
    clipboard.set_item(17, true);

    clipboard.invalidate(18);
    assert_eq!(clipboard.item(), Some((17, true)));

    clipboard.invalidate(17);
    assert_eq!(clipboard.item(), None);
    assert_eq!(clipboard.text(), None);
}

#[test]
fn invalidate_matches_id_for_cut_and_copy_items() {
    let mut clipboard = Clipboard::new();
    clipboard.set_item(5, false);
    clipboard.invalidate(5);
    assert_eq!(clipboard.item(), None);

    clipboard.set_item(6, true);
    clipboard.invalidate(6);
    assert_eq!(clipboard.item(), None);
}

#[test]
fn invalidate_never_clears_text_or_empty_state() {
    let mut clipboard = Clipboard::new();
    assert!(clipboard.set_text("editor text"));

    clipboard.invalidate(0);
    clipboard.invalidate(u16::MAX);
    assert_eq!(clipboard.text(), Some("editor text"));

    clipboard.clear();
    clipboard.invalidate(1);
    assert_eq!(clipboard.text(), None);
    assert_eq!(clipboard.item(), None);
}
