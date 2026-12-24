# 4. Доказательства, свежесть и автоматическая проверка

## 4.1. Зачем отдельная проверка

В волне несколько команд одновременно меняют ядро, GUI, драйверы и образ.
Лог `PASS`, снятый до пересборки образа, быстро перестаёт быть
доказательством. Наличие файла `report.md` тоже ничего не гарантирует:
отчёт может быть пустым, относиться к старому SHA-256, содержать `FAIL`
или быть помечен как `physical`, хотя запускался только QEMU.

`docs/os-spec/tools/check_evidence.py` проверяет **декларации** о
свидетельствах в [`manifest.json`](manifest.json):

- существует ли файл и является ли он обычным файлом внутри корня проекта;
- если в `path` задан glob (`*`, `?`, `[]`), выбирается самый свежий
  подходящий обычный файл внутри корня; отсутствие совпадений — `missing`,
  а `..`/абсолютный шаблон отвергаются как ошибка конфигурации;
- не пуст ли он (`min_bytes`);
- не старше ли допустимого возраста (`max_age_hours`, глобальный
  `--max-age-hours` берёт минимум с записью);
- не датирован ли он будущим временем за пределами допуска (`future_skew_seconds`);
- совпадает ли SHA-256 (если закреплён);
- если задано `sha256sums: true` для `artifact-hash`, проверяет ли файл
  `SHA256SUMS` каждую указанную цель (размер и SHA-256 читаются потоково;
  абсолютные/выходящие за корень пути отклоняются);
- если задано `sha256_values`, проверяет ли файл `manifest.env` значения
  `KEY=<sha256>` (например, `IMAGE_SHA256`) против реального SHA-256
  указанных артефактов;
- присутствуют ли обязательные маркеры (`contains`) и отсутствуют ли
  запрещённые (`forbidden`);
- новее ли свидетельство перечисленных файлов/каталогов (`newer_than`), то
  есть не было ли пересборки образа/изменения исходника после прогона;
- соответствует ли среда заявленной области (`native-host`, `emulator`,
  `physical`) и заполнены ли обязательные атрибуты среды;
- заявлен ли результат как успешный (`observed.exit_code = 0`,
  `observed.passed = true`); запись с `exit_code != 0` или `passed != true`
  отвергается как ошибка конфигурации, а не «условный PASS».

Проверщик **не запускает** сборку, QEMU или тесты и **не переписывает** чужие
артефакты. Он пишет только:

- `docs/os-spec/evidence/evidence-report.json`;
- `docs/os-spec/evidence/evidence-report.md`.

## 4.2. Коды возврата и режимы

| Код | Значение |
|---:|---|
| `0` | В обычном режиме: все `required: true` записи прошли. В `--strict`: прошли все записи. |
| `1` | Есть проваленные/отсутствующие/устаревшие обязательные записи (или любые записи в `--strict`). |
| `2` | Ошибка конфигурации: нет манифеста, неверная схема/тип/область, путь выходит за корень, дублирующийся ID, заявлен failed-результат как passing и т.п. |

Команды:

```sh
# 1. Проверить сам проверщик (без сети, standard library)
python3 docs/os-spec/tools/test_check_evidence.py

# 2. Проверить обязательную текущую базу
python3 docs/os-spec/tools/check_evidence.py --root .

# 3. Финальные ворота волны: все записи, включая mvp-qa и свежие повторы
python3 docs/os-spec/tools/check_evidence.py --root . --strict

# Дополнительный жёсткий предел возраста, например 48 часов
python3 docs/os-spec/tools/check_evidence.py --root . --max-age-hours 48 --strict
```

## 4.3. Схема записи манифеста

```json
{
  "id": "emulator.example",
  "title": "Что именно подтверждено",
  "owner": "release",
  "kind": "qemu-run",
  "scope": "emulator",
  "path": "path/inside/repo/report.json",
  "required": true,
  "max_age_hours": 48,
  "min_bytes": 1000,
  "contains": ["PASS", "specific marker"],
  "forbidden": ["FAIL", "PANIC"],
  "newer_than": ["kernel-v3/build/kernel-v3-gui.img"],
  "sha256": "64 lowercase hex characters (optional)",
  "command": "exact reproducible command",
  "observed": {"exit_code": 0, "passed": true},
  "environment": {
    "mode": "qemu-ovmf",
    "firmware": "OVMF (/usr/share/ovmf/OVMF.fd)",
    "machine": "q35, 512 MiB",
    "disk_policy": "unique temporary copy, snapshot=on"
  },
  "notes": "Ограничения и причина, почему запись обязательна/необязательна"
}
```

