# rustos-browser

Встраиваемый браузер и менеджер загрузок RustOS: `no_std`, без сторонних
зависимостей в основном режиме, без heap/аллокатора и с фиксированными
буферами. Состояние, HTML-парсер, раскладка, отрисовка и менеджер загрузок
живут в этом крейте; окно оболочки подключает `gui/src/browser.rs`.

Крейт не подменяет браузер хоста и не содержит заранее загруженных страниц:
страница появляется только из ответа `rustos-web-client`, который передаёт
события через `BrowserDriver`/`DriverSink`. В гостевой интеграции
`BrowserDriverCore` находится в `kernel-v3/src/web_client.rs`, а загрузки
пишутся в `Downloads` через `ExchangeService` и отдельный `exchange.img`
(`RUSTXFER`).

## Публичный API

```rust
pub struct Browser { /* bounded state; const fn new() */ }
impl Browser {
    pub const fn new() -> Self;
    pub fn navigate(&mut self, url: &str) -> bool;
    pub fn set_url(&mut self, url: &str) -> bool;
    pub fn focus_address(&mut self) -> bool;
    pub fn reload(&mut self) -> bool;
    pub fn back(&mut self) -> bool;
    pub fn forward(&mut self) -> bool;
    pub fn cancel(&mut self) -> bool;
    pub fn handle_key(&mut self, key: BrowserKey, shift: bool, ctrl: bool, bounds: Rect) -> bool;
    pub fn handle_click(&mut self, bounds: Rect, x: i32, y: i32) -> bool;
    pub fn handle_wheel(&mut self, wheel: i8, bounds: Rect) -> bool;
    pub fn poll(&mut self, driver: &mut dyn BrowserDriver) -> bool;
    pub fn paint(&self, surface: &mut Surface<'_>, bounds: Rect, dirty: Rect);
    pub fn page_viewport(&self, bounds: Rect) -> PageViewport;
    pub fn layout(&self, bounds: Rect) -> BrowserLayout;
    pub fn status_line(&self) -> Text<MAX_STATUS_BYTES>;
    pub fn downloads(&self) -> &[DownloadInfo];
    pub fn active_download(&self) -> Option<&DownloadInfo>;
    pub fn take_open_in_files(&mut self) -> Option<OpenInFiles>;
    pub fn activate_link(&mut self, index: usize) -> bool;
    pub fn download_current(&mut self) -> bool;
    pub fn download_url(&mut self, input: &str) -> bool;
    pub fn open_download_in_files(&mut self, index: usize) -> bool;
    pub fn cancel_download(&mut self, index: usize) -> bool;
    pub fn toggle_downloads(&mut self) -> bool;
    pub fn downloads_panel_rect(&self, bounds: Rect) -> Rect;
    pub fn download_row_rect(&self, bounds: Rect, index: usize) -> Rect;
    pub fn download_action_rect(&self, bounds: Rect, index: usize) -> Rect;
    pub fn retry_button_rect(&self, bounds: Rect) -> Rect;
    // read-only accessors state, error_kind/detail, title, page_text,
    // page_truncated, link_*, history_*, response_status, content_length,
    // current_url/address, scroll_top_row, page_text_received
}
```

Типы/константы: `LoadState`, `BrowserErrorKind`, `DownloadState`,
`DownloadInfo`, `BrowserKey`, `FetchKind`, `FetchCommand`, `BrowserCommand`,
`BrowserDriver`, `DriverSink`, `DriverError`, `OpenInFiles`, `Text<N>`,
`BrowserLayout`, `PageViewport`, `MAX_*`.

### Контракт драйвера

```rust
pub trait BrowserDriver {
    fn begin(&mut self, request: &FetchCommand) -> Result<(), DriverError>;
    fn cancel(&mut self, id: u32);
    fn poll(&mut self, sink: &mut dyn DriverSink) -> bool;
}
```

`FetchCommand { id, kind: Navigate|Download, url (без #fragment), suggested_name }`.
`DriverSink`: `on_headers`, `on_chunk` (только Navigate), `on_finished`,
`on_failed`, `on_download_progress`, `on_download_finished`.
Для `Download` драйвер обязан стримить тело через
`rustos-web-client::DownloadSink` поверх `Downloads` (exchange):
частичный файл остаётся staged, при cancel/ошибке вызывается `abort`, и
только успешный `finish` публикует файл и возвращает фактические имя, путь и
размер. `Navigate` использует `WebClient::start_get_owned` (или
`start_get`) и `HttpExchange::poll` без блокировок; HTTP 4xx/5xx не должен
коммититься как загрузка.

