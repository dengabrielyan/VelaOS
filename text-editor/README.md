# `rustos-text-editor` — модель UTF-8 редактора для RustOS

Отдельный `#![no_std]`-крейт без графики, без heap, без зависимостей и без
`unsafe` (`#![forbid(unsafe_code)]`). Это конечный автомат редактирования
документа для подключения к UI/клавиатуре RustOS: текст, курсор, выделение,
навигация по строкам, удаление и ограниченные undo/redo.

```toml
[dependencies]
rustos-text-editor = { path = "../text-editor" }
```

## Фиксированные пределы и размер

| Параметр | Константа | Значение |
| --- | --- | ---: |
| Текст документа (UTF-8) | `MAX_TEXT_BYTES` | 8192 B |
| Записей undo/redo | `MAX_HISTORY_ENTRIES` | 128 |
| Байтов дельт undo/redo | `MAX_HISTORY_BYTES` | 32768 B |
| Верхняя граница всей структуры | `MAX_STRUCT_BYTES` | 49152 B (48 KiB) |

Фактический `size_of::<TextEditor>()` на x86-64 — **43 278 B** (42.3 KiB),
проверяется compile-time `const` assert-ом и host-тестом. Внутри:

* `text: [u8; 8192]` — UTF-8 документ;
* `history_pool: [u8; 32768]` — старые/новые байты вытесненных/сохранённых
  правок;
* `entries: [Entry; 128]` — метаданные правок и позиции курсора/якоря до и
  после;
* счётчики длины, курсора, якоря, вершины истории и preferred column.

## Контракт

* **UTF-8.** Все позиции (`cursor`, `anchor`, аргументы `set_cursor`,
  `set_selection`, `line_range`, `line_column`) — байтовые смещения в
  `text()`, всегда на границе UTF-8 code point. Неверные смещения
  отклоняются без изменения состояния.
* **Выделение.** Хранятся `anchor` и `cursor`; выделение — упорядоченный
  диапазон между ними, пусто при `anchor == cursor`. `selection()` возвращает
  `Option<(start, end)>`, `selected_text()` — срез или `""`.
* **Редактирование.** `insert_char`/`insert_str` заменяют выделение и ставят
  курсор после вставленного текста. `backspace` удаляет выделение или
  предыдущий Unicode scalar; `delete` — выделение или следующий scalar.
  `delete_selection` удаляет только выделение. Все методы возвращают `true`
  только если документ изменился; одно изменение — одна запись undo.
* **Переполнение текста.** Если вставка превышает `MAX_TEXT_BYTES` (8192
  байта), она отклоняется целиком: текст, курсор, выделение и история не
  меняются. `load` текста длиннее лимита возвращает `false` без изменений.
  Частичной вставки/обрезки UTF-8 нет.
* **Строки.** Разделитель строк — только `'\n'`. `line_count()` считает строки
  (пустой документ — одна пустая строка), `line_range(line)` возвращает
  `(start, end)` без завершающего `'\n'`, `line_column(offset)` и
  `cursor_line_column()` — `(line, column)`, где column — число Unicode
  scalar от начала строки. Ширина табуляции, combining clusters, мягкий
  перенос и wide-char отрисовка — ответственность UI. `\r` не нормализуется
  и является обычным символом.
* **Навигация.** `move_left/right/up/down/home/end/doc_start/doc_end` имеют
  параметр `extend: bool`. Без `extend` выделение снимается; Left/Right на
  непустом выделении сворачивают его к началу/концу, Home/End идут к
  началу/концу строки активного курсора. С `extend` якорь сохраняется.
  Up/Down сохраняют preferred column при переходе через короткие/длинные
  строки; на первой/последней строке — no-op. Любое горизонтальное движение,
  ввод, удаление, undo/redo или `set_cursor` сбрасывают preferred column.
* **Undo/redo.** Каждая правка хранит `pos`, длины, старые и новые байты, а
  также `cursor`/`anchor` до и после. `undo()`/`redo()` восстанавливают и
  текст, и курсор/выделение (включая направление). Новая правка после undo
  очищает redo-ветку. При переполнении по числу записей (128) или байтам
  дельт (32768) вытесняются самые старые undo-записи; redo-записи используют
  те же лимиты. Любая допустимая правка (максимум 8192 старых + 8192 новых
  байт) помещается в пустой пул, поэтому последняя правка всегда отменяема.
  `load`/`clear` очищают историю.
* **Безопасность.** Нет паник на пользовательский ввод, переполнений
  арифметики, `unsafe`, heap-аллокаций и внешних зависимостей. Вся арифметика
  длин/смещений проверяется до изменения состояния.

## Компактный API

