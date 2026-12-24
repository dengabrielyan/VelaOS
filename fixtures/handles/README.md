# fixtures/handles — консольный Win64 `handles.exe`

Автономный `no_std` Rust-фикстур без CRT: PE32+ x86-64 console, который
проверяет `GetConsoleMode`, `GetFileType`, `GetLastError`, `WriteConsoleW`
и аварийный `ExitProcess` в точном соответствии с контрактом
`pe-kernel/src/syscall.rs` / `thunks.rs`, печатает `Handles OK` и
возвращает `0` обычным `ret`.

Готовый бинарник: `fixtures/handles/handles.exe` (3072 байта,
`SizeOfImage = 0x3000` = 12288 байт; оба предела `<= 64 KiB` соблюдены).

## Контракт

- PE32+ (`Magic = 0x20b`), x86-64 (`0x8664`), `Subsystem = 3`
  (`Windows CUI`), без CRT (`--crate-type=lib`, `rust-lld /nodefaultlib`).
- Секции:
  - `.text` RVA `0x1000` (read+execute), размер `0x536`;
  - `.rdata` RVA `0x2000` (read-only), размер `0x13b`; содержит
    UTF-16LE `Handles OK\r\n` и read-only `u32` `0x11223344` для проверки
    невалидного указателя.
- Импорты — только `kernel32.dll`, ровно шесть разрешённых имён, без
  ординалов: `ExitProcess`, `GetConsoleMode`, `GetFileType`,
  `GetLastError`, `GetStdHandle`, `WriteConsoleW`.
- Таблицы релокаций нет; абсолютных ссылок на `ImageBase` в секциях нет
  (единственное вхождение `0x140000000` — поле заголовка), образ можно
  маппить по любому адресу.
- На успехе через `WriteConsoleW` в stdout выводится ровно 12 UTF-16 code
  units: `Handles OK\r\n`; других записей в консоль нет. `WriteConsoleW`
  возвращает ненулевой `BOOL`, `lpNumberOfCharsWritten = 12`,
  `GetLastError` не меняется. Затем `EAX = 0` и обычный `ret` из
  `rustos_handles_entry` (`AddressOfEntryPoint` RVA `0x1070`).
- На любом сбое вызывается `ExitProcess(code)` с ненулевым кодом из
  таблицы ниже; после вызова в коде стоит `ud2`.
- Прямых системных вызовов нет (`syscall`/`sysenter`/`int 0x80`/`int 0x2e`
  отсутствуют).
- Время выполнения — доли миллисекунды (ожиданий и Sleep нет).

## Проверяемое поведение (точно как в `pe-kernel/src/syscall.rs`)

Последовательность проверок в `rustos_handles_entry`:

1. `last0 = GetLastError()`. `GetStdHandle(0xFFFFFFF5)` (stdout) и
   `GetStdHandle(0xFFFFFFF4)` (stderr) возвращают валидные различные
   handle (не `NULL` и не `-1`); `GetLastError()` остаётся `last0`.
2. `GetConsoleMode(stdout, &mode)` → ненулевой `BOOL`, `mode == 0x0003`
   (`CONSOLE_OUTPUT_MODE`: `ENABLE_PROCESSED_OUTPUT |
   ENABLE_WRAP_AT_EOL_OUTPUT`), `GetLastError()` остаётся `last0`.
3. `GetConsoleMode(stdout, buf + 1)` на невыровненный 4-байтовый слот в
   байтовом буфере → успех, `u32` по этому адресу равен `0x0003`,
   окружающие байты-сторожа `0xCC` не изменены, `GetLastError()` остаётся
   `last0`.
4. `GetFileType(stdout)` и `GetFileType(stderr)` → `FILE_TYPE_CHAR` (`2`),
   `GetLastError()` остаётся `last0`.
5. `GetFileType` для stdin pseudo-handle `0xFFFFFFF6`, `NULL` и `0x1234` →
   `FILE_TYPE_UNKNOWN` (`0`) и `GetLastError() == ERROR_INVALID_HANDLE`
   (`6`). Последующие успешные `GetFileType(stdout/stderr)` возвращают `2`
   и сохраняют `GetLastError() == 6`.
