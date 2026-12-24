# `rustos-type` — IBM Plex с русской кириллицей для RustOS

`#![no_std]`-крейт без зависимостей и без выделений памяти: встроенные
4-битные alpha-маски IBM Plex Sans (12/14/16/20 px Regular и SemiBold) и
IBM Plex Mono (12/13 px Regular и SemiBold), целочисленный блендер и lookup
по ASCII + extras. В каждой из 12 гарнитур/кеглей добавлены настоящие
глифы русской кириллицы `А–Я`, `а–я`, `Ё`, `ё`, а также пунктуация
`№`, `«`, `»`, `₽` для русского UI и имён файлов FAT32 LFN.

![Превью, отрисованное реальным растровым блендером](artifacts/cyrillic_preview.png)

## Состав каталога

| Путь | Назначение |
| --- | --- |
| `src/lib.rs` | Публичный API, lookup, измерение, отрисовка, клиппинг, `RgbaCanvas`. |
| `src/font_data.rs` | Сгенерированные таблицы `Face`/`Glyph`/`extras`/4-битных масок. |
| `gen_fonts.py` | Воспроизводимый генератор (Python 3 + Pillow/FreeType). |
| `artifacts/atlases/*.png` | 12 исходных 8-битных alpha-атласов для инспекции/перепаковки. |
| `artifacts/manifest.json` | Метрики, offsets, atlas rects, SHA-256 исходных TTF, отчёт по объёму и dedup. |
| `artifacts/cyrillic_preview.png` | Контактный лист 1024×768, отрисованный `draw_text`/`draw_char`. |
| `examples/cyrillic_preview.rs` | Пример, пишущий кадр через реальный `RgbaCanvas` в raw RGBA. |
| `examples/bench_clipped.rs` | Host-бенчмарк release: `draw_text_clipped` против старого `draw_text` + Canvas-клип на узких dirty-областях. |
| `tools/raw_to_png.py` | Конвертер raw RGBA → PNG только на стандартной библиотеке Python. |
| `make_preview.sh` | Сборка примера и генерация `artifacts/cyrillic_preview.png`. |
| `tests/cyrillic.rs` | Host-тесты алфавита, lookup, измерения/пера, клиппинга, mixed text, legacy-инвариантов. |
| `tests/clipped.rs` | Побайтовое сравнение полного и отсечённого рендера `draw_text_clipped` на всех 12 гарнитурах. |
| `tests/no_alloc.rs` | Тест с считающим `GlobalAlloc`: lookup/measure/draw не выделяют память. |
| `LICENSE-IBM-PLEX.txt` | Происхождение исходных шрифтов и полный текст SIL OFL 1.1. |

## Контракт и совместимость API

Публичный API сохранён; существующие сигнатуры и раскладка структур не
менялись:

* `Face` — 72 байта, `Glyph` — 8 байт (`#[repr(C)]`).
* `glyphs[0]` — пробел; `glyphs[0].advance` по-прежнему равен ширине пробела
  (`SANS_12/14/…`: 3/3/4/5, `MONO_12/13`: 7/8), на него опирается
  `gui/src/layout.rs`.
* `glyphs[0..95]` — печатный ASCII `0x20..=0x7E`; `glyphs[95..]` — элементы
  `extras` в порядке возрастания кодовых точек. Поиск: прямой индекс для
  ASCII, `binary_search` по `extras` для остальных.
* `measure_text`, `draw_text`, `draw_char`, `blit_glyph`, `glyph_coverage`,
  `blend_over`, `scale_alpha`, `Canvas`, `RgbaCanvas`, `FACES`,
  `ASCII_FIRST/LAST/COUNT`, `FALLBACK_GLYPH` — без изменений сигнатур.
* Добавлен `draw_text_clipped`; старые функции и таблицы шрифтов не менялись.
* Добавлены константы `CYRILLIC_LETTERS` (66 букв) и
  `CYRILLIC_PUNCTUATION` (`№«»₽`).
* Неподдерживаемый печатный символ (например, украинская `Ї`, `Є`, `Ґ`
  или emoji) заменяется на `?` (`FALLBACK_GLYPH`), как и раньше.
  Управляющие символы (`char::is_control()`, включая C0, DEL и C1)
  пропускаются и дают нулевой сдвиг. Если таблица повреждена/обрезана,
  `resolve_glyph` безопасно откатывается на `?` или пропускает символ.
* `measure_text`/`draw_text` используют насыщающую арифметику для пера и
  ширины; `blit_glyph` один раз вычисляет клиппированные диапазоны по
  canvas и не переполняется на `i32::MIN/MAX`.