```rust
// Пределы
MAX_TEXT_BYTES, MAX_HISTORY_ENTRIES, MAX_HISTORY_BYTES, MAX_STRUCT_BYTES

// Создание/загрузка/текст
TextEditor::new() / Default
load(&str) -> bool              // заменить документ, курсор в 0, история очищена
clear()
text() -> &str
len() -> usize                  // в UTF-8 байтах
is_empty() -> bool
remaining_capacity() -> usize

// Курсор, выделение, строки
cursor() -> usize
anchor() -> usize
has_selection() -> bool
selection() -> Option<(usize, usize)>
selected_text() -> &str
set_cursor(offset) -> bool
set_selection(anchor, cursor) -> bool
select_all() -> bool
clear_selection() -> bool
line_count() -> usize
line_range(line) -> Option<(usize, usize)>
line_column(offset) -> Option<(usize, usize)>
cursor_line_column() -> (usize, usize)

// Редактирование
insert_char(char) -> bool
insert_str(&str) -> bool
backspace() -> bool             // Backspace
delete() -> bool                // Delete (вперёд)
delete_selection() -> bool

// Навигация (все с extend: bool)
move_left(extend) / move_right(extend)
move_up(extend) / move_down(extend)
move_home(extend) / move_end(extend)
move_doc_start(extend) / move_doc_end(extend)

// История
undo() -> bool / redo() -> bool
can_undo() -> bool / can_redo() -> bool
undo_depth() -> usize / redo_depth() -> usize
history_bytes() -> usize
```

## Подключение клавиатуры в UI

Модель не знает про скан-коды; UI вызывает методы напрямую:

| Событие UI | Вызов модели |
| --- | --- |
| Ввод символа / Enter | `insert_char(ch)` (`'\n'` для Enter) |
| Backspace / Delete | `backspace()` / `delete()` |
| ← → ↑ ↓ | `move_left(false)` и т.п. |
| Shift + стрелки / Home / End | `move_*(true)` |
| Home / End / Ctrl+Home / Ctrl+End | `move_home(false)` и т.п. |
| Ctrl+A / Esc | `select_all()` / `clear_selection()` |
| Ctrl+C | скопировать `selected_text()` в буфер UI |
| Ctrl+X | скопировать `selected_text()`, затем `delete_selection()` |
| Ctrl+V | `insert_str(clipboard.as_str())` |
| Ctrl+Z / Ctrl+Y | `undo()` / `redo()` |

Мышь: клик — `set_cursor(offset)`, протяжка — `set_selection(anchor, cursor)`.
Отрисовка: `text()`/`line_range()` для строк, `cursor_line_column()` для
каретки, `selected_text()`/`selection()` для подсветки. Модель не выделяет
память и не зависит от графики.

## Проверка

```sh
cd text-editor
cargo test --all-targets
cargo test --all-targets --release
cargo clippy --all-targets -- -D warnings
cargo build --release --target x86_64-unknown-uefi
```

Реально выполнено:

* `cargo test --all-targets` и `--release`: **12 тестов прошли** —
  11 в `tests/model.rs` и 1 в `tests/no_alloc.rs`.
  * `limits_and_struct_size_contract` — `size_of::<TextEditor>() == 43278 B
    <= 49152 B`, пустое состояние;
  * `typing_utf8_editing_and_line_metadata` — ввод ASCII/кириллицы/`₽`,
    Backspace/Delete по Unicode scalar, вставка в середину UTF-8;
  * `utf8_boundaries_invalid_offsets_and_line_columns` — отказ от середины
    многобайтового символа, `line_range`/`line_column`;
  * `selection_movement_and_replacement` — Shift-навигация, сворачивание
    выделения, замена/удаление, восстановление направления выделения;
  * `line_navigation_prefers_column_and_resets_on_horizontal_moves` — Up/Down
    с preferred column, кириллические колонки, Home/End/Doc;
  * `undo_redo_branching_and_selection_state` — redo-ветка и восстановление
    курсора/выделения;
  * `fixed_history_entry_limit_evicts_oldest_edits` — 128 записей, вытеснение
    старых, 128 undo/redo;
  * `fixed_history_byte_limit_evicts_oldest_edits_and_compacts_pool` — 32768
    байт пула, compaction, многошаговый undo/redo;
  * `capacity_overflow_is_atomic_and_history_stays_safe` — 8192 байта,
    атомарный отказ вставки/загрузки, сохранность выделения и истории;
  * `load_clear_and_remaining_capacity`;
  * `randomized_history_and_utf8_invariants` — 2500 детерминированных
    случайных операций с эталонной историей и проверкой всех инвариантов
    (UTF-8 границы, выделение, строки, undo/redo, лимиты);
  * `tests/no_alloc.rs` — считающий `GlobalAlloc`: все операции модели
    выполняются с 0 аллокаций.
* `cargo clippy --all-targets -- -D warnings` — без предупреждений.
* `cargo build --release --target x86_64-unknown-uefi` — успешно; библиотека
  `no_std`, без зависимостей.
* В `src/` не используется `unsafe` (`#![forbid(unsafe_code)]`), нет `alloc`
  и `f32`/`f64`.

## Границы работы

GUI, отрисовка, клавиатурные скан-коды, буфер обмена между приложениями,
мягкий перенос строк и расчёт ширины символов не входят в эту библиотеку и
подключаются в UI отдельно. В этой сессии GUI/QEMU не запускались; проверены
host-тесты, release-тесты, clippy и UEFI-сборка.