6. `GetConsoleMode(stderr, &mode)` → успех, `mode == 0x0003`,
   `GetLastError()` сохраняет `6`.
7. `GetConsoleMode` для stdin pseudo-handle `0xFFFFFFF6`, `NULL` и `0x1234`
   → `0` (`FALSE`), `GetLastError() == 6`, слот mode остаётся
   `0xAAAAAAAA` (не изменяется).
8. `GetConsoleMode(stdout, NULL)` и
   `GetConsoleMode(stdout, &READ_ONLY_MODE)` (указатель на read-only
   `.rdata`) → `0`, `GetLastError() == ERROR_NOACCESS` (`998`); память не
   изменяется.
9. Восстановление после ошибки: `GetConsoleMode(stdout, &mode)` → успех,
   `mode == 0x0003`, `GetLastError()` сохраняет `998`.
10. `WriteConsoleW(0x1234, msg, 1, &written, NULL)` → `0`, `written`
    сбрасывается в `0`, `GetLastError() == 6`.
11. `WriteConsoleW(stdout, msg, 1, &written, reserved = 1)` → `0`,
    `written` сбрасывается в `0`, `GetLastError() ==
    ERROR_INVALID_PARAMETER` (`87`). Это проверяет private-ветку thunk
    `SYS_WRITE_CONSOLE_INVALID_RESERVED`: ненулевой `lpReserved` не должен
    ничего печатать.
12. `WriteConsoleW(stdout, NULL, 1, &written, NULL)` → `0`, `written`
    сбрасывается в `0`, `GetLastError() == 998`.
13. `WriteConsoleW(stdout, msg, 1, read_only_out_ptr, NULL)` → `0`,
    `GetLastError() == 998`; вывод не выполняется, read-only память не
    изменяется.
14. `WriteConsoleW(stderr, msg, 0, &written, NULL)` → ненулевой `BOOL`,
    `written == 0`, `GetLastError()` сохраняет `998`. Проверяет, что stderr
    принимается как console handle и нулевая длина не пишет байт.
15. `WriteConsoleW(stdout, msg, 12, &written, NULL)` → ненулевой `BOOL`,
    `written == 12`, `GetLastError()` сохраняет `998`; в stdout выводится
    `Handles OK\r\n`. После этого entry возвращает `0` через `ret`.

### Отличия от stock Windows/Wine

Фикстур намеренно проверяет именно контракт `pe-kernel`, а не усреднённое
поведение Windows. В Wine 10.0 наблюдаются отличия:

- `GetFileType(0xFFFFFFF6)` (stdin pseudo-handle) в Wine возвращает
  `FILE_TYPE_CHAR (2)` без ошибки, а `pe-kernel` — `0` и
  `ERROR_INVALID_HANDLE (6)`;
- `GetConsoleMode(stdout, NULL)` в Wine возвращает ошибку `6`
  (`ERROR_INVALID_HANDLE`), а `pe-kernel` — `998` (`ERROR_NOACCESS`);
- `WriteConsoleW` с ненулевым `lpReserved` Wine принимает (`1`), а
  `pe-kernel` отклоняет (`0`, ошибка `87`, счётчик обнуляется);
- `WriteConsoleW(stdout, NULL, ...)` в Wine возвращает ошибку `6`, а
  `pe-kernel` — `998`.

Поэтому финальный `handles.exe` не предназначен для прохождения под
Wine; его цель — end-to-end проверка RustOS `pe-kernel`.

## Коды ошибок `ExitProcess`

Коды ненулевые, категория определяет упавшую группу проверок:

| код | категория |
|---|---|
| 1 | неверные/совпавшие handle stdout/stderr или изменился `GetLastError` после `GetStdHandle` |
| 2 | `GetConsoleMode(stdout)`: ошибка, mode != 3 или изменился `GetLastError` |
| 3 | невыровненный mode-указатель: ошибка/значение/сторожа/`GetLastError` |
| 4 | `GetFileType(stdout/stderr)` не `FILE_TYPE_CHAR` или изменился `GetLastError` |
| 5 | неверный результат/ошибка `GetFileType` на некорректном handle или успех не сохранил ошибку `6` |
| 6 | `GetConsoleMode(stderr)`: ошибка, mode != 3 или не сохранился `GetLastError == 6` |
| 7 | `GetConsoleMode` на некорректном handle: не `0`/не ошибка `6`/изменён mode-слот |
| 8 | `GetConsoleMode` с `NULL` или read-only указателем: не `0`/не ошибка `998` |
| 9 | восстановление `GetConsoleMode(stdout)`: ошибка/mode != 3/не сохранился `998` |
| 10 | `WriteConsoleW` с некорректным handle: не `0`/счётчик не `0`/ошибка не `6` |
| 11 | `WriteConsoleW` с ненулевым `lpReserved`: не `0`/счётчик не `0`/ошибка не `87` |
| 12 | `WriteConsoleW` с `NULL`-буфером: не `0`/счётчик не `0`/ошибка не `998` |
| 13 | `WriteConsoleW` с read-only out-указателем: не `0`/ошибка не `998` |
| 14 | `WriteConsoleW(stderr, ..., 0, ...)`: не успех/счётчик не `0`/ошибка не `998` |
| 15 | финальный `WriteConsoleW` с `Handles OK\r\n`: не успех/счётчик не `12`/ошибка не `998` |
| 99 | `panic_handler` (зарезервирован; в собранном коде panic-путей нет) |

## Файлы

| Файл | Назначение |
|---|---|
| `handles.rs` | Исходник `no_std`-программы: импорты, проверки, вывод. |
| `kernel32.def` | DEF-описание шести разрешённых импортов `kernel32.dll`. |
| `build.sh` | Воспроизводимая сборка без сети, sudo и системных пакетов. |
| `verify.sh` | Статические проверки контракта через `objdump`/`stat`/`file`. |
| `handles.exe` | Собранный PE32+ x86-64 бинарник. |
| `README.md` | Этот документ. |

## Сборка

Используются только `rustc` с target `x86_64-unknown-uefi` и `rust-lld` из
sysroot; `clang`, `mingw`, `gcc`, `as`, `ld` не требуются.

```bash
cd fixtures/handles
./build.sh
```

Шаги:

1. `rustc --target x86_64-unknown-uefi --emit=obj -C opt-level=s -C panic=abort`
   → COFF-объект `handles.obj`.
2. `rust-lld -flavor link /lib /def:kernel32.def` → `kernel32.lib`.
3. `rust-lld -flavor link /subsystem:console /entry:rustos_handles_entry
   /nodefaultlib /brepro` → `handles.exe`.

`/brepro` делает timestamp воспроизводимым хешем; две пересборки
байт-в-байт совпадают:

```text
4ac0e10754fd4dda1890a9eb8403c634b31a024e031e01f5904624d22672b0c7  handles.exe
```

## Воспроизводимые проверки

```bash
cd fixtures/handles
./verify.sh
```

Вывод `verify.sh`:

```text
PASS: file size = 3072 bytes (<= 65536)
PASS: file type: PE32+ executable for MS Windows 6.00 (console), x86-64, 2 sections
PASS: PE32+ optional header (magic 020b)
PASS: subsystem 3 (console)
PASS: SizeOfImage = 0x00003000 (12288 bytes, <= 65536)
PASS: AddressOfEntryPoint = 0x0000000000001070 (VA 0x140001070)
PASS: only imported DLL is kernel32.dll
PASS: imports exactly: ExitProcess GetConsoleMode GetFileType GetLastError GetStdHandle WriteConsoleW (6 named imports, no ordinals)
PASS: .rdata is read-only and holds 0x11223344 plus UTF-16LE 'Handles OK\r\n' (12 units)
PASS: no direct syscall/sysenter/int 0x80/int 0x2e instructions
PASS: entry returns 0 via normal ret
PASS: all failure exit codes 1..15 are present in ExitProcess paths

ALL STATIC CHECKS PASSED
4ac0e10754fd4dda1890a9eb8403c634b31a024e031e01f5904624d22672b0c7  handles.exe
```