В ядре это реализовано в `kernel-v3/src/web_client.rs`:
`BrowserDriverCore`/`KernelBrowserDriver`, `TrackedDownloadSink` (отклоняет
не-2xx до создания staging-файла), `ExchangeDownloads`/`kernel_downloads`.
После успешного `download saved` браузер формирует `OpenInFiles { file, path }`;
оболочка открывает `WindowKind::Exchange` на `Downloads` и выделяет файл
через `ExchangeService::show_downloads`.

## GUI-адаптер

`gui/src/browser.rs` — тонкая обёртка для shell-ui:

```rust
pub struct Browser { /* core: rustos_browser::Browser */ }
impl Browser {
    pub const fn new() -> Self;
    pub fn core(&self) -> &rustos_browser::Browser;
    pub fn core_mut(&mut self) -> &mut rustos_browser::Browser;
    pub fn bounds(client: Rect) -> Rect;
    pub fn paint(&self, surface: &mut Surface<'_>, client: Rect, dirty: Rect);
    pub fn handle_key(&mut self, key: Key, shift: bool, ctrl: bool, client: Rect) -> bool;
    pub fn handle_click(&mut self, point: Point, client: Rect) -> bool;
    pub fn handle_wheel(&mut self, wheel: i8, client: Rect) -> bool;
    pub fn poll(&mut self, driver: &mut dyn BrowserDriver) -> bool;
    pub fn layout(&self, client: Rect) -> BrowserLayout;
    pub fn take_open_in_files(&mut self) -> Option<OpenInFiles>;
    pub fn status_line(&self) -> Text<MAX_STATUS_BYTES>;
    pub fn navigate(&mut self, url: &str) -> bool;
    pub fn focus_address(&mut self) -> bool;
    pub fn cancel(&mut self) -> bool;
    pub fn open_download_in_files(&mut self, index: usize) -> bool;
}
```

Shell-ui маршрутизирует `WindowKind::Browser`: поле `Ui.browser`, клики,
колесо, клавиши и отрисовку `ui.browser.paint(surface, client, dirty)`.
Release вызывает `poll_browser` в каждом кадре после `net_stack::poll()`,
повреждает client rect при изменении состояния и обрабатывает
`take_open_in_files()`. Геометрия детерминирована: тулбар 44 px, футер
22 px, моноширинный текст 8×20 px, поле страницы с отступами 14/10 px и
скроллбаром 6 px; панель загрузок якорится в правом нижнем углу content.

## Управление

* Тулбар: `<`, `>`, `Reload`/`Stop`, адресная строка, `Go`, `Get`
  (скачать текущий URL), `List` (менеджер загрузок).
* Адресная строка: `Ctrl+L` или клик фокусирует/выделяет URL; ASCII-ввод,
  Backspace/Delete/Left/Right/Home/End, `Enter` — перейти, `Escape` —
  вернуть текущий URL. Ввод не-ASCII с клавиатуры не поддерживается.
* Страница: `Up/Down`, `PageUp/PageDown`, `Home/End`, колесо — 3 строки;
  `Left/Backspace` — назад, `Right` — вперёд, `Ctrl+R` — обновить,
  `Ctrl+D` — скачать текущий URL, `Escape` — отменить загрузку/закрыть панель.
* Ссылки: `<a href>` кликабельны, относительные URL разрешаются от текущего
  адреса; `<a download>` запускает загрузку. `#fragment` обновляет URL и
  прокручивает в начало (разбор якорей `id/name` не реализован).
* Ошибки: `InvalidUrl`, `UnsupportedScheme`, `UrlTooLong`, `Dns`, `Connect`,
  `Timeout`, `Tls`, `HttpStatus(NNN)`, `TooLarge`, `Storage`, `Network`,
  `Cancelled`, `Other`; в статусе сохраняется причина от драйвера, а не
  общая заглушка.

## Надёжность и производительность

* HTML-парсер потоковый: корректно режет теги, entities и UTF-8 между
  чанками; невалидные байты становятся `?`. При достижении
  `MAX_PAGE_TEXT_BYTES` (24 KiB) много­байтовый символ не оставляется
  половинчатым: `page_text()` всегда валидный UTF-8, `page_truncated()`
  сообщает об усечении. Произвольные двоичные данные не паникуют.
