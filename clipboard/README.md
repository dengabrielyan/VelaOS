# `rustos-clipboard`

Компактный односоставный буфер обмена для редактора и файлового менеджера
RustOS. `#![no_std]`, только `core`, без heap, `unsafe`, зависимостей и
потоков.

## Контракт

```rust
pub const TEXT_CAPACITY: usize = 8192;

pub struct Clipboard;
impl Clipboard {
    pub const fn new() -> Self;
    pub fn clear(&mut self);
    pub fn set_text(&mut self, text: &str) -> bool;
    pub fn text(&self) -> Option<&str>;
    pub fn set_item(&mut self, id: u16, cut: bool);
    pub fn item(&self) -> Option<(u16, bool)>;
    pub fn invalidate(&mut self, id: u16);
}
```

- `Clipboard::new()` — `const`-конструктор пустого буфера; работает как
  `const CLIP: Clipboard = Clipboard::new();` и как обычный вызов.
- Буфер хранит ровно одну запись: пусто, текст либо элемент файлового
  менеджера `(id, cut)`. `set_text` и `set_item` заменяют запись любого
  предыдущего типа, `clear` делает буфер пустым.
- `set_text` принимает не более `8192` байт UTF-8. При длине больше лимита
  возвращает `false` без усечения и без изменения прежней записи (текста или
  элемента). Пустая строка — допустимая текстовая запись. `text()` возвращает
  `Some(&str)` только для текстовой записи.
- `item()` возвращает `Some((id, cut))` только для записи-элемента.
- `invalidate(id)` очищает буфер только тогда, когда текущая запись — элемент
  с совпадающим `id`; текст и элемент с другим `id` не затрагиваются.

## Интеграция

```toml
rustos-clipboard = { path = "../clipboard" }
```

```rust
use rustos_clipboard::Clipboard;

const INITIAL_CLIPBOARD: Clipboard = Clipboard::new();
let mut clipboard = INITIAL_CLIPBOARD; // либо поле состояния GUI

// Редактор:
// if clipboard.set_text(selected_text) { /* успех */ }

// Файловый менеджер:
// clipboard.set_item(object_id, true);
// if clipboard.item() == Some((object_id, true)) { /* вставка/вырезание */ }

// При удалении объекта:
// clipboard.invalidate(object_id);
```

## Проверка

Из каталога `clipboard/`:

```sh
cargo test
cargo build --release --target x86_64-unknown-uefi
```

Host-тесты покрывают `const`-конструктор, границы 8192/8193 байта, UTF-8,
пустую строку, сохранение старой записи при отказе, взаимное замещение
текста/элемента и `invalidate` для совпадающего и несовпадающего `id`.
