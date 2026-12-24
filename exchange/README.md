# rustos-exchange

`no_std`-хранилище для обмена файлами между хостом и RustOS, без внешних
зависимостей и без аллокатора. Оно не входит в `home-fs` и не меняет формат
`home.img`: для обмена используется отдельный диск `exchange.img` размером
32 MiB с сигнатурой `RUSTXFER`.

## Публичный API

```rust
pub const SECTOR_SIZE: usize = 512;
pub const EXCHANGE_SECTORS: u64 = 65_536;
pub const CLUSTER_SIZE: usize = 4096;
pub const DATA_CLUSTERS: usize = 8_064;
pub const MAX_OBJECTS: usize = 128;
pub const MAX_NAME_BYTES: usize = 96;
pub const ROOT: u16 = 0;
pub const DOWNLOADS: u16 = 1;
pub const SHARED: u16 = 2;

pub trait BlockDevice {
    fn capacity_sectors(&self) -> u64;
    fn read_sector(&mut self, lba: u64, out: &mut [u8; 512]) -> Result<(), Error>;
    fn write_sector(&mut self, lba: u64, data: &[u8; 512]) -> Result<(), Error>;
    fn flush(&mut self) -> Result<(), Error>;
}

pub struct Store { /* фиксированные metadata, без heap */ }
pub struct Entry<'a> { pub id: u16, pub parent: u16, pub name: &'a str, pub dir: bool, pub size: u32 }

impl Store {
    pub const fn new() -> Self;
    pub fn mount<D: BlockDevice>(&mut self, disk: &mut D) -> Result<MountState, Error>;
    pub fn commit<D: BlockDevice>(&mut self, disk: &mut D) -> Result<(), Error>;
    pub fn lookup(&self, parent: u16, name: &str) -> Option<u16>;
    pub fn entry(&self, id: u16) -> Option<Entry<'_>>;
    pub fn children(&self, parent: u16) -> impl Iterator<Item = Entry<'_>>;
    pub fn mkdir(&mut self, parent: u16, name: &str) -> Result<u16, Error>;
    pub fn create_file(&mut self, parent: u16, name: &str) -> Result<u16, Error>;
    pub fn append<D: BlockDevice>(&mut self, disk: &mut D, id: u16, bytes: &[u8]) -> Result<(), Error>;
    pub fn read_at<D: BlockDevice>(&self, disk: &mut D, id: u16, offset: u32, out: &mut [u8]) -> Result<usize, Error>;
    pub fn remove(&mut self, id: u16) -> Result<(), Error>;
    pub fn truncate_file(&mut self, id: u16) -> Result<(), Error>;
    pub fn stage_file(&mut self, name: &str) -> Result<u16, Error>;
    pub fn publish_file(&mut self, id: u16, parent: u16) -> Result<(), Error>;
    pub fn discard_staged(&mut self, id: u16) -> Result<(), Error>;
    // ...
}

pub fn sha256(data: &[u8]) -> [u8; 32];
// Sha256::new().update(chunk) / .finalize() — потоковый SHA-256
pub fn import_share<D: BlockDevice, S: BlockDevice>(
    store: &mut Store, disk: &mut D, share: &mut S,
) -> Result<ImportReport, Error>;
```

