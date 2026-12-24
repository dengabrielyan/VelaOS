# RustOS native.exe — независимый GUI QEMU/QMP тест

`desktop-qa/native_suite.py` — отдельный тест готового образа
`kernel-v3/build/kernel-v3-gui.img` для Win64 PE-загрузчика. Он не изменяет
основной `run_desktop_qa.py`, ядро, GUI или исходный образ и пишет только в
`desktop-qa/native-artifacts/` и собственный временный каталог `/tmp/rnqa-*`.
Из `run_desktop_qa.py` только читаются вспомогательные примитивы (QMP/COM1,
PNG/PPM, геометрия, проверка маски курсора, разбор `MEM`); перед импортом
включён `sys.dont_write_bytecode = True`, чтобы не менять `__pycache__`.

## Простой запуск

Из корня проекта:

```sh
python3 desktop-qa/native_suite.py
```

Эквивалентно (после `chmod +x desktop-qa/native_suite.py`):

```sh
./desktop-qa/native_suite.py
```

Код возврата: `0` — все проверки прошли; `1` — провалена проверка или
сценарий (отчёт и артефакты всё равно сохраняются); `2` — ошибка запуска
(нет образа/OVMF, занят lock, ошибка подготовки временной копии).

Полезные параметры:

```sh
python3 desktop-qa/native_suite.py --image kernel-v3/build/kernel-v3-gui.img
python3 desktop-qa/native_suite.py --ovmf /usr/share/ovmf/OVMF.fd \
  --qemu qemu-system-x86_64 --artifacts desktop-qa/native-artifacts
python3 desktop-qa/native_suite.py --run-id after-rebuild
python3 desktop-qa/native_suite.py --boot-timeout 120 \
  --event-timeout 20 --exit-timeout 25
```

`--repeat-count` по умолчанию равен `10` (контракт теста). Другое значение
меняет только отладочный прогон и печатает предупреждение; для приёмки
используйте значение по умолчанию. `--keep-temp` сохраняет временную копию и
сокеты для отладки, путь печатается в конце.

## Контракт изоляции и QEMU

- Исходный `kernel-v3/build/kernel-v3-gui.img` только читается. Перед
  запуском он копируется в уникальный `/tmp/rnqa-<pid>-*` (копия делается
  повторно, если mtime/размер исходника изменились во время копирования),
  копия переводится в `0444`. QEMU открывает только копию и только с
  `snapshot=on`; после прогона SHA-256 копии сверяется с исходной.
- В `native-artifacts/.qemu.lock` берётся неблокирующая `flock`-блокировка:
  два экземпляра `native_suite.py` одновременно не запустят два QEMU.
  Сценарий один, QEMU запускается последовательно, не более одного процесса.
- Запуск QEMU:
  `qemu-system-x86_64 -machine q35 -m 512M -bios <OVMF.fd>
  -vga none -device VGA,vgamem_mb=4 -device virtio-tablet-pci
  -drive file=<копия>,format=raw,if=ide,index=0,snapshot=on
  -net none -display none -qmp unix:<уникальный qmp.sock>,server=on,wait=off
  -serial unix:<уникальный com1.sock>,server=on,wait=off -no-reboot`.
- Временный каталог с копией, сокетами, PPM и логом всегда удаляется в
  `finally` (кроме `--keep-temp`). Аварийный QEMU при ошибке/таймауте
  завершается через `terminate`, затем `kill`; факт принудительной остановки
  отражается в отчёте.
- Таймауты по умолчанию разумные: загрузка `120 s`, интерактивный шаг
  `20 s`, завершение QEMU после ACPI S5 `25 s`.

## Аппаратная мышь и GUI

В QEMU обязательно передаётся `-device virtio-tablet-pci`. Ядро должно
сообщить в COM1 `[input] absolute tablet ready`; без этой строки тест падает.
Указатель двигается только через QMP:

```json
{"execute":"input-send-event","arguments":{"events":[
  {"type":"abs","data":{"axis":"x","value":1384}},
  {"type":"abs","data":{"axis":"y","value":1682}}
]}}
{"execute":"input-send-event","arguments":{"events":[
  {"type":"btn","data":{"button":"left","down":true}}
]}}
```

При GOP `1280x800` пиксель ярлыка Terminal `(54, 41)` кодируется в
`abs`-координаты `(1384, 1682)` по формуле минимального raw
`ceil(pixel * 32767 / (extent - 1))`, чтобы гостевое масштабирование
virtio-input вернуло ровно `(54, 41)`. Сырые значения и фактические GOP
сохраняются в `report.json` (`tablet_target`). Тест проверяет:

1. курсор после `abs` стоит в `(54, 41)` (маска антиалиасингового курсора по
   скриншоту);
2. ячейка ярлыка `(12, 12, 84, 80)` перерисована в hover-состоянии;
3. кнопка мыши через `input-send-event` `btn` открывает Terminal
   (`[wm] open Terminal`, тёмный клиент Terminal на PNG);
4. в `qmp.log` есть только `abs`/`btn` события, нет `rel`, и есть
   `screendump`.

Скриншоты обязательны: `01-splash.png`, `02-desktop.png`,
`03-terminal-shortcut-hover.png`, `04-terminal-open.png`,
`05-native-initial.png`, `06-unknown-file.png`, `07-unsupported-pe.png`,
`08-demo-initial.png`, затем для каждого из 10 повторов три снимка:
`*-repeat-NN-before-mem.png`, `*-repeat-NN-native-run.png` или
`*-repeat-NN-demo-run.png`, `*-repeat-NN-after-mem.png` (всего 38 PNG).
Каждый PNG проверяется на корректный заголовок, размеры GOP, непустоту и
число цветов; для снимков Terminal дополнительно требуется не менее
половины клиента цвета фона терминала и изменение области клиента после
каждой команды.

## Функциональные проверки

Все команды вводятся с PS/2-клавиатуры через QMP `send-key` в окно Terminal,
открытое аппаратной мышью. Ожидаемые результаты проверяются по точному
выводу COM1 и по скриншотам:

| Команда | Обязательный фактический результат |
|---|---|
| `native.exe` | `[pe] image source: FAT32`, затем ровно одна строка `[pe] private CR3=0x… kernel=0x… guard=unmapped` (адреса выровнены на 4 KiB и различны), затем `Win64 native OK` и точная строка `PE-KERNEL: native.exe exited with code 42 (CPL3)`; порядок строк проверяется, запрещены `failed/stopped/frame imbalance/embedded fallback` |
| `run demo.exe` | `[pe] image source: FAT32`, затем ровно одна строка `[pe] private CR3=0x… kernel=0x… guard=unmapped`, затем `Hello from a real PE32+ .exe running on bare metal` и точная строка `PE-KERNEL: demo.exe exited with code 0 (CPL3)`; порядок строк проверяется |
| `run missing.exe` | ровно один `run missing.exe: file not found`; нет `[pe] image source:`, `[pe] private CR3=`, `PE-KERNEL:`, вывода native/demo |
| `run EFI/RustOS/HELLO.TXT` | `[pe] image source: FAT32` и ровно одна ошибка `PE-KERNEL: HELLO.TXT failed: PE error: input is too short for a DOS header`; нет `[pe] private CR3=`, `exited with code`, `Win64 native OK`, `Hello from...` |

### 10 повторов с чередованием и `mem` до/после

После четырёх начальных проверок выполняются ровно **10 повторов**:

```text
01 native.exe
02 run demo.exe
03 native.exe
04 run demo.exe
...
09 native.exe
10 run demo.exe
```

То есть 5 запусков `native.exe` и 5 запусков `run demo.exe`. Каждый повтор
состоит из:

1. команда `mem` → сохраняется пара строк `MEM: frames ...` / `MEM: heap ...`
   и PNG `before-mem`;
2. команда `native.exe` или `run demo.exe` → проверяются точные маркеры
   FAT32, private CR3 с `guard=unmapped`, фактический вывод (`Win64 native
   OK` либо приветствие demo), точная строка `... exited with code 42 (CPL3)`
   либо `... exited with code 0 (CPL3)`, отсутствие ошибок; PNG запуска;
3. снова `mem` → сохраняется вторая пара `MEM` и PNG `after-mem`;
4. проверка счётчиков до/после:
   - `frames managed/free/allocated` не изменились;
   - `alloc_calls - free_calls` (незавершённые выделения кадров) не изменился;
   - приращения `alloc_calls` и `free_calls` равны и больше нуля;
   - `heap total/free/used` не изменились;
   - `allocs - frees` не изменился;
   - приращения `allocs` и `frees` равны и больше нуля.

Дополнительно общая проверка всех 20 снимков `mem` (10 before + 10 after)
требует отсутствия дрейфа `frames free/allocated` и `heap free/used` на всём
прогоне и баланса суммарных вызовов. Отдельная проверка подтверждает порядок
чередования и количество 5/5.