Допустимые `kind`: `host-test-log`, `uefi-build`, `qemu-run`, `qa-report`,
`release-manifest`, `artifact-hash`.

Допустимые `scope` и `environment.mode`:

| scope | Допустимый mode | Обязательные поля environment |
|---|---|---|
| `native-host` | `host` | — |
| `emulator` | `qemu-ovmf`, `emulator` | `firmware`, `machine`, `disk_policy` |
| `physical` | `physical` | `firmware`, `hardware` |

`path` может быть точным путём или glob-шаблоном (например,
`desktop-qa/artifacts/*/report.json` или
`kernel-v3/artifacts/workspace-*.log`). Шаблон позволяет проверять самый
свежий прогон без ручной правки манифеста после каждого нового `run-id`.
`sha256` следует закреплять для **неизменяемых** отчётов/логов. Для
пересобираемых образов и итоговых `report.json` нового запуска хеш образа
фиксируется внутри самого отчёта/`SHA256SUMS`, иначе любая пересборка
навсегда ломала бы манифест.

Поле `"sha256sums": true` допустимо только для `kind: "artifact-hash"` и
означает: файл является списком `SHA256SUMS`, все перечисленные в нём
обычные файлы должны существовать внутри корня и совпадать по SHA-256.

Поле `"sha256_values": [{"key": "IMAGE_SHA256", "path": "..."}]` допустимо
для манифестов упаковки: проверяется наличие ключа и точное совпадение его
значения с SHA-256 реального файла. Это ловит ситуацию, когда образ
пересобран, а `manifest.env` остался от старой сборки.

`newer_than` поддерживает файлы и каталоги. Для каталога берётся самый
свежий mtime обычных файлов, при этом каталоги `target` исключаются.
Указывайте конкретный образ/исходник, а не весь репозиторий.

## 4.4. Требования к свидетельствам по областям

### native/host

- лог `cargo test`/`unittest` с итогом (`test result: ok`, число тестов);
- команда запуска и путь манифеста/крейта;
- SHA-256 или дата, если лог неизменяем;
- в `notes` — что именно проверено на модели и что не проверено на живой ОС.

### emulator/OS

- путь к образу/копии и SHA-256 снимка; отметка, что исходный образ и копия
  не изменены (`copy_sha_unchanged`/`snapshot=on`);
- точная команда или профиль QA, модель QEMU/OVMF, RAM, дисплей, параметры
  диска;
- серийный лог или JSON/PNG с маркерами `PASS`, код выхода QEMU `0`,
  отсутствие `PANIC`/`FAILED`;
- для UI — скриншоты/пиксельные проверки и геометрия окна;
- отдельный профиль для отсутствия устройства/ошибки, если требование
  включает безопасный отказ.

### physical/OS

- модель ПК/материнской платы, версия прошивки, CPU, RAM, носитель,
  устройство ввода/сети/звука;
- подтверждение, что использовался выделенный тестовый носитель, а не
  системный диск;
- лог/фото/хеш установленного образа и точный перечень проверенных
  сценариев;
- без такого пакета строка матрицы остаётся `physical: not verified`.

## 4.5. Что проверяет текущий манифест

На срезе 2026-12-24 11:30 UTC в `manifest.json` объявлены 18 записей,
разделённых на два уровня.

**Обязательные записи обычного режима — только опубликованная база 13:09:**
упаковочный манифест и SHA-256 Stage-2 (сверка `manifest.env` и
`SHA256SUMS` с реальными файлами), загрузка `stage2-qa/artifacts/image.log`,
полная матрица `desktop-qa/artifacts/20261224T090955Z-715165/report.json`
(4/4) и сквозной `kernel-v3/artifacts/gui-serial.log`. Обычный режим отвечает
на вопрос «цел ли подтверждённый базовый выпуск», а не «готов ли MVP волны».

**Волновые записи (`wave.*`, `emulator.*`, `mvp.*`) обязательны только в
`--strict`:**

- `wave.desktop_matrix_latest` — полный `desktop-qa/artifacts/latest/report.json`
  (4 сценария, 3 разрешения, no-PS2, память, S5) новее финального EFI/образа;
- `wave.stage2_integrated_boot` — `stage2-qa/artifacts/image.log` нового
  упакованного образа с `[wifi]`, `[net] stack init`, `[web] init rng=ok`,
  `[capture] init`, `[audio]`, `[gui] desktop ready`, S5;