Ключевой вывод `objdump -p handles.exe`:

```text
Magic                   020b    (PE32+)
SizeOfCode              0000000000000600
SizeOfInitializedData   0000000000000200
AddressOfEntryPoint     0000000000001070
BaseOfCode              0000000000001000
ImageBase               0000000140000000
SectionAlignment        00001000
FileAlignment           00000200
SizeOfImage             00003000
SizeOfHeaders           00000400
Subsystem               00000003        (Windows CUI)
DllCharacteristics      00008160

The Data Directory
Entry 1 0000000000002038 00000028 Import Directory [parts of .idata]
Entry 5 0000000000000000 00000000 Base Relocation Directory [.reloc]
Entry 6 000000000000201c 0000001c Debug Directory (Repro-запись от /brepro)
Entry c 0000000000002098 00000038 Import Address Table Directory [.idata]

The Import Tables
 vma:            Hint    Time      Forward  DLL       First
                 Table   Stamp     Chain    Name      Thunk
 00002038       00002060 00000000 00000000 0000212e 00002098

        DLL Name: kernel32.dll
        vma:     Ordinal  Hint  Member-Name  Bound-To
        00002098  <none>  0000  ExitProcess
        000020a0  <none>  0000  GetConsoleMode
        000020a8  <none>  0000  GetFileType
        000020b0  <none>  0000  GetLastError
        000020b8  <none>  0000  GetStdHandle
        000020c0  <none>  0000  WriteConsoleW

 0000204c       00000000 00000000 00000000 00000000 00000000
```

Секции (`objdump -h`):

```text
Idx Name          Size      VMA               LMA               File off  Algn
  0 .text         00000536  0000000140001000  0000000140001000  00000400  2**4
                  CONTENTS, ALLOC, LOAD, READONLY, CODE
  1 .rdata        0000013b  0000000140002000  0000000140002000  00000a00  2**4
                  CONTENTS, ALLOC, LOAD, READONLY, DATA
```

Содержимое начала `.rdata` (`objdump -s -j .rdata`):

```text
 140002000 44332211 48006100 6e006400 6c006500  D3".H.a.n.d.l.e.
 140002010 73002000 4f004b00 0d000a00 00000000  s. .O.K.........
```

(`0x11223344` — read-only объект для проверки невалидного указателя;
`0x140002004` — начало UTF-16LE `Handles OK\r\n`.)

Ключевые места дизассемблера:

```text
; успех: возврат 0 обычным ret
14000146d: 31 c0                   xor    %eax,%eax
14000146f: 48 83 c4 50             add    $0x50,%rsp
140001473: 5b                      pop    %rbx
140001474: 5f                      pop    %rdi
140001475: 5e                      pop    %rsi
140001476: c3                      ret

; fail(code): ECX = код, вызов ExitProcess через IAT
140001065: 48 83 ec 28             sub    $0x28,%rsp
140001069: e8 72 04 00 00          call   0x1400014e0   ; thunk -> IAT ExitProcess
14000106e: 0f 0b                   ud2
```

## Результаты проверки в работе

1. В журнале интеграционного прогона RustOS координатора
   (`kernel-v3/serial.log`) зафиксирован запуск этого бинарника
   (3072 байта):

   ```text
   rustos> run handles.exe
   [pe] image source: FAT32
   [pe] private CR3=0x162000 kernel=0x140000 guard=unmapped
   Handles OK
   PE-KERNEL: handles.exe exited with code 0 (CPL3)
   ```

   Это подтверждает, что все 15 групп проверок (включая private-ветку
   `lpReserved`, проверки read-only указателей, stdin pseudo-handle,
   сохранение `GetLastError` и вывод `Handles OK` через `WriteConsoleW`)
   проходят на реальном `pe-kernel` под QEMU. Запуск инициировал
   координатор; собственную копию `kernel-v3/run.sh` я не запускал.

