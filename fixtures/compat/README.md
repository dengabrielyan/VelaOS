# fixtures/compat: независимые Win64 GUI-приложения

В этом каталоге лежат три настоящих PE32+ x86-64 EXE с подсистемой Windows GUI
(`Subsystem=2`), собранные без CRT, mingw и clang: `rustc` используется только как
генератор COFF-объектов для `x86_64-unknown-uefi`, а линковка выполняется
`rust-lld` из sysroot. Внешние зависимости и сеть не используются.

## Контракт приложений

- Формат: PE32+ (`0x20B`), Machine `AMD64` (`0x8664`), `EXE`, `Subsystem=2`.
- Размер файла и `SizeOfImage` — не более 64 КиБ (фактически: файлы 4.5–5.5 КиБ,
  `SizeOfImage=0x4000`).
- Таблица импорта содержит только `kernel32.dll`, `user32.dll`, `gdi32.dll`;
  ordinals, CRT (`ucrtbase`/`msvcrt`), `.tls`, `.pdata`, CLR и delay-imports
  отсутствуют. Прямых `syscall`/`int 0x80` в `.text` нет.
- Точка входа имеет сигнатуру `extern "win64" fn entry() -> u32`. При успехе она
  возвращает `0` обычным `ret`; trampoline точки входа `pe-kernel` превращает
  возврат в `ExitProcess(0)`. При ошибке приложение вызывает `ExitProcess(1..99)`.
- Используется обычный Win64 ABI и обычные имена импортов `user32!CreateWindowExW`,
  `gdi32!Rectangle` и т.д. (не legacy-соглашение `win32-shim`).

| Файл | Размер | SizeOfImage | SHA-256 | Что проверяет |
|---|---:|---:|---|---|
| `gui_paint.exe` | 5632 | 0x4000 | `f8d0ed5deeb9e53918977e747c124f7537802dfd4a4fac39f57458c75838c6f4` | `RegisterClassExW`, `CreateWindowExW`, message loop, `WM_PAINT`, `BeginPaint`/`EndPaint`, GDI-примитивы (`Rectangle`, `Ellipse`, `RoundRect`, `MoveToEx`/`LineTo`, `Polyline`, `Polygon`, `SetPixel`), `TextOutW`/`DrawTextW`, `FillRect`, перерисовка по клику, закрытие по `Q`/`Esc`/`WM_CLOSE` |
| `gui_events.exe` | 5632 | 0x4000 | `8379268af00bb019575330ba7a28a67d4228f56693c48e9fe053b79a24b20483` | дочерние `STATIC`/`EDIT`/`BUTTON`/`BS_AUTOCHECKBOX`, `WM_COMMAND`/`BN_CLICKED`, `BM_CLICK`/`BM_SETCHECK`/`IsDlgButtonChecked`, `SetWindowTextW`, `SendMessageW`, `GetClientRect`, `FillRect`/`FrameRect`, `TextOutW`; закрытие по `Q`/`Esc`/`WM_CLOSE` |
| `gui_timer.exe` | 4608 | 0x4000 | `afd8a323255e60f88607f7092207243779c74883519ffe9c4126a8de89473fb9` | `SetTimer(100 ms)`, `WM_TIMER` (8 тиков прогресса), `KillTimer`, автоматическое `DestroyWindow`/`PostQuitMessage`, закрытие по `Q`/`Esc`; должен завершаться за ~0.8 с |

`gui_paint.exe` создаёт окно 560×430, `gui_events.exe` — 470×340,
`gui_timer.exe` — 400×286. Это размеры клиента Win32; в RustOS они рисуются в
клиентскую область окна `WindowKind::WinApp` без масштабирования.

## Сборка

```bash
./fixtures/compat/build.sh
```

Скрипт создаёт import-библиотеки из `kernel32.def`, `user32.def`, `gdi32.def`,
компилирует каждый `src/gui_*.rs` через `rustc --target x86_64-unknown-uefi
--emit=obj -C opt-level=s -C panic=abort -C debuginfo=0` и линкует
`rust-lld -flavor link /machine:x64 /subsystem:windows /entry:entry /nodefaultlib
/brepro`. Временный каталог удаляется автоматически; детерминированность
обеспечивается `/brepro` и фиксированными флагами.

