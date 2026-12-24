# Каталог отчётов проверки свидетельств

Здесь `docs/os-spec/tools/check_evidence.py` создаёт:

- `evidence-report.json` — полный машинно-читаемый отчёт;
- `evidence-report.md` — читаемая сводка для release/QA.

Оба файла являются **производными** и перезаписываются при каждом запуске
проверщика. Исходные логи/скриншоты/образы остаются в своих каталогах
(`desktop-qa/`, `stage2-qa/`, `mvp-qa/`, `kernel-v3/artifacts/` и т.д.);
этот каталог их не дублирует и не изменяет.

Запуск:

```sh
python3 docs/os-spec/tools/check_evidence.py --root .
python3 docs/os-spec/tools/check_evidence.py --root . --strict
```

Актуальный результат и причины `SOURCE_NEWER`/`MISSING` смотрите в
`evidence-report.md`. `spec` не удаляет чужие артефакты и не подменяет
проваленную запись «зелёной» без нового прогона.