* `<noscript>` разбирается как обычное содержимое, поскольку JavaScript у
  нас не исполняется; скрываются только `script`, `style`, `svg`,
  `template`. Соседние `<a>` без пробела в HTML разделяются одним
  пробелом, а блочные элементы/заголовки — переносами, поэтому ссылки и
  заголовки не склеиваются.
* Bitmap-шрифты покрывают printable ASCII, русскую кириллицу и небольшой
  набор пунктуации. Неподдерживаемый непрерывный run других письменностей
  (грузинский, арабский, CJK и т.п.) сворачивается в один читаемый маркер
  `[other script]`, а не в цепочку `??????`; Latin/русский текст рядом
  сохраняется (диакритика Latin-1 сводится к ASCII-буквам, например
  `café` → `cafe`). Частые отсутствующие в шрифте символы заменяются ASCII:
  `©` → `(c)`, `®` → `(R)`, `™` → `(TM)`, фигурные кавычки → `'`/`"`.
* `Browser::paint` клипует по `bounds ∩ dirty ∩ surface`; маленький dirty
  (каретка/одна строка) перерисовывает только пересекаемые визуальные строки
  и не сканирует весь текст. Результаты `total_rows/top_byte` кешируются
  (`Cell<PaintCache>`) для `&self` `paint`/`page_viewport`; кеш сбрасывается
  при изменении текста/страницы/скролла. Большая страница ограничена 24 KiB
  видимого текста; длинные строки переносятся без разрыва UTF-8.
* Менеджер загрузок хранит максимум 6 записей. При вытеснении активной
  записи драйверу отправляется `Cancel`, чтобы не оставить staging-файл без
  UI-записи. Очередь команд — 16 слотов.
* `url::normalize` понимает `http/https`, схему без неё, относительные
  ссылки, `#fragment`, `host:port` и числовые IPv4; некорректный порт
  отклоняется локально как `InvalidUrl`.

## Ограничения HTML/CSS/JS

Парсер рассчитан на простые страницы и честно показывает текст:

* Поддерживаются `title`, `h1..h6`, абзацы/блоки, `ul/ol/li`, таблицы,
  `pre`, `br`, `hr`, `blockquote`, inline-текст, `a[href]`,
  `a[download]`, `img[alt]` как `[alt]`, основные HTML entities и
  числовые ссылки; пропускаются комментарии и `script/style/svg/template`,
  а `noscript` отображается. Базовое оформление: h1/h2/h3 рисуются
  крупнее и жирнее (SANS SemiBold 20/16/14 px; h4–h6 — Mono SemiBold),
  абзацы получают отступ в два пробела, `ul` — маркер `- `,
  `ol` — нумерацию `1. `, `blockquote` — префикс `> `, `br` — перенос
  строки, `hr` — горизонтальную линейку (в `page_text()` маркер из
  дефисов), `img[alt]` — `[alt]`, строки `<tr>` разделяются переносом,
  ячейки — пробелом. `pre` сохраняет пробелы и переводы строк.
* **CSS не применяется** (нет каскада, цветов, layout-движков, медиа-запросов).
* **JavaScript не выполняется**; SPA, динамические страницы, cookies/session,
  формы, POST, авторизация, WebSocket и загрузка подресурсов не поддержаны.
  Картинки не декодируются, фреймы/iframe и вкладки отсутствуют.
* Для неподдерживаемых письменностей остаётся только маркер
  `[other script]` без транслитерации и определения конкретного языка.
  Жирный inline (`b/strong`) и наклонный (`i/em`) текст не выделяются;
  пропорциональные заголовки рисуются поверх общей фиксированной сетки
  переносов/хит-теста, поэтому координаты клика в заголовке приблизительны.
* Поиск по странице, автодополнение URL, закладки и история между запусками
  не реализованы; список загрузок после перезапуска пуст, но файлы остаются в
  `Downloads` на `exchange.img`, а повторная загрузка получает
  collision-safe имя.
* Встроенные лимиты: URL 256 B, видимый текст 24 KiB, 48 ссылок, 4 KiB пул
  URL ссылок, 12 записей истории, 6 загрузок, имя ≤96 B, путь ≤192 B.
  Слишком длинные страницы/списки усекаются с флагом `page truncated`.
