# RustOS Desktop independent QEMU QA

Независимый Python 3 (только стандартная библиотека) тест готового образа
`kernel-v3/build/kernel-v3-gui.img`. Он не импортирует `kernel-v3/tools/gui_test.py`,
не запускает `kernel-v3/run*`, `gui/run*`, `stage*-qa` и не использует их сокеты
или артефакты. Ядро и GUI не изменяются, тестовых хуков в ядро не добавляется.

## Контракт и границы

- Перед прогоном образ копируется в уникальный временный каталог `/tmp/rqa-<pid>-*`
  (копия при необходимости делается заново, если исходник меняется во время
  копирования). Все сценарии запускаются только с этой копии через
  `-drive ...,snapshot=on`; исходный образ не открывается QEMU на запись.
- Каждый сценарий получает свои временные unix-сокеты QMP и COM1 внутри
  временного каталога: `-qmp unix:.../qmp.sock,server=on,wait=off` и
  `-serial unix:.../com1.sock,server=on,wait=off`.
- QEMU запускается только как `qemu-system-x86_64 -machine q35 ... -bios OVMF
  -display none ... -no-reboot`, без физических дисков, `/dev/sd*`, внешних
  томов и без интерактивного рабочего стола.
- Управление только через QMP (`send-key`, `input-send-event` с `rel`/`btn`,
  `screendump`); COM1-сокет используется для чтения журнала и, в сценарии без
  PS/2, для проверки штатного COM1 fallback ввода.
- Одновременно допускается не более одного процесса QEMU: сценарии идут
  последовательно, а на весь прогон берётся неблокирующая advisory-блокировка
  `desktop-qa/.qemu.lock` (второй параллельный запуск сразу завершается с кодом 2).
- В `finally` всегда закрываются сокеты, завершается/при необходимости
  принудительно останавливается QEMU, удаляются временная копия, PPM и сокеты
  (если не передан `--keep-temp`).
- По умолчанию таймауты: загрузка до 120 с, интерактивный шаг до 20 с,
  завершение QEMU после ACPI S5 до 25 с.

## Требования

- Linux с `qemu-system-x86_64` (проверено на QEMU 10.2.1) и OVMF firmware;
  по умолчанию ищется `/usr/share/ovmf/OVMF.fd` или `/usr/share/OVMF/OVMF.fd`.
- Python 3.9+ (проверено на Python 3.14.4), без сторонних Python-пакетов.
- Готовый образ `kernel-v3/build/kernel-v3-gui.img`.

## Простой запуск

Из корня репозитория:

```sh
./desktop-qa/run.sh
# эквивалентно:
python3 desktop-qa/run_desktop_qa.py
```

Полный прогон запускает все сценарии по очереди и сохраняет отчёты и артефакты
в `desktop-qa/artifacts/<run-id>/`; последний прогон доступен как
`desktop-qa/artifacts/latest/`. Код возврата 0 только если прошли все сценарии
и все проверки; 1 — есть проваленная проверка/сценарий; 2 — ошибка запуска
(нет образа/OVMF, занят lock и т.п.).

Полезные параметры:

```sh
./desktop-qa/run.sh --list-scenarios
./desktop-qa/run.sh --only core-256m-800x600
./desktop-qa/run.sh --only core-512m-1280x800,no-ps2-512m
./desktop-qa/run.sh --boot-timeout 120 --event-timeout 20 --exit-timeout 25
./desktop-qa/run.sh --image kernel-v3/build/kernel-v3-gui.img \
  --ovmf /usr/share/ovmf/OVMF.fd --qemu qemu-system-x86_64
```

`--only` принимает повторяемый параметр или список через запятую. Для отладки
`--keep-temp` оставляет временный каталог с копией образа и сокетами, путь
печатается в конце.

## Сценарии

| Сценарий | RAM | Параметры видеокарты QEMU | Ожидаемый GOP | Что проверяется |
|---|---:|---|---|---|
| `core-512m-1280x800` | 512 MiB | `-vga none -device VGA,vgamem_mb=4` | 1280x800 | полный интерактивный сценарий |
| `core-256m-800x600` | 256 MiB | `-vga none -device VGA,vgamem_mb=2` | 800x600 | полный интерактивный сценарий |
| `core-768m-1920x1080` | 768 MiB | `-vga none -device VGA,vgamem_mb=8` | 1920x1080 | полный интерактивный сценарий |
| `no-ps2-512m` | 512 MiB | `-machine q35,i8042=off -vga none -device VGA,vgamem_mb=4` | 1280x800 | загрузка без PS/2, fallback `mouse init failed ... keyboard only`, COM1-ввод `mem` и `shutdown` |

Три разных GOP-разрешения получены штатным параметром эмулируемой карты
`vgamem_mb` (2/4/8 МиБ), без патчей ядра: при 2 МиБ OVMF/kernel выбирают
800x600, при 4 МиБ — 1280x800, при 8 МиБ — 1920x1080. В отчёте для каждого
сценария сверяется фактический `[gop] WxH` с ожидаемым.

### Полный интерактивный сценарий (`core-*`)

