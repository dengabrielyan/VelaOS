# fixtures/clock — консольный Win64 `clock.exe`

Самостоятельный `no_std` Rust-фикстур без CRT: PE32+ x86-64 console,
который проверяет `GetTickCount`, `GetTickCount64`,
`QueryPerformanceCounter`, `QueryPerformanceFrequency`, печатает текущий
uptime в миллисекундах через `WriteFile` и возвращает `0` обычным `ret`.

Готовый бинарник: `fixtures/clock/clock.exe` (3072 байта,
`SizeOfImage = 0x3000` = 12288 байт; оба предела `<= 64 KiB` соблюдены).

## Контракт

- Формат: PE32+ (`Magic = 0x20b`), машина x86-64 (`0x8664`),
  `Subsystem = 3` (`Windows CUI`), без CRT (`--crate-type=lib`,
  `rust-lld /nodefaultlib`).
- Импорты — только `kernel32.dll`, ровно восемь разрешённых имён, без
  ординалов:
  `ExitProcess`, `GetLastError`, `GetStdHandle`, `GetTickCount`,
  `GetTickCount64`, `QueryPerformanceCounter`,
  `QueryPerformanceFrequency`, `WriteFile`.
- Вывод в stdout (handle `GetStdHandle(0xFFFFFFF5)`, запись только через
  `WriteFile`):

  ```text
  Uptime ms: <десятичное GetTickCount64>\r\n
  Clock OK\r\n
  ```

  Вторая строка печатается только после успешного прохождения всех
  проверок.
- `QueryPerformanceFrequency` вызывается и проверяется: `BOOL != 0`,
  значение `LARGE_INTEGER > 0`. Конкретная частота не предполагается —
  используется только то значение, которое вернул API; преобразование
  отсчётов QPC в миллисекунды overflow-безопасно для любого положительного
  `u64` и не использует 128-битные библиотечные хелперы.
- `GetTickCount64` используется как источник uptime и как опорные часы.
  Программа:
  1. выравнивает стартовый замер по границе тика `GetTickCount64`;
  2. ждёт продвижения uptime минимум на `WAIT_TARGET_MS = 100` мс;
  3. сравнивает `GetTickCount` с младшими 32 битами `GetTickCount64` на
     обоих концах интервала (с учётом переноса 32-битного счётчика);
  4. сравнивает приращения 32-битного и 64-битного tick-счётчиков;
  5. проверяет монотонность QPC, ненулевое продвижение QPC (если интервал
     не короче двух периодов QPC) и совпадение прошедшего времени QPC с
     `GetTickCount64` с допуском.
- Допуски и границы:
  - `BASE_TOLERANCE_MS = 60` мс для сравнений tick32/tick64 и QPC/tick64;
  - дополнительно к сравнению QPC добавляется один период QPC:
    `ceil(1000 / frequency)` мс (учёт квантования при любой положительной
    частоте);
  - ожидание ограничено `WAIT_TIMEOUT_MS = 500` мс по QPC и
    `POLL_LIMIT = 100000` итерациями, так что при сломанных часах
    программа не зависает;
  - между опросами выполняется короткая задержка `POLL_SPIN = 256`
    инструкций `pause`.
- Успех: `EAX = 0` и обычный `ret` из `rustos_clock_entry`
  (`AddressOfEntryPoint` RVA `0x1145`). `ExitProcess` на успехе не
  вызывается.
- Прямых системных вызовов нет (`syscall`/`sysenter`/`int 0x80`/`int 0x2e`
  отсутствуют).
- Время выполнения: ожидание ~100 мс плюс не более одного тика на
  выравнивание; укладывается в `< 1 с` (см. замеры ниже).
- Секции образа: `.text` RVA `0x1000` (read+execute), `.rdata` RVA `0x2000`
  (read-only). Записываемых секций образа нет; выходной буфер формата и
  приёмники `out`-параметров API лежат на стеке (стек должен быть writable,
  как и у обычного user stack).
- Таблицы релокаций нет; внутри секций нет абсолютных ссылок на
  предпочтительный `ImageBase` `0x140000000` (он встречается только в
  заголовке), образ можно маппить по любому адресу.

## Коды ошибок

При любом сбое вызывается `ExitProcess(code)`; код всегда ненулевой.

