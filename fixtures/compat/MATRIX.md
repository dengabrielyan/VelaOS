# Матрица совместимости Windows-приложений (R04/R07)

Статус: **аналитическая матрица + собственные доверенные фикстуры**. Внешние
EXE в этом каталоге не лежат, не скачивались и не запускались ни на хосте, ни в
QEMU. Строки сторонних приложений ниже — оценка по известным зависимостям и
текущим ограничениям RustOS, а не результат выполнения. Для приёмки нужны
доверенные локальные копии и отдельный изолированный QEMU-прогон с `snapshot=on`,
`-display none`, уникальными образом/логом/сокетом.

## Собственные независимо собранные Win64 GUI-фикстуры

Все три собраны `fixtures/compat/build.sh` без CRT и сторонних библиотек;
подробности и SHA-256 — в `README.md`. В таблице отмечено, что подтверждено
статически/юнит-тестами до CODE ONLY, и что ещё требует QEMU-приёмки.

| Приложение | Лицензия | Подсистема/импорты | Что проверено | Что осталось на момент отчёта |
|---|---|---|---|---|
| `gui_paint.exe` | MIT OR Apache-2.0 (код RustOS) | GUI=2; user32/gdi32/kernel32, 35 named imports | Сборка; PE/статическая проверка; 8 host-тестов `win-gui`; 129 host-тестов `gui` | Реальный ring-3 запуск, отрисовка, клики, GDI, `Q`/`Esc`, exit 0 в QEMU |
| `gui_events.exe` | MIT OR Apache-2.0 (код RustOS) | GUI=2; user32/gdi32/kernel32, 29 named imports | Сборка; статическая проверка; host-тест `win-gui` для `STATIC`/`BUTTON`/checkbox и `WM_COMMAND` | Реальный запуск, клики по контролам, `SetWindowTextW`, `IsDlgButtonChecked`, exit 0 |
| `gui_timer.exe` | MIT OR Apache-2.0 (код RustOS) | GUI=2; user32/gdi32/kernel32, 25 named imports | Сборка; статическая проверка; host-тест таймеров `win-gui` с управляемым временем | Реальный `SetTimer`/`WM_TIMER`/автозакрытие за <1 с в QEMU |

## Сторонние приложения: кандидаты и первые барьеры

Все версии ориентировочные (x64), лицензии указаны по официальным проектам;
перед любым тестом нужно проверить конкретный релиз и разрешение на использование
образца. Запуск на хосте запрещён; ниже — только причины, по которым текущий
RustOS-загрузчик/рантайм, вероятно, отвергнет или не доведёт приложение до
рабочего окна.