В каждом из трёх разрешений и объёмов RAM реально выполняются и проверяются:

1. Загрузка OVMF/kernel, маркер GOP, маркер splash, desktop ready; PNG
   `01-splash.png` и `02-desktop.png`, размеры PNG совпадают с GOP, изображения
   не чёрные, градиент кнопки Пуск и курсор в центре проверяются по пикселям.
2. Относительный ввод мыши через QMP `input-send-event` `rel`: курсор уводится
   далеко за правый нижний угол, проверяется clamp hotspot в `(W-1, H-1)` и
   обрезанный курсор на PNG `03-cursor-bottom-right.png`; затем точным
   относительным смещением возвращается к центру кнопки Пуск, проверяется
   маска стрелки, восстановление пикселя старого края и hover-подсветка на PNG
   `04-cursor-start-hover.png`; клик открывает меню (`05-start-menu.png`).
3. Закрытие меню Escape, затем F1 с клавиатуры открывает его заново
   (`06-f1-menu.png`).
4. Ввод `terminal` в поле поиска Start меняет область меню и поле поиска
   (`07-search-terminal.png`), Enter открывает Terminal (`08-terminal-open.png`,
   проверяется тёмный клиент окна).
5. В Terminal вводятся `mem`, `run demo.exe`, `mem`, ещё раз `run demo.exe`,
   `mem`. Для каждого запуска PE в отдельном отрезке COM1-лога требуются ровно
   один `[pe] image source: FAT32`, строка приветствия PE и
   `PE-KERNEL: demo.exe exited with code 0`; запрещены `embedded fallback`,
   `demo.exe failed`, `frame imbalance`. По трём выводам `mem` проверяется
   отсутствие утечки: одинаковые `frames free/allocated`, одинаковые
   `heap free/used/total`, одинаковый остаток `alloc_calls - free_calls` и
   `allocs - frees`; прирост alloc/free за каждый запуск сбалансирован.
   Сохраняются PNG `09-mem-baseline.png`, `10-demo-run-1.png`,
   `11-mem-after-run1.png`, `12-demo-run-2.png`, `13-mem-after-run2.png`.
6. `Ctrl+M` сворачивает Terminal (`[wm] minimize Terminal`, `14-terminal-minimized.png`,
   фон терминала исчезает); `Tab` восстанавливает и фокусирует его
   (`[wm] focus Terminal`, `15-terminal-restored-tab.png`, фон и размеры
   восстанавливаются).
7. `Ctrl+Q` даёт `[gui] quit requested`/`[gui] exit requested`, затем
   `SHUTDOWN: ACPI S5 poweroff`; QEMU должен сам выйти с кодом 0. Дополнительно
   проверяется отсутствие panic/exception/failed/frame imbalance в COM1-логе.

В без-PS2 сценарии дополнительно проверяется, что при `i8042=off` ядро не
зависает, печатает `[ps2] mouse init failed: Timeout; keyboard only`, доходит до
desktop, принимает `mem` и `shutdown` через COM1 fallback и штатно выключается
через ACPI S5. Ограничение QEMU: в q35 устройства `ps2-kbd` и `ps2-mouse`
встроены в общий контроллер i8042, поэтому штатной опции «убрать только мышь,
оставив PS/2-клавиатуру» нет; `i8042=off` убирает оба PS/2-устройства. Это
явно фиксируется в отчёте как ограничение среды, а не выдаётся за проверку
GUI-горячих клавиш без мыши.

## Артефакты и отчёт

Структура прогона:

```text
desktop-qa/artifacts/latest/
  report.md                    # человекочитаемый отчёт по сценариям и проверкам
  report.json                  # машинночитаемый отчёт, timings, environment, findings
  scenarios/<name>/
    metadata.json              # argv QEMU, статус, timings, checks, MEM, cleanup, sha PNG
    serial.log                 # полный сырой COM1-лог (OVMF + kernel + shell/GUI)
    qemu.log                   # stdout/stderr процесса QEMU
    qmp.log                    # все QMP-запросы/ответы (C:/S:)
    error.txt                  # traceback только при ошибке сценария
    shots/*.png                # проверенные PNG-скриншоты (PPM удаляется после конвертации)
```

В `report.md`/`report.json` сохраняются: SHA-256 снимка образа и проверка, что
копия не изменилась, версия QEMU, путь OVMF, RAM/видеопараметры/фактический GOP,
все проверки с PASS/FAIL и деталями, timestamps/`timings_from_qemu_launch_s`
(serial/qmp connect, GOP, splash, desktop, terminal, MEM, demo-запуски,
minimize/restore, quit, ACPI, exit), длительности действий, три MEM-сэмпла,
информация о cleanup и ограничениях. При неудаче отчёт и логи всё равно
сохраняются; воспроизведение одного сценария:

```sh
python3 desktop-qa/run_desktop_qa.py --only <имя-сценария>
```

Для найденной проблемы в `report.md` достаточно взять `Error`/проваленную
строку проверки, `scenarios/<name>/serial.log`, `qemu.log`, `qmp.log`,
`error.txt` и соответствующий PNG из `shots/`.