Имена — точные UTF-8-строки длиной до 96 байт; пробелы, кириллица и emoji
разрешены, сравнение регистрозависимое. Запрещены пустые имена, `.`, `..`,
`/`, `\` и NUL. `Entry::dir` отличает каталог от файла, `size` — `u32`.

`Store::append`/`read_at` работают с файлами любого размера в пределах
свободного места и читают/пишут только затронутые 512-байтные сектора.
Смещение `read_at` равно `size` или больше него возвращает `Ok(0)` (EOF).
`Store` сам не делает `commit`: изменения metadata становятся видимыми на
диске только после `commit`, а данные файлов пишутся в свободные кластеры
сразу. Это позволяет браузерной загрузке держать частичный файл в staging
(`stage_file`), писать его частями и публиковать (`publish_file`) только
после успешного `finish`; `discard_staged` освобождает кластеры.

## Формат образа

- LBA 0: сигнатура `RUSTXFER` (никогда не изменяется драйвером exchange);
- LBA 512..575 и LBA 576..639: две чередующиеся копии metadata по 32 KiB
  (заголовок 512 байт + 31 сектор payload);
- LBA 1024..65535: 8064 кластера данных по 4 KiB.

Заголовок содержит magic, версию 1, номер поколения, размеры раскладки,
CRC32 payload и CRC32 собственных полей. Metadata payload — таблица FAT
на 8065 двухбайтных записей и 128 записей объектов (112 байт каждая) плюс
нулевой padding. Размер файла, CRC32 и первая цепочка кластеров входят в
запись файла. Свободные кластеры помечены нулём, конец цепочки — `0xffff`.

`commit` пишет сначала payload в неактивный слот, вызывает `flush`, затем
публикует заголовок нового поколения отдельной записью и снова вызывает
`flush`. Поэтому незавершённая первая запись оставляет пустой диск в
состоянии `Fresh`, а при наличии предыдущего поколения оно остаётся
валидным. `mount` проверяет magic/version/CRC/структуру, выбирает старшую
валидную копию; пустой регион не переформатируется, повреждённая ненулевая
metadata возвращает ошибку без записи. `import_share`, если все файлы уже
были импортированы с теми же SHA-256, ничего не переписывает.

## Пакет хоста `RUSHARE1`

`vm/exchange.sh` собирает read-only raw-образ из явной входящей папки
(по умолчанию только `vm/share/inbox/`, не домашний каталог хоста). Сектор 0 —
заголовок с CRC32; далее manifest из записей `path_len:u16, kind:u8,
flags:u8, size:u64, data_lba:u32, sha256:[u8;32], path[path_len]`, пути
отсортированы по UTF-8 байтам. Данные файлов идут подряд после manifest.
Упаковщик не следует по symlink и отклоняет специальные файлы; импорт
проверяет границы, пути, порядок, CRC manifest и SHA-256 каждого файла.

`import_share` импортирует только в `Shared/`, конфликт имени с другим
содержимым — ошибка `NameConflict` без перезаписи. При любой ошибке
(нехватка места, hash mismatch, I/O) `Store` перечитывается из последнего
успешного поколения; уже сохранённые файлы не теряются. Повторный импорт
того же пакета проверяет хэши и пропускает файлы как `skipped_files`.

## Проверка в host-среде

```sh
cargo test --manifest-path exchange/Cargo.toml
cargo clippy --manifest-path exchange/Cargo.toml --all-targets -- -D warnings

# проверить/импортировать готовый host-pack и повторно открыть exchange.img
cargo run --manifest-path exchange/Cargo.toml --example share_check -- \
    /tmp/inbox.img --import /tmp/exchange.img

# посмотреть дерево, посчитать SHA-256 частями с seek/EOF или извлечь файл
cargo run --manifest-path exchange/Cargo.toml --example exchange_inspect -- \
    /tmp/exchange.img list
cargo run --manifest-path exchange/Cargo.toml --example exchange_inspect -- \
    /tmp/exchange.img sha256 'Shared/image.bin'
cargo run --manifest-path exchange/Cargo.toml --example exchange_inspect -- \
    /tmp/exchange.img extract 'Shared/image.bin' /tmp/image.out
```

На момент последней пройденной host-проверки: 15 тестов (`3 hash + 4 share +
8 store`), включая файл 170 КиБ, неполные чтения и смещения, EOF, переполнение
диска с освобождением места, сбой записи metadata и повторный импорт без
изменения поколения; clippy без предупреждений. Сквозной QEMU-сценарий
`vm/share/exchange_e2e.py` (импорт больших TXT/BIN/EXE, SHA-256, перезагрузка,
браузерная загрузка, сбой `home.img`) подготовлен, но его финальный прогон
относится к отдельной фазе сборки/тестирования; более ранний сокращённый
QEMU-прогон подтвердил монтирование, импорт и идемпотентный перезапуск до
добавления последних изменений.