| Приложение | Лицензия | Платформа/тип | Первый ожидаемый барьер в RustOS | Статус проверки |
|---|---|---|---|---|
| Notepad++ (v8.x, x64) | GPL-3.0-or-later | Win32 C++ GUI, Scintilla | Импорт `comctl32.dll`, `shell32.dll`, `ole32.dll`, `advapi32.dll`, `uxtheme.dll`; ресурсы/диалоги/меню, TLS/SEH, GS/TEB; реальные DLL не загружаются | Не проверялось; сторонний образец не загружался |
| 7-Zip (23.x/24.x, x64) | LGPL-2.1-or-later + unRAR restriction | Win32 GUI и консоль | `shell32`, `ole32`, `comctl32`, `advapi32`, `user32`, `gdi32`; файловые диалоги, оболочка, COM, многопоточность/TLS | Не проверялось |
| PuTTY (0.8x, x64) | MIT | Win32 GUI terminal | `comctl32`, `ws2_32`, `crypt32`, `advapi32`, `user32`, `gdi32`; сокеты/TLS, шрифты/буфер обмена, ресурсы | Не проверялось |
| SumatraPDF (3.x, x64) | GPL-3.0 | Win32 C++ GUI | `comctl32`, `shell32`, `ole32`, `advapi32`, `shlwapi`; сложный C++ SEH/unwind, GDI-растр/шрифты, ресурсы | Не проверялось |
| Notepad3 / Notepad4 (x64) | GPL-3.0 / BSD-подобная (уточнить релиз) | Win32 GUI редактор | `comctl32`, `shell32`, `ole32`, `advapi32`, `shlwapi`, `msimg32`; Scintilla, ресурсы, SEH | Не проверялось |
| WinSCP (6.x, x64) | GPL-3.0 | Delphi GUI | Большой набор Win32/Delphi runtime, `comctl32`, `shell32`, `wininet/ws2_32`, `crypt32`; исключения Delphi/SEH, TLS | Не проверялось |
| GIMP (2.10/3.x, x64) | GPL-3.0-or-later | GTK GUI | Десятки DLL (GTK, GLib, Cairo, Pango), `gdi32`, `shell32`, `ole32`; TLS/SEH, плагины, файловая система | Не проверялось |
| LibreOffice (7.x/24.x, x64) | MPL-2.0 | UNO/COM GUI | Огромный набор DLL, `ole32`, `shell32`, `advapi32`, `gdi32`; UNO/COM, TLS, исключения, ресурсы | Не проверялось |
| VLC (3.x, x64) | GPL-2.0-or-later | Qt GUI | `qt5*.dll`, `libvlccore`, `comctl32`, `ole32`, `shlwapi`, `ws2_32`; плагины, потоки, TLS, SEH | Не проверялось |
| Audacity (3.x, x64) | GPL-3.0-or-later | wxWidgets GUI | `wx*.dll`, `ole32`, `comctl32`, `shell32`, `avcodec`; исключения C++, TLS, звук | Не проверялось |
| IrfanView (4.x, x64) | Proprietary freeware; распространение несвободно | Win32 GUI | Лицензия запрещает произвольное распространение/загрузку; Win32-плагины, `comctl32`, `shell32`, `ole32`, GDI | Не проверялось; образец не загружался |
| Sysinternals Process Explorer / Process Monitor (x64) | Microsoft Software License Terms (не свободная) | Win32 GUI, системный доступ | `ntdll` internal API, `advapi32`, `shell32`, `comctl32`, драйверы/привилегии; запрещён к произвольному распространению | Не проверялось; не подходит для встроенного теста |
| Windows `notepad.exe`, `mspaint.exe`, `calc.exe` | Proprietary Microsoft; в 11-й линейке часть — Store/UWP | Win32/UWP | Нельзя распространять в репозитории; Store/UWP требуют WinRT/AppModel; даже Win32-версии тянут `comctl32`, `shell32`, `ole32`, `advapi32`, `uxtheme`, ресурсы | Не проверялось; только анализ |

## Что именно блокирует типичное стороннее приложение

1. **PE-загрузка и импорт (`pe-loader`/`pe-kernel`, владелец `win-api`/`pe-memory`)**
   - Поддерживаются только PE32+ x86-64 (machine `0x8664`); PE32/x86 и ARM64
     отклоняются. Это отдельный пробел для x86-приложений и WOW64.
   - Ordinal-импорты отклоняются (`PeKernelError::OrdinalImport`); реальные EXE
     часто импортируют ordinal из `ws2_32`/`shlwapi`/`comctl32`.
   - Неизвестная DLL или неизвестное имя экспорта отклоняются до запуска. В
     каталоге есть только встроенные `kernel32`/`kernelbase`/`ucrtbase`/`msvcrt`,
     `user32`, `gdi32` и подмножество имён; `LoadLibrary`/`GetProcAddress` умеют
     только встроенные модули и не парсят экспорт-таблицы реальных DLL.
   - Data directory 13 (delay import) и 14 (CLR/.NET) отклоняются; CLR-приложения
     и `.NET` требуют отдельного хоста/рантайма и в MVP не поддерживаются.
   - Data directory 9 (TLS) отклоняется: PE с явным TLS-каталогом не загрузится.
     Для C++/MSVC-приложений это частая причина; нужен TLS-callback/TEB-путь.
   - Проверка релокаций/экспортов и двух лимитов 64 КиБ относится к R04
     (`pe-memory`/`win-apps`); собственные фикстуры обоих лимитов не превышают,
     но большие реальные приложения проверяются отдельно.

2. **TEB/PEB, GS, TLS, SEH/unwind (владельцы `win-api`, `pe-memory`)**
   - Загрузчик пока не создаёт пользовательский TEB/PEB и не устанавливает
     `GS_BASE`; `gs:[0x30]`/`gs:[0x60]` (TEB/PEB) в реальных CRT/приложениях
     отсутствуют. TLS index/`__tls_index`, TLS callbacks и `ThreadLocalStoragePointer`
     не реализованы.
   - Для x64 SEH нужны `.pdata`/`RUNTIME_FUNCTION`/`UNWIND_INFO`, `RtlVirtualUnwind`/
     `RtlLookupFunctionEntry`, диспетчер исключений и корректный раскрутчик стека;
     сейчас исключение CPL3 завершает PE через `PeKernelError::UserFault`, а
     `__try/__except`, C++ `throw` и destructor-unwind не работают. Для `gs` и SEH
     требуется согласованная работа `pe-kernel` и `kernel-v3` (сохранение/переключение
     GS при входе в ring 3, пользовательские таблицы `.pdata`).

