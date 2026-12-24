# fixtures/win64 — настоящий консольный PE32+ x86-64 (`native.exe`)

Автономный фикстур для проверки Windows PE-загрузчика RustOS: `no_std`
Rust без CRT, который импортирует только пять функций `kernel32.dll`,
пишет UTF-16 сообщение через `WriteConsoleW` и возвращает `42` обычным
`ret` из точки входа.

Готовый бинарник: `fixtures/win64/native.exe` (2560 байт,
`SizeOfImage = 0x4000` = 16384 байт; оба предела `<= 64 KiB` соблюдены).

## Контракт

- Формат: PE32+ (`Magic = 0x20b`), машина x86-64 (`0x8664`), консольная
  подсистема `IMAGE_SUBSYSTEM_WINDOWS_CUI` (`Subsystem = 3`).
- Без CRT и без сторонних зависимостей: `#![no_std]`, `--crate-type=lib`,
  линковка `rust-lld` с `/nodefaultlib`.
- Единственный импортируемый DLL: `kernel32.dll`.
- Импортируемые функции (ровно пять, только по имени, без ординалов):
  `GetStdHandle`, `WriteConsoleW`, `GetLastError`, `SetLastError`,
  `ExitProcess`.
- Изменяемая глобальная переменная:
  `#[no_mangle] pub static mut g_chars_written: u32 = 0xBADC0DE0;`
  лежит в `.data` по RVA `0x3000` (VA `0x140003000`, 4 байта). Она
  передаётся в `WriteConsoleW` как `lpNumberOfCharsWritten`.
- Сценарий входа (`rustos_entry`, RVA `0x1010`):
  1. `SetLastError(0x5A5AC0DE)` и проверка
     `GetLastError() == 0x5A5AC0DE`; при несовпадении — `ExitProcess(1)`.
  2. `GetStdHandle(STD_OUTPUT_HANDLE = 0xFFFFFFF5)`; `NULL` или `-1`
     считаются ошибкой — `ExitProcess(1)`.
  3. `WriteConsoleW(h, L"Win64 native OK\r\n", 17, &g_chars_written, NULL)`.
     Возврат `0` (FALSE) — `ExitProcess(1)`.
  4. Чтение `g_chars_written`: должно стать ровно `17` (`0x11`);
     иначе — `ExitProcess(1)`.
  5. Успех: `EAX = 42` (`0x2a`) и обычный `ret` из точки входа.
- Любой сбой: вызов `ExitProcess(1)`; после него в коде стоит `ud2`
  (при корректном `ExitProcess`, который не возвращается, недостижим).
- Прямых системных вызовов нет (`syscall`/`sysenter`/`int 0x80`/`int 0x2e`
  отсутствуют).
- Сообщение в `.rdata`: 17 UTF-16LE code units
  `57 00 69 00 6e 00 36 00 34 00 20 00 6e 00 61 00 74 00 69 00 76 00 65 00 20 00 4f 00 4b 00 0d 00 0a 00`
  (`"Win64 native OK\r\n"`).

## Файлы

| Файл | Назначение |
|---|---|
| `native.rs` | Исходник `no_std`-программы (точка входа, импорты, глобальная переменная, обработчик паники). |
| `kernel32.def` | DEF-описание ровно пяти импортируемых имён `kernel32.dll` для сборки import library. |
| `build.sh` | Воспроизводимая сборка `native.exe` без сети, sudo и системных пакетов. |
| `verify.sh` | Статические проверки контракта по `objdump`/`stat`/`file`. |
| `native.exe` | Собранный PE32+ x86-64 бинарник. |
| `README.md` | Этот документ. |

## Сборка

Требуется установленный `rustc` с target `x86_64-unknown-uefi` и
`rust-lld` в sysroot (`$(rustc --print sysroot)`; в этой среде проверено
на `rustc 1.98.1`).
`clang`, `mingw`, `gcc`, `as`, `ld`, `objcopy` не используются.

```bash
cd fixtures/win64
./build.sh
```

Шаги `build.sh`:

1. `rustc --target x86_64-unknown-uefi --emit=obj -C opt-level=s -C panic=abort`
   → COFF-объект `native.obj` (UEFI target даёт COFF и Win64 ABI).
2. `rust-lld -flavor link /lib /def:kernel32.def` → `kernel32.lib`.
3. `rust-lld -flavor link /subsystem:console /entry:rustos_entry
   /nodefaultlib /brepro` → `native.exe`.

`/brepro` заменяет timestamp PE на воспроизводимый хеш; повторная сборка
даёт байт-в-байт тот же файл:

```text
53bbb680b5e7583e06f660aba0e6dd76f4481aafbee9b32e1300aa9b7bd4de1c  native.exe
```

## Воспроизводимые проверки

```bash
cd fixtures/win64
./verify.sh
```

Вывод `verify.sh`:

```text
PASS: file size = 2560 bytes (<= 65536)
PASS: file type: PE32+ executable for MS Windows 6.00 (console), x86-64, 3 sections
PASS: PE32+ optional header (magic 020b)
PASS: subsystem 3 (console)
PASS: SizeOfImage = 0x00004000 (16384 bytes, <= 65536)
PASS: AddressOfEntryPoint = 0x0000000000001010
PASS: only imported DLL is kernel32.dll
PASS: imports exactly: ExitProcess GetLastError GetStdHandle SetLastError WriteConsoleW (5 named imports, no ordinals)
PASS: .data is writable and holds the 4-byte mutable g_chars_written sentinel 0xBADC0DE0
PASS: WriteConsoleW receives &g_chars_written (0x140003000) in R9 and reads it back
PASS: .rdata contains UTF-16LE 'Win64 native OK\r\n' (17 code units)
PASS: no direct syscall/sysenter/int 0x80/int 0x2e instructions
PASS: entry success path ends with 'mov eax, 42; add rsp, 0x28; ret'
PASS: failure handler sets ECX = 1 for ExitProcess

ALL STATIC CHECKS PASSED
53bbb680b5e7583e06f660aba0e6dd76f4481aafbee9b32e1300aa9b7bd4de1c  native.exe
```

Ключевой вывод `objdump -p native.exe`:

```text
Magic                   020b    (PE32+)
SizeOfCode              0000000000000200
SizeOfInitializedData   0000000000000400
AddressOfEntryPoint     0000000000001010
BaseOfCode              0000000000001000
ImageBase               0000000140000000
SectionAlignment        00001000
FileAlignment           00000200
SizeOfImage             00004000
SizeOfHeaders           00000400
Subsystem               00000003        (Windows CUI)
DllCharacteristics      00008160

The Data Directory
Entry 1 0000000000002040 00000028 Import Directory [parts of .idata]
Entry 5 0000000000000000 00000000 Base Relocation Directory [.reloc]
Entry 6 0000000000002024 0000001c Debug Directory (Repro-запись от /brepro)
Entry c 0000000000002098 00000030 Import Address Table Directory [.idata]

The Import Tables
 vma:            Hint    Time      Forward  DLL       First
                 Table   Stamp     Chain    Name      Thunk
 00002040       00002068 00000000 00000000 00002116 00002098

        DLL Name: kernel32.dll
        vma:     Ordinal  Hint  Member-Name  Bound-To
        00002098  <none>  0000  ExitProcess
        000020a0  <none>  0000  GetLastError
        000020a8  <none>  0000  GetStdHandle
        000020b0  <none>  0000  SetLastError
        000020b8  <none>  0000  WriteConsoleW

 00002054       00000000 00000000 00000000 00000000 00000000
```

Секции и `.data` (`objdump -h`, `objdump -s -j .data`):

```text
Sections:
Idx Name          Size      VMA               LMA               File off  Algn
  0 .text         000000d6  0000000140001000  0000000140001000  00000400  2**4
                  CONTENTS, ALLOC, LOAD, READONLY, CODE
  1 .rdata        00000123  0000000140002000  0000000140002000  00000600  2**4
                  CONTENTS, ALLOC, LOAD, READONLY, DATA
  2 .data         00000004  0000000140003000  0000000140003000  00000800  2**4
                  CONTENTS, ALLOC, LOAD, DATA

Contents of section .data:
 140003000 e00ddcba                             ....
```

Ключевой код входа (`objdump -d native.exe`):

```text
140001000: 48 83 ec 28             sub    $0x28,%rsp          ; fail()
140001004: b9 01 00 00 00          mov    $0x1,%ecx
140001009: e8 82 00 00 00          call   0x140001090         ; thunk -> IAT ExitProcess
14000100e: 0f 0b                   ud2

140001010: 48 83 ec 28             sub    $0x28,%rsp          ; rustos_entry
140001014: b9 de c0 5a 5a          mov    $0x5a5ac0de,%ecx
140001019: e8 a2 00 00 00          call   0x1400010c0         ; SetLastError
14000101e: e8 7d 00 00 00          call   0x1400010a0         ; GetLastError
140001023: 3d de c0 5a 5a          cmp    $0x5a5ac0de,%eax
140001028: 75 52                   jne    0x14000107c         ; -> fail
14000102a: b9 f5 ff ff ff          mov    $0xfffffff5,%ecx    ; STD_OUTPUT_HANDLE
14000102f: e8 7c 00 00 00          call   0x1400010b0         ; GetStdHandle
140001034: 48 8d 48 ff             lea    -0x1(%rax),%rcx
140001038: 48 83 f9 fe             cmp    $0xfffffffffffffffe,%rcx
14000103c: 73 3e                   jae    0x14000107c         ; -> fail
14000103e: 48 c7 44 24 20 00 00 00 00  movq $0x0,0x20(%rsp) ; 5-й аргумент NULL
140001047: 48 8d 15 b2 0f 00 00    lea    0xfb2(%rip),%rdx    ; &MESSAGE
14000104e: 4c 8d 0d ab 1f 00 00    lea    0x1fab(%rip),%r9    ; &g_chars_written
140001055: 48 89 c1                mov    %rax,%rcx           ; handle
140001058: 41 b8 11 00 00 00       mov    $0x11,%r8d          ; 17 code units
14000105e: e8 6d 00 00 00          call   0x1400010d0         ; WriteConsoleW
140001063: 85 c0                   test   %eax,%eax
140001065: 74 15                   je     0x14000107c         ; -> fail
140001067: 8b 05 93 1f 00 00       mov    0x1f93(%rip),%eax   ; g_chars_written
14000106d: 83 f8 11                cmp    $0x11,%eax
140001070: 75 0a                   jne    0x14000107c         ; -> fail
140001072: b8 2a 00 00 00          mov    $0x2a,%eax          ; return 42
140001077: 48 83 c4 28             add    $0x28,%rsp
14000107b: c3                      ret
14000107c: e8 7f ff ff ff          call   0x140001000         ; fail -> ExitProcess(1)
140001081: 0f 0b                   ud2
```