2. Под Wine 10.0 (изолированный `WINEPREFIX`, PTY-консоль, без сети)
   отдельный пробник подтвердил указанные выше отличия Wine от `pe-kernel`;
   сам финальный `handles.exe` под Wine ожидаемо завершается на категории 5
   (`GetFileType` stdin pseudo-handle), что подтверждает срабатывание
   проверки и ненулевой код `ExitProcess`. Это не заменяет прогон в
   RustOS — он указан в п. 1.

## Что нужно загрузчику при интеграции

- Загрузить PE32+ x86-64, `SizeOfImage = 0x3000` (3 страницы), точка
  входа `ImageBase + 0x1070`. Релокаций и абсолютных ссылок на `ImageBase`
  в секциях нет.
- `.text` (RVA `0x1000`, размер `0x536`): read + execute;
  `.rdata` (RVA `0x2000`, размер `0x13b`): read-only. Образ writable
  секций не требует; стек должен быть writable (mode-слоты, счётчик
  `lpNumberOfCharsWritten`, локальные буферы передаются в API).
- Пропатчить 6 слотов IAT (RVA `0x2098`..`0x20c0`); ILT
  (`OriginalFirstThunk`) — RVA `0x2060`, имя DLL — RVA `0x212e`.
- `GetStdHandle`: для `0xFFFFFFF5`/`0xFFFFFFF4` вернуть валидные различные
  handle (в `pe-kernel` это zero-extended `(DWORD)-11`/`(DWORD)-12`).
- `GetConsoleMode`: успех только для stdout/stderr; записывает
  `CONSOLE_OUTPUT_MODE = 0x0003` (в том числе по невыровненному указателю,
  не задевая соседние байты); невалидный handle → `0` +
  `ERROR_INVALID_HANDLE (6)` без записи mode; невалидный/read-only
  указатель → `0` + `ERROR_NOACCESS (998)` без записи; при успехе
  `GetLastError` не меняется.
- `GetFileType`: stdout/stderr → `FILE_TYPE_CHAR (2)`; stdin pseudo-handle,
  `NULL` и прочие handle → `FILE_TYPE_UNKNOWN (0)` +
  `ERROR_INVALID_HANDLE (6)`; при успехе `GetLastError` не меняется.
- `GetLastError`: хранить 32-битное значение; успешные вызовы его не
  сбрасывают; ошибки выставляют `6`, `87`, `998` как в таблице выше.
- `WriteConsoleW`: 4-й аргумент — writable-указатель на `DWORD`; 5-й
  (`lpReserved`) должен проверяться thunk'ом: ненулевой → private
  `SYS_WRITE_CONSOLE_INVALID_RESERVED`, который обнуляет счётчик (если
  указатель writable) и возвращает `0` с ошибкой
  `ERROR_INVALID_PARAMETER (87)`; невалидный handle → `0`, счётчик `0`,
  ошибка `6`; невалидный буфер/out-указатель → `0`, ошибка `998`;
  успешный вызов пишет UTF-16LE как UTF-8 в консоль, записывает число
  code units в счётчик и не меняет `GetLastError`.
- На успехе принять normal `ret` из entry с `EAX = 0` как код завершения
  `0`; `ExitProcess(code)` вызывается только на сбоях и не должен
  возвращаться (после вызова `ud2`).
- Debug Directory (RVA `0x201c`, запись `Repro`) можно игнорировать;
  каталоги релокаций и исключений пусты.

## Что осталось

- Со стороны фикстуры известных недоделок нет; бинарник уже прошёл
  интеграционный прогон в RustOS (см. `kernel-v3/serial.log`).
- Другие каталоги (`fixtures/win64`, `fixtures/clock`, `kernel-v3`,
  `pe-kernel` и т. д.) я не изменял; все артефакты находятся в
  `fixtures/handles/`.