3. **CRT, HEAP, файлы и handles (владелец `win-api`)**
   - `win-runtime` уже даёт существенное подмножество: аргументы/окружение,
     `CreateFile`/`ReadFile`/`WriteFile`/`SetFilePointer`/`GetFileSize`/`CloseHandle`
     через гостевые дескрипторы, `HeapAlloc`/`HeapReAlloc`/`HeapFree`/`HeapSize`,
     `LocalAlloc`/`GlobalAlloc`, `VirtualAlloc`/`VirtualFree`/`VirtualProtect`,
     `malloc`/`calloc`/`realloc`/`free`, строковые `mem*`/`str*`/`wcs*`, `fwrite`,
     `__acrt_iob_func`, `exit`/`abort` и часть `LoadLibrary`/`GetProcAddress`.
   - Реальные приложения обычно требуют больше CRT/STL: `printf`-семейство,
     `fwprintf`, locale, `time`, `qsort`, `bsearch`, `atexit`, `_initterm`,
     `__stdio_common_vfprintf`, SxS/activation context, `GetProcAddress` для
     `kernelbase` forwarders, TLS-переменные CRT, `InitializeCriticalSection`,
     `Interlocked*`, `GetProcessAffinityMask`, `GetSystemTimeAsFileTime` и др.
   - Overlapped I/O и wait-объекты не реализованы (или возвращают ошибку);
     сетевые `ws2_32`, COM/`ole32`, реестр/`advapi32`, `shell32` отсутствуют.
   - R08 (`MEM_RELEASE`/VMA-исчерпание) и R17 (диски/смещения/EOF) остаются за
     `win-api`/`exchange`/`pe-memory`; в этом отчёте они не закрыты.

4. **USER32/GDI и цикл событий (владельцы `win-apps`, `shell-ui`, `release`)**
   - В `win-gui` реализованы 112 имён USER32/GDI: окна, классы, контролы, очередь
     сообщений, таймеры, GDI-дисплей-лист и растеризация в `Painter`; в catalog
     `win-runtime` добавлены 47 оконных/GDI-функций. Собственные фикстуры
     используют только это подмножество.
   - Не реализованы ресурсы (`.rsrc`, `LoadStringW`, иконки/меню/диалоги),
     `comctl32` (ListView/TreeView/RichEdit/StatusBar), DWM/UxTheme, буфер обмена,
     IME, шрифты/`TextOut` с произвольными TTF, `BitBlt`-растр, GDI-объекты сверх
     лимита и дочерние guest-окна с отдельной отрисовкой. `DispatchMessageA`
     и ANSI-варианты поддержаны не полностью (в catalog в основном W-варианты).
   - Для реального показа окна нужен ring-0 `WaitHook` в `kernel-v3/src/gui.rs`:
     он опрашивает ввод, вызывает `paint_and_present` и спит до тика, а также
     проверяет 3-секундный watchdog. До интеграции release `GetMessageW` при пустой
     очереди вернёт `0xFFFFFFFF`, и приложение завершится с кодом 3. Патч-предложение
     и точные стыки — в `.wave-mvp/win-apps/patches/` и `report.md`.
   - Внешний GUI-процесс один, `WindowServer` имеет лимиты (16 окон, 128 сообщений,
     8 таймеров, 48 GDI-объектов); многопроцессность/многопоточность GUI и
     долгий интерактивный сеанс >3 с в MVP не проверены и не поддержаны.

## Критерии следующей приёмки (когда сборка/QEMU будут разрешены)

1. Применить патчи `pe-kernel-win-gui-gateway.patch` и `kernel-v3-winapp-pump.patch`,
   собрать `kernel-v3` UEFI `--features uefi,gui` без предупреждений/ошибок.
2. В изолированной QEMU-копии (свой временный каталог, `snapshot=on`, unique
   сокет, `-display none`) запустить `gui_timer.exe`: ожидается `PE-KERNEL: gui_timer.exe
   exited with code 0 (CPL3)` за <1 с, кадры прогресса и отсутствие `frame imbalance`.
3. Запустить `gui_paint.exe`/`gui_events.exe`: окно `Win64 App` с корректной
   отрисовкой, клик по контролам/смене фазы, `Q`/`Esc` и закрытие крестиком -> код 0;
   проверить хотя бы один пиксель/скриншот и лог отсутствия UserFault.
4. Повторить для одного-двух сторонних доверенных образцов только после появления
   поддержки DLL/TEB/TLS/SEH; для каждого зафиксировать первый неподдержанный
   импорт/исключение и причину, не выдавая отказ за совместимость.