* В гостевом коде нет `f32`/`f64`, нет зависимостей и нет аллокаций.

Legacy-совместимость проверяется хешами: первые `legacy_bytes_4` байт
`Face::data` (ASCII + старые UI-символы + box-drawing) и дескрипторы
(`x_off`, `y_off`, `width`, `height`, `advance`, `offset`) для всех 12
гарнитур совпадают со старым бейком побайтно. Новые кириллические маски
дописываются в конец `data`; если маска пиксельно совпадает со старой
(например, `А`/`A`, `В`/`B`, `Е`/`E`), новый `Glyph` ссылается на тот же
`offset`, метрики при этом остаются своими.

## Покрытие

* Все 12 гарнитур: IBM Plex Sans Regular/SemiBold 12/14/16/20 px и
  IBM Plex Mono Regular/SemiBold 12/13 px.
* 66 букв: `АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ` +
  `абвгдеёжзийклмнопрстуфхцчшщъыьэюя`.
* 4 русских знака: `№`, `«`, `»`, `₽`.
* Старые UI-символы: `· ° × – — • … ← ↑ → ↓ ✓ ❯` (❯ синтезируется).
* Mono дополнительно: 22 пиксельно-точных box-drawing символа.
* Итого: 178 глифов на Sans-гарнитуру (108 старых + 70 новых), 200 на
  Mono (130 + 70), 2224 глифа на 12 гарнитур.

## Происхождение шрифтов и лицензия

Проверены локальные источники:

* `ui-lab/typography/` — только готовые атласы, старый генератор,
  `LICENSE-IBM-PLEX.txt` и `preview.png`; исходных TTF/OTF там нет.
* Системные каталоги шрифтов (`/usr/share/fonts`, `~/.fonts`,
  `/usr/local/share/fonts`): используются только четыре файла IBM Plex из
  Debian-пакета `fonts-ibm-plex 6.1.1-1`:
  `/usr/share/fonts/truetype/ibm-plex/IBMPlexSans-{Regular,SemiBold}.ttf`
  и `IBMPlexMono-{Regular,SemiBold}.ttf`. Другие семейства (DejaVu, Noto,
  Liberation и т.п.) не используются.
* Соседний проект (`../ui-concepts`, `../../work/proto`, дерево
  `windows-rust`): TTF/OTF-файлов IBM Plex не найдено.

IBM Plex © 2017-2018 IBM Corporation, лицензия SIL Open Font License 1.1
с Reserved Font Name `"Plex"`. SHA-256 исходных TTF записаны в
`artifacts/manifest.json` и `LICENSE-IBM-PLEX.txt`; полный текст OFL 1.1
лежит в `LICENSE-IBM-PLEX.txt`. TTF в каталог не копируются — только
производные bitmap-маски. Примечание из `/usr/share/doc/fonts-ibm-plex/copyright`:
для сборки upstream-шрифта из исходников требуется проприетарный FontLab
для hinting, поэтому Debian держит пакет в `contrib`; сама лицензия
шрифтов — свободная OFL-1.1, и готовые TTF разрешено использовать и
встраивать.

## Объём

Старый бейк → новый бейк (встроенные read-only таблицы):

| Таблица | Было | Стало | Прирост |
| --- | ---: | ---: | ---: |
| 4-битные маски | 52 903 B | 81 547 B | +28 644 B |
| Дескрипторы `Glyph` | 11 072 B | 17 792 B | +6 720 B |
| Карты `extras` (`u32`) | 976 B | 4 336 B | +3 360 B |
| `Face` + `FACES` | 960 B | 960 B | 0 |
| **Итого embedded** | **65 911 B (64.4 KiB)** | **104 635 B (102.2 KiB)** | **+38 724 B (+58.7 %)** |

Без дедупликации масок прирост 4-битных данных был бы +37 349 B;
дедупликация 204 новых масок (по 17 на гарнитуру) сэкономила 8 705 B.
Если бы маски остались 8-битными, объём был бы 193 430 B против 112 304 B.
Число глифов выросло с 1384 до 2224 (+840 = 70 символов × 12 гарнитур).

`src/font_data.rs` занимает 559 287 B текста (это исходник, не образ);
`artifacts/manifest.json` — 686 208 B; 12 PNG-атласов — 96 459 B;
`artifacts/cyrillic_preview.png` — 46 245 B.

Добавление `draw_text_clipped` во второй итерации не меняло `font_data.rs`
и PNG-атласы: генератор `gen_fonts.py --check` по-прежнему подтверждает
`104 635 B` встроенных таблиц (4-bit) и `193 430 B` в 8-bit эквиваленте.

## `draw_text_clipped`