* Не-ASCII имена файлов из URL сейчас консервативно заменяются на `_` в
  sanitized download name; не-ASCII ввод адреса с клавиатуры недоступен.
  IPv6, TLS-исключения и произвольные сертификаты не поддержаны;
  `rustos-web-client` проверяет WebPKI.
* Навигация на бинарный ресурс не является просмотрщиком файлов: байты
  проходят через текстовый HTML subset и ограничиваются буфером страницы;
  для сохранения точных байтов используйте `Ctrl+D`/download-ссылку.

## Проверка

Команды воспроизводимы из корня `outputs/rustos` (в фазе CODE ONLY не
запускались после последних правок — это следующий шаг приёмки):

```sh
# Unit + state machine + pixel/clipping тесты
cargo test --manifest-path browser/Cargo.toml

# Реальный локальный HTTP через rustos-web-client (без хостового браузера)
cargo test --manifest-path browser/Cargo.toml --test http_integration

# Опциональный owned-driver WebClientDriver
cargo test --manifest-path browser/Cargo.toml --features web-client --test http_integration

# Интеграция с оболочкой (routing Browser, paint, клики/клавиши)
cargo test --manifest-path gui/Cargo.toml

# UEFI no_std сборка библиотеки браузера
cargo build --manifest-path browser/Cargo.toml --lib --target x86_64-unknown-uefi --release
```

Для `--features web-client` на UEFI нужен custom getrandom backend; в
`kernel-v3/.cargo/config.toml` уже есть
`rustflags = ['--cfg', 'getrandom_backend="custom"']`, а символ
`__getrandom_v03_custom` предоставляет `kernel-v3/src/web_client.rs`.
Сборка release-ядра:

```sh
cd kernel-v3
cargo build --release --target x86_64-unknown-uefi --features uefi,gui
cd ..
```

Изолированный живой сценарий (свой временный каталог, свои образы
`boot.img`/`exchange.img` 32 MiB, собственный локальный HTTP-сервер на
127.0.0.1, QEMU q35 + OVMF, `snapshot=on`, `-display none`, e1000+user NAT):

```sh
python3 browser/tools/qemu_live.py \
  --kernel kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi \
  --workdir "$(mktemp -d)"
```

Сценарий проверяет: Start→Browser, реальную навигацию page.html/page2/Back/
Forward/Reload, загрузку `file.bin` размером 131072+37 байт, HTTP 404 без
создания файла, точные байты в `exchange.img`, повторную загрузку после
второго boot (collision-safe имя) и программный PPM-снимок. Он не запускает
общие `kernel-v3/run*`, `gui/run*`, `stage*-qa` и не меняет сеть хоста.

### Статус проверок на момент CODE ONLY

Новый слой HTML (noscript, разделение ссылок/блоков, ASCII-маркер
неподдерживаемых письменностей, заголовки/списки/таблицы/цитаты/линейки)
добавлен вместе с host-тестами в `browser/src/html.rs` и
`browser/tests/browser.rs`; в режиме CODE ONLY они ещё не запускались.
Команды ниже нужно выполнить в последовательной фазе сборки после
остановки остальных чатов.

До последних правок (PaintCache, вытеснение загрузок, валидация порта,
увеличенные тестовые payload и UTF-8/binary тесты) фактически проходили:
`cargo test --manifest-path browser/Cargo.toml` — 12 unit + 4 integration +
1 HTTP; `--features web-client --test http_integration` — 2 теста;
`cargo test --manifest-path gui/Cargo.toml` — 129 unit + 3 desktop + 6
workspace; `cargo build --manifest-path browser/Cargo.toml --lib --target
x86_64-unknown-uefi --release` — успешно. В изолированной temp-копии с
ручной обвязкой ядра ранее собирался `rustos-kernel-v3.efi`; QEMU-запуск
дошёл до `[gui] desktop ready`, `[exchange] mounted RUSTXFER`,
`[browser] open`, но первая попытка навигации потеряла часть введённого
URL, предположительно из-за слишком быстрой QMP-печати (PS/2 буфер под TCG); скрипт
`qemu_live.py` обновлён с задержками и ожидает повторного прогона в
следующей фазе. После CODE ONLY нужен полный повторный прогон тестов,
UEFI release и живого сценария.