- `mvp.qa_report_md`/`mvp.qa_report_json` — `mvp-qa/artifacts/latest` со всеми
  17 профилями PASS (13 базовых/интеграционных + 4 start-menu/R00a) и без
  `FAIL/BLOCKED`;
- `emulator.workspace_persistence`, `emulator.native_pe_repeat`,
  `emulator.data_disk` — свежие повторы после финальной сборки;
- `wave.nic_standalone_qemu`, `wave.netstack_qemu_http`,
  `wave.audio_isolated_qemu`, `wave.capture_isolated_qemu`,
  `wave.webclient_isolated_qemu` — изолированные доказательства подсистем с
  `newer_than` на исходники. Они не заменяют `mvp-qa` на опубликованном
  образе; после правок исходников такие записи обязаны устаревать.

Последний докодовый статический прогон на срезе дал:
`evidence: PASS total=18 passed=9 required_failed=0 optional_failed=9`
для обычного режима; `--strict` закономерно FAIL. Причины:

- `emulator.workspace_persistence` — `workspace-5.log` старше базового образа,
  нужен новый прогон на финальном образе;
- `emulator.data_disk` — `data-disk/src/lib.rs` изменён после старого selftest;
- `wave.desktop_matrix_latest` — `desktop-qa/artifacts/latest` сейчас указывает
  на частичный recheck 256 MiB, а не на полный 4-сценарный прогон;
- `wave.stage2_integrated_boot` — старый `image.log` не содержит волновых
  инициализаций, нового упакованного образа нет;
- `mvp.qa_report_*` — последний `artifacts/latest` содержит один профиль,
  а не все 17 PASS;
- `wave.audio_isolated_qemu`, `wave.capture_isolated_qemu`,
  `wave.webclient_isolated_qemu` — исходники изменились после изолированных
  прогонов (audio/capture/web-client сообщили об этом прямо в отчётах);
- `wave.nic_standalone_qemu` и `wave.netstack_qemu_http` прошли: их
  изолированные логи свежие относительно соответствующих источников.

Это не ошибка проверщика и не повод удалить `newer_than`: до нового
QEMU-прогона сценарии не считаются свежими для текущего образа. После
обновления манифеста в CODE ONLY evidence-report следует перегенерировать
статическим `check_evidence.py`; полный `--strict` запускается после
финальной сборки.

## 4.6. Регламент release и QA

1. Собрать/упаковать образ, зафиксировать SHA-256 в манифесте упаковки и
   `SHA256SUMS`.
2. Запустить QEMU/QA только на уникальной временной копии с `snapshot=on`,
   уникальными QMP/COM1-сокетами, `-display none`; сохранить логи, JSON,
   PNG и команду.
3. Передать `spec` (в `.wave-mvp/spec/inbox/<owner>.md`) пути, команду,
   SHA-256, маркеры, `newer_than`, среду и ограничения. `spec` обновляет
   `manifest.json`; владелец не подменяет чужие отчёты и не удаляет
   `newer_than` ради PASS.
4. Запустить `check_evidence.py --root . --strict`. Код `0` — обязательное
   условие финального PASS волны; при `1` приложить точный список
   просроченных/отсутствующих записей в отчёт.
5. Для физического ПК — отдельный пакет и отдельная строка отчёта; он не
   смешивается с QEMU-свидетельствами.

Шаблон записки:

```text
Capability IDs: ...
Environment: host | qemu-ovmf | physical; model/firmware/disk policy:
Command:
Artifacts: path, SHA-256, mtime/date
Observed result: exit code, PASS markers, counts, screenshots
Freshness anchor (newer_than):
Limitations / not verified:
Owner:
```

## 4.7. Границы автопроверки

- Проверщик проверяет **наличие и согласованность деклараций**, но не
  доказывает, что лог не сфабрикован и что бинарник действительно исполнял
  указанный код; независимая приёмка остаётся за QA.
- `mtime` — административный признак; при копировании артефактов без
  сохранения времени он может измениться. Для итоговых свидетельств важны
  SHA-256, команда, содержимое отчёта и отсутствие `source_newer`.
- `contains` ищет точные подстроки; при смене формата отчёта QA/`spec`
  обновляют маркер осознанно, а не ослабляют его до пустой строки.
- Проверка не заменяет негативные сценарии: отсутствие NIC/звука/камеры,
  битый PE, обрыв загрузки и повреждённый домашний том должны иметь
  собственные PASS-профили.
