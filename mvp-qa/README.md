# RustOS wave-MVP acceptance (`mvp-qa`)

Независимый Python 3 раннер для готового образа RustOS. Он не изменяет
`kernel-v3/`, `gui/`, `vm/`, `desktop-qa/` или исходный образ; каждый
запуск использует временную копию образа (`snapshot=on`), уникальный
каталог `/tmp/mvpqa-*`, собственные QMP/COM1 unix-сокеты и не более одного
процесса QEMU. Штатные профили идут с `-display none`; единственное
исключение — профиль `start-menu-sdl-wayland`: он поднимает собственный
изолированный `kwin_wayland --virtual` и настоящее окно QEMU SDL/Wayland
(см. ниже). Вспомогательные примитивы read-only импортируются из
`desktop-qa` с `sys.dont_write_bytecode = True`.

## Запуск

Из корня репозитория:

```sh
python3 mvp-qa/run_mvp_qa.py --list-profiles
python3 mvp-qa/run_mvp_qa.py --profile baseline-pointer-512m-1280x800
python3 mvp-qa/run_mvp_qa.py --profile baseline-pointer-256m-800x600
python3 mvp-qa/run_mvp_qa.py --profile home-reboot
python3 mvp-qa/run_mvp_qa.py --profile no-inputs-graceful
python3 mvp-qa/run_mvp_qa.py --profile start-menu-pointer-512m-1280x800
python3 mvp-qa/run_mvp_qa.py --profile start-menu-pointer-256m-800x600
python3 mvp-qa/run_mvp_qa.py --profile start-menu-ps2-relative
python3 mvp-qa/run_mvp_qa.py --profile start-menu-sdl-wayland
python3 mvp-qa/run_mvp_qa.py --profile baseline-pointer-512m-1280x800,home-reboot,no-inputs-graceful
python3 mvp-qa/run_mvp_qa.py --profile all   # или без --profile: все профили
```

`--image PATH` выбирает проверяемый GPT/FAT32 образ (по умолчанию
`kernel-v3/build/kernel-v3-gui.img`, для финальной упаковки можно передать
`stage2-qa/dist/rustos-stage2.img`); `--run-id` задаёт каталог артефактов;
`--ovmf`/`--qemu` переопределяют firmware/бинарник; `--keep-temp` оставляет
временный каталог для отладки. Таймауты по умолчанию: boot 120 s, event 20 s,
exit 25 s.

## Статусы

- `PASS` — проверка реально выполнена и совпала с ожиданием.
- `FAIL` — проверка выполнена и выявила дефект.
- `BLOCKED` — зависимость/интеграция ещё отсутствует; это не PASS.

Код возврата 0 только если все выбранные профили имеют статус `PASS`.
Если есть `BLOCKED`/`FAIL`, код 1; ошибка подготовки/lock — 2. Отчёт
сохраняется всегда (кроме сбоя до создания каталога прогона).

## Профили

| Профиль | Что проверяет |
|---|---|
| `baseline-pointer-512m-1280x800` | Tide boot, `virtio-tablet-pci` через QMP `abs`: точные углы/середины краёв (изменения только в пределах точного клиппированного footprint курсора), hover/клик ярлыка Terminal `(54,41)`, ПКМ-контекстное меню и Escape, чистый Ctrl+Q |
| `baseline-pointer-256m-800x600` | То же на втором разрешении/RAM (physical coordinates масштабируются 800x600) |
| `home-reboot` | Временный 8 MiB `RUSTHOME`: создание папки ПКМ+New folder+ввод имени, `saved=true items=1`, Ctrl+Q, второй boot с тем же диском: `restored generation 1`, `persistent=true items=1`, SHA-256 home не меняется |
| `no-inputs-graceful` | `q35,i8042=off` без tablet: desktop загружается, `[ps2] mouse init failed ... keyboard only`, COM1 fallback `mem`/`shutdown`, QEMU exit 0 |
| `network-device-e1000` | QEMU user-net + e1000: драйвер ядра печатает `[net] READY driver=e1000 ... link=up max_frame=1518`; GUI стартует и чисто выключается |
| `network-device-absent` | QEMU без NIC: `[net] NIC none (supported e1000 not present)`, нет ложного READY, GUI стартует и чисто выключается |
| `audio-hda-wav` | Intel HDA + QEMU `-audiodev wav`: READY, короткий startup chime завершается `[audio] playback complete`, WAV содержит ненулевой PCM; capture не включается. На ранней сборке выявлен DEFECT-1 (см. `.wave-mvp/qa/report.md`) |
| `audio-no-hda` | Без HDA: честный `NO-CARD`, нет READY/start/complete, GUI работает и чисто выключается |
| `start-menu-pointer-512m-1280x800` | **R00a.** `virtio-tablet-pci` + QMP `abs`: наведение на «Пуск» с верхней, левой и правой сторон по нижней кромке панели, все углы/края painted face и нижний ряд; не-hover за границей hit rect; одиночный клик снизу открывает/закрывает меню; путь по всем строкам до нижнего ряда Task Manager и обратно; отмена перетаскиванием; клик вне меню; отсутствие click-through по панели; Ctrl+Esc/Esc; Terminal из плитки |
| `start-menu-pointer-256m-800x600` | То же на 800×600 / 256 МиБ (`VGA vgamem_mb=2`) |
| `start-menu-ps2-relative` | **R00a, PS/2 без tablet.** Только относительная мышь PS/2: перелёт за правый нижний и левый нижний углы с точным clamp, точный возврат к нижней кромке «Пуск», hover/клик, путь до нижней строки меню и обратно, отмена press-drag, Terminal из плитки и `mem` с PS/2 клавиатуры, Ctrl+Q |
| `start-menu-sdl-wayland` | **R00a, реальное окно.** Изолированный `kwin_wayland --virtual` + QEMU `-display sdl,gl=off,show-cursor=off,full-screen=on`, строгий `SDL_VIDEODRIVER=wayland` без `DISPLAY`; проверка `/proc/<qemu>/maps` (`libSDL2`, `libwayland-client`), окно QEMU в KWin, ввод реальной мыши/клавиатуры через KWin EIS (libei): нижняя кромка «Пуск», меню до нижней строки и обратно, Terminal + `mem`, штатный Ctrl+Q |
| `network-dns`, `network-offline`, `browser-download-reboot`, `exchange-import-reboot`, `settings-audio` | зарезервированы под новые функции волны; пока явно `BLOCKED` с причиной |