Сбои Win32 API (стадии 1–5) кодируются как
`((GetLastError() & 0xFFFF) << 16) | 0x80 | stage` — младший байт всегда
`0x81..0x85`, поэтому код ненулевой даже если `GetLastError()` вернул `0`,
а старшая половина сохраняет код ошибки ОС:

| stage | API | Смысл |
|---|---|---|
| 1 | `GetStdHandle` | handle stdout равен `NULL` или `-1` |
| 2 | `QueryPerformanceFrequency` | вызов вернул `FALSE` |
| 3 | `QueryPerformanceCounter` | вызов вернул `FALSE` |
| 4 | `WriteFile` (строка uptime) | вызов вернул `FALSE` |
| 5 | `WriteFile` (`Clock OK`) | вызов вернул `FALSE` |

Логические/консистентные ошибки имеют отдельные небольшие коды:

| код | константа | Смысл |
|---|---|---|
| 6 | `ERR_QPF_NONPOSITIVE` | `QueryPerformanceFrequency` вернул `<= 0` |
| 7 | `ERR_QPC_BACKWARDS` | значение QPC уменьшилось |
| 8 | `ERR_TICK_BACKWARDS` | `GetTickCount64` уменьшился или не дошёл до цели |
| 9 | `ERR_TICK_MISMATCH` | `GetTickCount` и low32(`GetTickCount64`) разошлись более чем на 60 мс |
| 10 | `ERR_TICK_DELTA_MISMATCH` | приращения `GetTickCount` и `GetTickCount64` разошлись более чем на 60 мс |
| 11 | `ERR_TICK_TIMEOUT` | uptime не продвинулся за отведённый timeout/лимит опросов |
| 12 | `ERR_QPC_MISMATCH` | время QPC разошлось с `GetTickCount64` сильнее допуска |
| 13 | `ERR_QPC_STUCK` | QPC не продвинулся за интервал длиннее двух периодов QPC |
| 14 | `ERR_WRITE_SHORT` | `WriteFile` успешен, но записал меньше запрошенных байт |
| 15 | `ERR_PANIC` | неожиданная паника (`panic_handler`) |

## Файлы

| Файл | Назначение |
|---|---|
| `clock.rs` | Исходник `no_std`-программы: импорты, проверки часов, форматирование, вывод. |
| `kernel32.def` | DEF-описание восьми разрешённых импортов `kernel32.dll`. |
| `build.sh` | Воспроизводимая сборка без сети, sudo и системных пакетов. |
| `verify.sh` | Статические проверки контракта через `objdump`/`stat`/`file`. |
| `clock.exe` | Собранный PE32+ x86-64 бинарник. |
| `README.md` | Этот документ. |

## Сборка

Используются только `rustc` с target `x86_64-unknown-uefi` и `rust-lld` из
sysroot (как в `fixtures/win64`); `clang`, `mingw`, `gcc`, `as`, `ld` не
требуются. Сеть и sudo не используются.

```bash
cd fixtures/clock
./build.sh
```

Шаги:

1. `rustc --target x86_64-unknown-uefi --emit=obj -C opt-level=s -C panic=abort`
   → COFF-объект `clock.obj`.
2. `rust-lld -flavor link /lib /def:kernel32.def` → `kernel32.lib`.
3. `rust-lld -flavor link /subsystem:console /entry:rustos_clock_entry
   /nodefaultlib /brepro` → `clock.exe`.

`/brepro` делает timestamp воспроизводимым хешем; две пересборки
байт-в-байт совпадают:

```text
b527739de14a9a7b8aaf1bf26a6c5f87dbf03806a8eb04908a07623cb1a1db9b  clock.exe
```

## Воспроизводимые проверки

```bash
cd fixtures/clock
./verify.sh
```

Вывод `verify.sh`:

```text
PASS: file size = 3072 bytes (<= 65536)
PASS: file type: PE32+ executable for MS Windows 6.00 (console), x86-64, 2 sections
PASS: PE32+ optional header (magic 020b)
PASS: subsystem 3 (console)
PASS: SizeOfImage = 0x00003000 (12288 bytes, <= 65536)
PASS: AddressOfEntryPoint = 0x0000000000001145 (VA 0x140001145)
PASS: only imported DLL is kernel32.dll
PASS: imports exactly: ExitProcess GetLastError GetStdHandle GetTickCount GetTickCount64 QueryPerformanceCounter QueryPerformanceFrequency WriteFile (8 named imports, no ordinals)
PASS: .rdata contains 'Clock OK\r\n'
PASS: formatter immediates encode prefix 'Uptime ms: '
PASS: no direct syscall/sysenter/int 0x80/int 0x2e instructions
PASS: entry returns 0 via normal ret
PASS: all nonzero failure exit codes/stages are present in ExitProcess paths

ALL STATIC CHECKS PASSED
b527739de14a9a7b8aaf1bf26a6c5f87dbf03806a8eb04908a07623cb1a1db9b  clock.exe
```