## Что нужно от PE-загрузчика при интеграции

- Загрузить PE32+ x86-64, `SizeOfImage = 0x4000` (4 страницы по 4 KiB),
  точка входа `ImageBase + 0x1010`.
- Бинарник позиционно-независимый: таблицы базовых релокаций нет, внутри
  секций нет абсолютных ссылок на предпочтительный `ImageBase`
  (`0x140000000` встречается только в заголовке, в поле `ImageBase`).
  Его можно маппить по любому адресу, не применяя релокации.
- Страницы секций:
  - `.text` (RVA `0x1000`, размер `0xd6`): read + execute;
  - `.rdata` (RVA `0x2000`, размер `0x123`): read-only;
  - `.data` (RVA `0x3000`, размер `0x4`): **read + write** — сюда
    `WriteConsoleW` пишет `lpNumberOfCharsWritten`, и оттуда же программа
    читает результат. Если загрузчик, как текущий `pe-kernel`, маппит все
    не-кодовые страницы образа read-only, запись в `g_chars_written`
    упадёт по `#PF`; нужна поддержка `IMAGE_SCN_MEM_WRITE` для `.data`.
- Разрешить импорты только из `kernel32.dll` (5 имён выше) и пропатчить
  пять 8-байтовых слотов IAT: RVA `0x2098` `ExitProcess`, `0x20a0`
  `GetLastError`, `0x20a8` `GetStdHandle`, `0x20b0` `SetLastError`,
  `0x20b8` `WriteConsoleW`. ILT (`OriginalFirstThunk`) — по RVA `0x2068`.
  Имена читаются из `.rdata`; ординалов нет.
- `GetStdHandle(0xFFFFFFF5)` должен вернуть валидный handle (не `0` и не
  `-1`), например pseudo-handle `(DWORD)-11`.
- `SetLastError`/`GetLastError` должны сохранять и возвращать 32-битное
  значение (`0x5A5AC0DE`).
- `WriteConsoleW(h, buf, 17, out_ptr, NULL)` должен:
  - принять 5-й аргумент из стека (Win64 ABI: `[rsp+0x20]` у вызывающего,
    после `call` — `[rsp+0x28]` у вызываемого);
  - записать в `*out_ptr` (`.data`, writable user pointer) значение `17`;
  - вернуть ненулевой `BOOL`;
  - вывести 17 UTF-16 code units как `Win64 native OK\r\n`.
- Точка входа `rustos_entry` не вызывает `ExitProcess` на успехе: она
  делает `mov eax, 42; add rsp, 0x28; ret`. Загрузчик должен обеспечить
  возврат по `ret` (trampoline/адрес возврата на стеке пользователя) и
  принять `EAX = 42` как успешный код завершения. На сбоях программа сама
  вызывает `ExitProcess(1)`; этот thunk не должен возвращаться.
- Debug Directory (RVA `0x2024`, запись `Repro` от `/brepro`) и
  `DllCharacteristics = 0x8160` можно игнорировать; каталоги релокаций и
  исключений пусты.

## Дополнительная проверка вне RustOS

В этой среде также выполнялся запуск под Wine 10.0 в PTY (изолированный
`WINEPREFIX` внутри временного каталога, без сети):

```text
$ wine64 ./native.exe
Win64 native OK
(exit code 42)
```

Это подтверждает Win64 ABI, импорты, `WriteConsoleW` и возврат `42` из
точки входа, но не заменяет интеграционный тест в QEMU/RustOS. При
перенаправлении stdout в файл/pipe `WriteConsoleW` на Windows/Wine
закономерно не работает без консольного handle, и программа уходит в
`ExitProcess(1)` — для RustOS нужен консольный pseudo-handle, как в
`pe-user`/`pe-kernel`.

## Что осталось

- Интеграция в RustOS и прогон в QEMU — за координатором; PE-загрузчик
  сейчас в доработке (нужны пять перечисленных API, writable `.data` и
  возврат из entry по `ret` с кодом 42).
- Файлы вне `fixtures/win64/` не изменялись.