Публичная функция с контрактом `draw_text` плюс прямоугольник отсечения:

```rust
pub fn draw_text_clipped<C: Canvas + ?Sized>(
    canvas: &mut C,
    face: &Face,
    x: i32,
    y: i32,
    text: &str,
    color: Rgb,
    alpha: u8,
    clip: (i32, i32, i32, i32), // x, y, width, height в координатах canvas
) -> i32
```

* Возвращаемое значение — та же полная позиция пера после строки
  (`x.saturating_add(measure_text(face, text))`), даже если часть или все
  глифы отсечены. `alpha == 0` не трогает пиксели и возвращает ту же пену.
* Клип — `(x, y, width, height)`; он пересекается с границами canvas.
  Нулевая/отрицательная ширина или высота, полностью внешний
  прямоугольник и экстремальные координаты (`i32::MIN/MAX`) безопасно
  рисуют ничего и возвращают полный сдвиг пера.
* Пиксели внутри клипа совпадают с `draw_text` побайтно, включая
  alpha-масштабирование, перекрытие глифов, кириллицу и fallback `?`.
  Пиксели вне клипа не изменяются.
* Отсечение до декодирования: если строка целиком не пересекает клип по
  вертикали (line box `y..y+line_height`), она пропускается; для каждого
  глифа его ink box (`pen+x_off`, `y+y_off`, `width`, `height`) сравнивается
  с клипом до чтения `face.data`. Глифы вне окна только сдвигают перо и не
  распаковывают 4-битные маски. Внутри пересечения декодируются только
  видимые строки/пиксели.
* Если клип покрывает весь canvas, функция сразу делегирует в `draw_text` —
  накладных расходов на обычный путь нет. Сам `draw_text` и `blit_glyph` не
  изменены.
* Управляющие символы и неподдерживаемые символы (fallback `?`) обрабатываются
  так же, как в `draw_text`; выделений памяти нет.

Интеграция в `gui/src/paint.rs` (координатор подключает сам):

```rust
// clip — dirty/update-прямоугольник в координатах поверхности;
// Canvas::blend_pixel у Painter по-прежнему дополнительно проверяет свой
// собственный widget-clip, поэтому пересечение получается автоматически.
draw_text_clipped(
    self,
    face,
    x,
    y,
    text,
    rgb(color),
    alpha,
    (clip_x, clip_y, clip_w, clip_h),
)
```

## Замеры `draw_text_clipped` (release, host)

Воспроизводимая команда:

```sh
cd type
cargo run --release --example bench_clipped
```

Методика: строка 87 символов (`SANS_16`, ширина 690 px, Latin + русская
кириллица + `№«»₽`), canvas `1024×64`, перо `(16,14)`. «old» — обычный
`draw_text` в `Canvas`, который сам отбрасывает пиксели вне dirty-окна
(как текущий `Painter`); «new» — `draw_text_clipped` с тем же окном.
20 000 итераций × 5 замеров, медиана (минимум в скобках), реальный запуск
на этой машине:

| Сценарий | Клип `(x,y,w,h)` | old `draw_text` | new `draw_text_clipped` | Ускорение |
| --- | --- | ---: | ---: | ---: |
| весь canvas | `(0,0,1024,64)` | 12 988 нс (12 968) | 13 062 нс (12 996) | 0.99× (шум) |
| широкая полоса | `(16,14,200,24)` | 8 591 нс (8 559) | 4 500 нс (4 491) | 1.91× |
| узкая dirty-область | `(306,14,120,24)` | 7 795 нс (7 756) | 2 776 нс (2 735) | 2.81× |
| строка ячейки | `(306,14,64,22)` | 8 048 нс (7 377) | 2 113 нс (2 066) | 3.81× |
| несколько глифов | `(306,14,32,20)` | 7 496 нс (7 020) | 1 372 нс (1 320) | 5.46× |
| один глиф | `(306,14,16,20)` | 6 835 нс (6 807) | 984 нс (976) | 6.95× |
| хвост строки | `(658,14,40,22)` | 6 813 нс (6 807) | 1 302 нс (1 295) | 5.23× |
| вне canvas | `(-200,-200,50,50)` | 1 519 нс (1 516) | 438 нс (437) | 3.47× |

Числа зависят от CPU/компилятора; важна воспроизводимая команда и
сохранение полного побайтового равенства, а не абсолютные наносекунды.
На полном canvas `draw_text_clipped` уходит в `draw_text` (измеренное
отношение колеблется вокруг 1.00× в пределах шума), то есть обычный путь не
ухудшен.

## Генератор и воспроизводимость