## Статическая проверка

```bash
./fixtures/compat/verify.sh
./fixtures/compat/verify.sh --rebuild   # дополнительно пересобирает и сравнивает байты
```

Первый запуск только читает готовые EXE (и вызывает `objdump -p`), проверяет
PE-заголовки, подсистему, `SizeOfImage`, секции, отсутствие TLS/CLR/ordinal,
разрешённые DLL, отсутствие прямых syscall/int 0x80, печатает импорты и SHA-256.
`--rebuild` запускает `build.sh` и требует побайтового совпадения с прежними
файлами. Во время фазы CODE ONLY проверялся только статический режим; результат —
все три файла PASS.

## Как это запускается в RustOS

Фикстуры не являются заглушками: это обычные Windows-программы с циклом
`GetMessageW`/`TranslateMessage`/`DispatchMessageW`. Для их исполнения нужна
связка четырёх владельцев:

1. `win-api` (`pe-kernel`/`win-runtime`): каталог USER32/GDI (47 функций),
   generic thunk со stride 16, специальный thunk `DispatchMessageW`
   (`SYS_WIN_GET_WNDPROC=0x41`), вызов `win_gui::gateway::register_all()` и
   `on_process_exit()` (патч-предложение в
   `.wave-mvp/win-apps/patches/pe-kernel-win-gui-gateway.patch`).
2. `win-apps` (`win-gui/`): `WindowServer`, USER32-сообщения/контролы/GDI,
   дисплей-лист и `gateway.rs` — мост к `win-runtime`.
3. `shell-ui`: `WindowKind::WinApp` и маршрутизация `gui/src/winapps.rs` уже
   добавлены в общие `gui/src/{wm,layout,paint,ui,lib}.rs`.
4. `release`: ring-0 `WaitHook` в `kernel-v3/src/gui.rs` — опрос PS/2/tablet/USB,
   перерисовка/презентация и сон до тика; без него `GetMessageW` не блокируется и
   возвращает ошибку (`0xFFFFFFFF`). Патч-предложение:
   `.wave-mvp/win-apps/patches/kernel-v3-winapp-pump.patch`.

Внешний `GUI`-процесс в текущем MVP один: `WindowServer` однопроцессный, а
`pe-kernel` запускает PE синхронно. Пока проект находится в фазе CODE ONLY,
интеграционные патчи не применялись к общим файлам и QEMU-прогон GUI-фикстур не
выполнялся; см. `.wave-mvp/win-apps/report.md`.

## Результаты, полученные до фазы CODE ONLY

- `cargo test --manifest-path win-gui/Cargo.toml`: 8 passed (включая gateway-тест
  с чтением 12 аргументов `CreateWindowExW` из гостевого стека и проверкой
  `wndproc_for`).
- `cargo build --manifest-path win-gui/Cargo.toml --release`: PASS (no_std).
- `cargo test --manifest-path gui/Cargo.toml --lib`: 129 passed.
- В изолированной копии с bridge-патчем `pe-kernel`: 55 passed.
- `./fixtures/compat/verify.sh`: PASS для трёх EXE (статическая проверка).

## Ограничения

- Ресурсы (`LoadStringW`, иконки, диалоги), `comctl32`, `shell32`, `ole32`,
  `advapi32` и реальные пользовательские DLL не реализованы.
- `DispatchMessageA`/ANSI-окна и часть Win32 API есть в `win-gui`, но не все имена
  включены в `win-runtime` catalog; ordinal-импорты PE loader отклоняет.
- Оконный сервер один на процесс и поддерживает до 16 окон/128 сообщений/
  512 команд дисплея; дочерние guest-окна не получают отдельный цикл отрисовки.
- Интерактивный GUI-процесс ограничен watchdog 3 с; это отмечено в отчёте как
  ограничение MVP (для интерактивной работы потребуется отдельное решение
  release/pe-memory).