В конце через QMP отправляется `Ctrl+Q`; ожидаются
`[gui] quit requested`/`[gui] exit requested`, `SHUTDOWN: ACPI S5 poweroff`,
самостоятельный выход QEMU с кодом `0`. Затем сверяются точные количества
маркеров в COM1 (для 10 повторов: `Win64 native OK` ×6 вместе с начальным,
`native.exe ... code 42 (CPL3)` ×6, demo-вывод и `code 0 (CPL3)` ×6,
`[pe] image source: FAT32` ×13, `[pe] private CR3=` ×12,
`[term] cmd=mem` ×20, `run missing.exe` ×1, `HELLO.TXT` ×1,
`PE-KERNEL:` ×13) и отсутствие panic/exception/утечек/остановки tablet.

## Артефакты и отчёт

После каждого запуска создаётся `desktop-qa/native-artifacts/<run-id>/`,
последний доступен через симлинк `desktop-qa/native-artifacts/latest`:

```text
native-artifacts/latest/
  report.md       # человекочитаемый отчёт: окружение, таблица повторов, все проверки, timings
  report.json     # полный структурированный отчёт (checks, initial_results, repeats, samples)
  metadata.json   # та же структурированная информация для машинного чтения
  serial.log      # полный COM1-лог OVMF/ядра/PE/GUI
  qmp.log         # все QMP-команды и ответы (C:/S:), включая abs/btn/screendump
  qemu.log        # версия и argv QEMU + stdout/stderr
  error.txt       # traceback только при ошибке
  shots/*.png     # 38 проверенных PNG-скриншотов (PPM удалены)
```

В `report.md` сохраняются: SHA-256 снимка образа и флаг неизменности копии,
точный QEMU argv, версии QEMU/OVMF/Python, GOP и raw `abs`-координаты, таблица
10 повторов с командами, выходом, кодом, кадрами/heap и их дельтами,
timings от запуска QEMU, длительности, cleanup и все проверки PASS/FAIL.
При провале проверки отчёт, логи и уже снятые PNG сохраняются; в
`error.txt` пишется traceback, в `report.md` — ошибка и список проваленных
проверок.

Повторный прогон после пересборки ядра:

```sh
python3 desktop-qa/native_suite.py
```

Каждый прогон получает новый `<run-id>` (UTC timestamp + PID), поэтому
предыдущие артефакты не перезаписываются; `latest` переключается на последний.

## Проверенный базовый прогон

На образе с SHA-256
`ddd14c4d0c7e66dc94e42e14a8fb3115604e97dfb5c69c7029bb33a0b64e9483`
(QEMU 10.2.1, OVMF `/usr/share/ovmf/OVMF.fd`, Python 3.14.4) команда
`python3 desktop-qa/native_suite.py` завершилась с кодом `0`:

- run `20261224T090351Z-694421`, **60/60 проверок PASS**, 38 PNG, `30.617 s`;
- GOP `1280x800`, `[input] absolute tablet ready`, QMP `abs` для `(54, 41)` —
  raw `(1384, 1682)`, клик `btn` открыл Terminal;
- `native.exe`: `[pe] private CR3=0x166000 kernel=0x140000 guard=unmapped`,
  `Win64 native OK`, `PE-KERNEL: native.exe exited with code 42 (CPL3)`;
- `demo.exe`: `[pe] private CR3=0x166000 kernel=0x140000 guard=unmapped`,
  `Hello from a real PE32+ .exe running on bare metal`,
  `PE-KERNEL: demo.exe exited with code 0 (CPL3)`;
- `run missing.exe`: `run missing.exe: file not found`;
- `run EFI/RustOS/HELLO.TXT`: `PE-KERNEL: HELLO.TXT failed: PE error: input is
  too short for a DOS header`;
- все 10 повторов (5 `native.exe` + 5 `run demo.exe`): кадры
  `free=114843`, `allocated=15915` и heap `free=256 KiB`, `used=0 KiB`
  неизменны до/после каждого запуска; каждый запуск сбалансирован
  `+25/+25` кадров и `+1/+1` heap-вызова, суммарно `+250/+250` и `+10/+10`;
- QEMU завершился сам с кодом `0` после `Ctrl+Q` и ACPI S5; принудительного
  cleanup не было, временный каталог и сокеты удалены, SHA-256 копии образа
  не изменился.

Полный отчёт: `desktop-qa/native-artifacts/latest/report.md`.