Требования: Python 3 + Pillow (проверено на Pillow 13.0.0 / FreeType
2.14.3) и четыре TTF IBM Plex. Генератор использует только stdlib и
Pillow. По умолчанию читает `/usr/share/fonts/truetype/ibm-plex`,
каталог можно переопределить через `--font-dir`.

```sh
cd type
python3 gen_fonts.py              # перезаписать src/font_data.rs и artifacts/
python3 gen_fonts.py --check      # проверить побайтное совпадение, ничего не писать
python3 gen_fonts.py --font-dir /path/to/ibm-plex
```

Генератор падает с ошибкой, если требуемого символа нет в шрифте
(сравнение маски с `.notdef`), и пишет в `artifacts/manifest.json` SHA-256
исходных TTF. Детерминизм проверен: два последовательных запуска и
`--check` дают побайтно одинаковые `src/font_data.rs`, `manifest.json` и
все 12 PNG.

## Превью реальным растеризатором

```sh
cd type
sh make_preview.sh
```

Скрипт собирает `examples/cyrillic_preview.rs` в release, рисует кадр
1024×768 через `draw_text`/`draw_char`/`measure_text`/`RgbaCanvas` в
временный raw RGBA и конвертирует его в `artifacts/cyrillic_preview.png`
через `tools/raw_to_png.py` (stdlib Python, без Pillow). На превью видны
весь алфавит, mixed Latin/Cyrillic, имена FAT32, Mono box-drawing,
fallback `?` для непокрытых букв и сводка объёма.

## Проверки

Выполнены в этом каталоге:

```sh
python3 gen_fonts.py --check
cargo test --all-targets
cargo test --all-targets --release
cargo clippy --all-targets -- -D warnings
cargo build --release --target x86_64-unknown-uefi
sh make_preview.sh
cargo run --release --example bench_clipped

# проверка отсутствия float/SIMD-регистров в UEFI-объекте
cargo rustc --release --target x86_64-unknown-uefi -- --emit=obj
objdump -d target/x86_64-unknown-uefi/release/deps/rustos_type-*.o \
  | grep -Ei 'xmm|ymm|zmm' || true
```

Результаты:

* `cargo test --all-targets` и `--release`: 12 тестов прошли (3 в
  `tests/clipped.rs`, 8 в `tests/cyrillic.rs`, 1 в `tests/no_alloc.rs`).
  `tests/clipped.rs` на всех 12 гарнитурах сравнивает буферы побайтно:
  `draw_text_clipped` против полного `draw_text`, замаскированного клипом
  (внутри клипа — точное совпадение, снаружи — фон), для Cyrillic-строки,
  всего алфавита, обоих значений alpha, отрицательных перьев, краёв
  canvas, пустых/отрицательных/внешних/экстремальных клипов; проверяет
  равенство возвращаемого пера, отсутствие вызовов `blend_pixel` вне
  клипа и работу через `&mut dyn Canvas`. Остальные тесты покрывают
  алфавит/fallback, измерение/перо, legacy-хеши и отсутствие аллокаций.
* `cargo clippy --all-targets -- -D warnings`: без предупреждений.
* `cargo build --release --target x86_64-unknown-uefi`: успешно; в
  disassembly release-объекта `x86_64-unknown-uefi` нет XMM/YMM/ZMM и
  float-инструкций.
* `python3 gen_fonts.py --check`: `12 faces, 2224 glyphs, 104635 B
  embedded (4-bit), 193430 B if 8-bit`.

## Интеграция и границы работы

`gui/Cargo.toml` уже зависит от `rustos-type = { path = "../type" }`;
изменения подхватываются при следующей сборке GUI/ядра без правок GUI или
клавиатуры. Существующие публичные типы и функции не менялись, поэтому существующий
код (`glyphs[0].advance`, `measure_text`, `draw_text`, `Canvas`) должен
собираться без изменений.

Для подключения оптимизации в `gui/src/paint.rs` нужно вызывать
`draw_text_clipped` с dirty/clip-прямоугольником в координатах canvas
(см. пример выше); существующий `Canvas for Painter` менять не требуется.

В рамках этой задачи GUI, клавиатура, QEMU-загрузка и прошивка не
запускались и не изменялись — проверены host-тесты (включая побайтовое
сравнение клиппинга), release-бенчмарк, UEFI-сборка, дизассемблер
объектного файла и растровое превью. Непокрытые символы
(кроме русского алфавита и `№«»₽`) намеренно уходят в `?`; при
необходимости расширения списка достаточно добавить символы в
`CYRILLIC_EXTRA_CHARS`/`RUSSIAN_PUNCTUATION` в `gen_fonts.py`,
перегенерировать таблицы и обновить тесты.