## R00a: «Пуск», нижняя кромка, PS/2 и настоящее SDL/Wayland окно

Причина регрессии: painted-кнопка «Пуск» заканчивалась на `work.bottom()+7+34`
(например, y=793 при высоте 800), а до нижней кромки панели/экрана оставалось
6 px, не попадавших в hit-test. В `gui/src/layout.rs` добавлена
`start_hit_rect` (та же ширина/верх, низ = `height`), `gui/src/controls.rs`
использует её в hit-test, `paint.rs` — для состояния hover/pressed. QA
проверяет именно нижнюю строку экрана `y=height-1` и движение с разных сторон,
а не клик в центре кнопки.

Профили `start-menu-pointer-*` работают только с собственным временным
образом, QMP и COM1 сокетами. `start-menu-ps2-relative` запускает q35 без
`virtio-tablet-pci` (PS/2 мышь и клавиатура включены).

`start-menu-sdl-wayland` запускает helper `mvp-qa/sdl_wayland.py` под
`dbus-run-session`. Helper:

- создаёт приватные `XDG_RUNTIME_DIR`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
  `XDG_CACHE_HOME`, `HOME` внутри `--runtime` и `kwin_wayland --virtual
  --socket rq-<unique>`; чужие Wayland/X11 сокеты не используются;
- запускает QEMU с `-display sdl,gl=off,show-cursor=off,full-screen=on`,
  `SDL_VIDEODRIVER=wayland`, `SDL_MOUSE_RELATIVE_MODE_WARP=0`, без `DISPLAY`;
  QEMU получает копию образа `snapshot=on`, собственные QMP/COM1 сокеты;
- подключается к приватному `org.kde.KWin /org/kde/KWin/EIS/RemoteDesktop`
  через `gi` (Gio/GLib) и libei 1.x (`libei.so.1`) ctypes; отправляет
  абсолютные движения, кнопки и evdev-коды клавиш;
- проверяет окно через KWin scripting, гостевой экран — через QMP
  `screendump`, ввод — по изменению пикселей, serial-маркерам и выходу
  QEMU с кодом 0;
- сам убирает KWin, QEMU, EIS и процессы приватной dbus-сессии; при
  отсутствии `kwin_wayland`, `libei.so.1`, `gi` или `dbus-run-session`
  пишет честный `BLOCKED`, а не PASS.

Требования хоста для этого одного профиля: Linux с `/usr/bin/python3` и
PyGObject (`gi`), `libei.so.1`, `kwin_wayland`, `dbus-run-session`,
`qemu-system-x86_64` с SDL. Если зависимости отсутствуют, профиль
завершается статусом `BLOCKED` с причиной. Остальные профили требуют только
стандартную библиотеку Python 3 и QEMU/OVMF.

Проверка добавленных R00a-профилей после фазы CODE ONLY:

```sh
/usr/bin/python3 -B mvp-qa/run_mvp_qa.py --profile start-menu-pointer-512m-1280x800
/usr/bin/python3 -B mvp-qa/run_mvp_qa.py --profile start-menu-pointer-256m-800x600
/usr/bin/python3 -B mvp-qa/run_mvp_qa.py --profile start-menu-ps2-relative
/usr/bin/python3 -B mvp-qa/run_mvp_qa.py --profile start-menu-sdl-wayland
```

Сохранять полный `--run-id` нужно после каждого прогона; одиночный профиль
в `latest` намеренно не считается финальным strict-отчётом. Предварительные
доказательства до CODE ONLY лежат в `mvp-qa/artifacts/start-probe-wave4/`
(QMP-зонд нижней кромки на изолированной сборке `bcc7a635…`, образ
`ab09164e…`) и `mvp-qa/artifacts/sdl-wayland-probe/` (запуск настоящего
SDL/Wayland окна в приватном KWin, до интеграции EIS-ввода в профиль).

## Артефакты

```text
mvp-qa/artifacts/latest/
  report.md / report.json
  profiles/<profile>/
    profile.json
    boot-NN-<label>/
      serial.log qemu.log qmp.log shots/*.png
```

В отчёте сохраняются SHA-256 копии образа, точный QEMU argv, timings,
cleanup, все проверки и причины BLOCKED. `mvp-qa/artifacts/.qemu.lock`
не даёт запустить два mvp-qa прогона одновременно.