Ключевой вывод `objdump -p clock.exe`:

```text
Magic                   020b    (PE32+)
SizeOfCode              0000000000000600
SizeOfInitializedData   0000000000000200
AddressOfEntryPoint     0000000000001145
BaseOfCode              0000000000001000
ImageBase               0000000140000000
SectionAlignment        00001000
FileAlignment           00000200
SizeOfImage             00003000
SizeOfHeaders           00000400
Subsystem               00000003        (Windows CUI)
DllCharacteristics      00008160

The Data Directory
Entry 1 0000000000002028 00000028 Import Directory [parts of .idata]
Entry 5 0000000000000000 00000000 Base Relocation Directory [.reloc]
Entry 6 000000000000200c 0000001c Debug Directory (Repro-запись от /brepro)
Entry c 0000000000002098 00000048 Import Address Table Directory [.idata]

The Import Tables
 vma:            Hint    Time      Forward  DLL       First
                 Table   Stamp     Chain    Name      Thunk
 00002028       00002050 00000000 00000000 00002172 00002098

        DLL Name: kernel32.dll
        vma:     Ordinal  Hint  Member-Name  Bound-To
        00002098  <none>  0000  ExitProcess
        000020a0  <none>  0000  GetLastError
        000020a8  <none>  0000  GetStdHandle
        000020b0  <none>  0000  GetTickCount
        000020b8  <none>  0000  GetTickCount64
        000020c0  <none>  0000  QueryPerformanceCounter
        000020c8  <none>  0000  QueryPerformanceFrequency
        000020d0  <none>  0000  WriteFile

 0000203c       00000000 00000000 00000000 00000000 00000000
```

Секции (`objdump -h`):

```text
Idx Name          Size      VMA               LMA               File off  Algn
  0 .text         00000506  0000000140001000  0000000140001000  00000400  2**4
                  CONTENTS, ALLOC, LOAD, READONLY, CODE
  1 .rdata        0000017f  0000000140002000  0000000140002000  00000a00  2**4
                  CONTENTS, ALLOC, LOAD, READONLY, DATA
```

Ключевые места дизассемблера (`objdump -d clock.exe`):

```text
; выход по успеху (в конце rustos_clock_entry)
14000142a: 31 c0                   xor    %eax,%eax
14000142c: 48 83 c4 68             add    $0x68,%rsp
140001430: 5b                      pop    %rbx
...                                 pop    %rbp,%rdi,%rsi,%r12..%r15
14000143c: c3                      ret

; fail(code): ECX = код, вызов ExitProcess через IAT
1400010a0: 48 83 ec 28             sub    $0x28,%rsp
1400010a4: e8 e7 03 00 00          call   0x140001490   ; thunk -> IAT ExitProcess
1400010a9: 0f 0b                   ud2

; fail_api(stage): код = (GetLastError() & 0xFFFF)<<16 | 0x80 | stage
1400010ab: ...                      call   GetLastError
1400010b7: c1 e0 10                shl    $0x10,%eax
1400010ba: 8d 0c 30                lea    (%rax,%rsi,1),%ecx
1400010bd: 81 c1 80 00 00 00       add    $0x80,%ecx
1400010c3: e8 c8 03 00 00          call   0x140001490   ; ExitProcess
1400010c8: 0f 0b                   ud2
```

## Проверка во время выполнения (вне RustOS)

Бинарник запускался под Wine 10.0 (изолированный `WINEPREFIX` во
временном каталоге, без сети и без изменений вне `fixtures/clock`).
Пять последовательных запусков после прогрева префикса:

```text
run 1: rc=0 total_ms=146 output=Uptime ms: 59068370\r\nClock OK\r\n
run 2: rc=0 total_ms=151 output=Uptime ms: 59068526\r\nClock OK\r\n
run 3: rc=0 total_ms=160 output=Uptime ms: 59068684\r\nClock OK\r\n
run 4: rc=0 total_ms=150 output=Uptime ms: 59068853\r\nClock OK\r\n
run 5: rc=0 total_ms=150 output=Uptime ms: 59069011\r\nClock OK\r\n
```

(`total_ms` — полное время процесса Wine вместе со стартом рантайма;
собственное ожидание программы — около 100 мс.) Первый холодный запуск с
созданием префикса занял 465 мс и тоже вернул `rc=0`.

Дополнительно отдельным временным бинарником с тем же кодом форматтера
проверены значения `0, 5, 9, 10, 99, 100, 12345, 18446744073709551615` —
все выводятся канонически (`Uptime ms: 0`, `... 5`, ..., без ведущих
нулей).

Это подтверждает импорты, Win64 ABI, логику допусков, форматирование,
`WriteFile` и возврат `0` через `ret`, но не заменяет интеграционный тест
в QEMU/RustOS.

## Что нужно загрузчику при интеграции

- Загрузить PE32+ x86-64, `SizeOfImage = 0x3000` (3 страницы), точка
  входа `ImageBase + 0x1145`. Релокаций нет, абсолютных ссылок на
  `ImageBase` в секциях нет — можно маппить по любому адресу.
- `.text` (RVA `0x1000`, размер `0x506`): read + execute;
  `.rdata` (RVA `0x2000`, размер `0x17f`): read-only.
- Пропатчить 8 слотов IAT (RVA `0x2098`..`0x20d0`, по 8 байт, порядок
  совпадает с таблицей импортов выше). ILT (`OriginalFirstThunk`) — RVA
  `0x2050`; имя DLL — RVA `0x2172` (`kernel32.dll`).
- Во время работы PE должны идти часы/таймер: программа примерно 100 мс
  опрашивает `GetTickCount64`, ожидая продвижения uptime. В `kernel-v3`
  для этого уже включены IRQ0/PIT (100 Гц) и `set_millisecond_clock`;
  бюджет запуска там 3 с, ожидаемое время программы ~110 мс.
- `GetTickCount64` должен возвращать монотонные миллисекунды с момента
  запуска ОС (64 бита), `GetTickCount` — младшие 32 бита того же счётчика
  (перенос 32 бит допустим и обрабатывается программой).
- `QueryPerformanceFrequency` должен записать положительный 64-битный
  `LARGE_INTEGER` в writable-указатель (stack) и вернуть ненулевой `BOOL`.
  Частота может быть любой положительной: текущая реализация `pe-kernel`
  с `QUERY_PERFORMANCE_FREQUENCY_HZ = 1000` и QPC в миллисекундах подходит.
- `QueryPerformanceCounter` должен записать монотонное 64-битное значение
  в writable-указатель (stack) и вернуть ненулевой `BOOL`; вызов на каждом
  обращении должен давать актуальное значение (не константу).
- `WriteFile(stdout, buf, len, &written, NULL)`:
  - `stdout` — валидный handle из `GetStdHandle(0xFFFFFFF5)`;
  - буфер `buf` лежит на стеке (readable) или в `.rdata`;
  - `out_ptr` `&written` лежит на стеке (writable, 4 байта);
  - вернуть ненулевой `BOOL` и записать в `*out_ptr` фактическое число
    байт (`len`), иначе программа завершится кодом 14.
- `GetLastError` вызывается только на сбойных ветках Win32 API; его
  младшие 16 бит попадают в код выхода. Если API вернул ошибку, но
  `GetLastError` равен 0, код всё равно ненулевой (`0x81..0x85`).
- `ExitProcess(code)` вызывается только на сбоях; thunk не должен
  возвращаться (после вызова в коде `ud2`). На успехе загрузчик должен
  принять нормальный `ret` из точки входа с `EAX = 0` как код завершения 0.
- Debug Directory (RVA `0x200c`, запись `Repro` от `/brepro`) можно
  игнорировать; каталоги релокаций и исключений пусты.

## Что осталось

- Интеграция в RustOS и прогон в QEMU — за координатором; в этой сессии
  QEMU не запускался (по условию задачи).
- Со стороны фикстуры известных недоделок нет; файлы вне `fixtures/clock/`
  не изменялись, `fixtures/win64/` не трогался.
