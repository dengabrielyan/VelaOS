# rustos-data-disk — драйвер выделенного диска RustOS

Самостоятельный `no_std`-пакет `rustos-data-disk` для современного
PCI-устройства `virtio-blk-pci,disable-legacy=on` (modern device ID `0x1042`).
Основной `DataDisk` обслуживает выделенный диск RustOS размером ровно **8 MiB**
(`16384 × 512` байт) с сигнатурой `RUSTHOME` в первых 8 байтах LBA 0.
Для дополнительных выделенных образов (exchange, read-only host-pack)
добавлен общий `probe_tagged`/`RawDisk`; он ищет modern virtio-blk по
сигнатуре в LBA 0 и диапазону ёмкости и пропускает PCI-адреса, уже занятые
другим диском через общий claim-регистр. `probe` для `RUSTHOME` использует
тот же механизм. Для любого распознанного диска LBA 0 остаётся неизменяемым
маркером; устройство с `VIRTIO_BLK_F_RO` (`RUSHARE1`) отклоняет любую
запись ещё до постановки запроса (`Error::ReadOnly`).
Внешних crates нет; единственная зависимость — локальный
`rustos-virtio-input` из `../virtio-input`, у которого реэкспортируется общий
`MmioMapper`.

Драйвер работает **только polling**: не использует MSI-X, не устанавливает
обработчик прерываний и выставляет `PCI_COMMAND_INTX_DISABLE`. LBA 0 можно
читать, но нельзя записать ни при каких условиях. Сектора начиная с LBA 1
предназначены для файловой системы.

## Публичный API

```rust
pub use rustos_virtio_input::MmioMapper;

#[repr(C, align(4096))]
pub struct Dma;

impl Dma {
    pub const fn new() -> Self;
}

pub struct DataDisk;

pub struct RawDisk;

pub fn probe(
    mapper: &impl MmioMapper,
    dma: &'static mut Dma,
) -> Result<Option<DataDisk>, Error>;

impl DataDisk {
    pub fn read(&mut self, lba: u64, dst: &mut [u8]) -> Result<(), Error>;
    pub fn write(&mut self, lba: u64, src: &[u8]) -> Result<(), Error>;
    pub fn flush(&mut self) -> Result<(), Error>;
    pub fn capacity(&self) -> u64; // в 512-байтных секторах, всегда 16384
}

pub fn probe_tagged(
    mapper: &impl MmioMapper,
    dma: &'static mut Dma,
    magic: [u8; 8],
    min_sectors: u64,
    max_sectors: u64,
) -> Result<Option<RawDisk>, Error>;

impl RawDisk {
    pub fn read(&mut self, lba: u64, dst: &mut [u8]) -> Result<(), Error>;
    pub fn write(&mut self, lba: u64, src: &[u8]) -> Result<(), Error>;
    pub fn flush(&mut self) -> Result<(), Error>;
    pub fn capacity(&self) -> u64;
}
```

`Error` реализует `Debug`, `Display`, `Copy`, `Clone`, `PartialEq`, `Eq`;
варианты `WriteToReservedSector` (LBA 0) и `ReadOnly` (диск с
`VIRTIO_BLK_F_RO`) срабатывают до отправки запроса. `RawDisk::write` также
не разрешает LBA 0: маркер `RUSTXFER`/`RUSHARE1`, как и `RUSTHOME`, остаётся
неизменным. `probe_tagged` сам не пишет сектора: перед сбросом/настройкой он
захватывает PCI-адрес claim-guard, поэтому параллельный/повторный probe не
трогает чужой virtqueue или PCI command; при ошибке Driver сбрасывается до
освобождения claim. `Drop` `RawDisk`/`DataDisk` освобождает claim после
восстановления устройства.

### Контракт методов

- `Dma::new()` — `const`, создаёт нулевой DMA-буфер. `align_of::<Dma>() == 4096`;
  размер с учётом выравнивания — 8192 байта, из них используются очереди
  virtqueue, заголовок/статус запроса и один 512-байтный bounce-сектор.
  Экземпляр должен лежать в стабильной identity-mapped памяти (обычно
  `static`). Виртуальный адрес обязан совпадать с физическим: драйвер
  программирует device DMA именно этим адресом. Владение буфером закрепляется
  сигнатурой `&'static mut Dma`; до уничтожения `DataDisk` буфер нельзя
  использовать для других DMA-устройств.
- `probe(...)` сканирует все PCI bus/device/function и рассматривает только
  vendor `0x1AF4`, modern device ID `0x1042`. Для каждого кандидата:
  1. разбирает и валидирует modern capabilities (`common`, `notify`, `device`);
  2. отображает их через переданный `MmioMapper`;
  3. временно включает memory space + bus mastering + INTx disable, сохраняя
     исходный PCI command;
  4. сбрасывает устройство, согласует `VIRTIO_F_VERSION_1` и (для writable
     диска) `VIRTIO_BLK_F_FLUSH`, поднимает polling queue 0;
  5. стабильно читает `capacity` и принимает только `16384` сектора;
  6. читает LBA 0 через очередь и принимает только `b"RUSTHOME"` в `0..8`.

  На этом этапе **не выполняется ни одной записи сектора**. Устройство с другой
  ёмкостью или другой сигнатурой сбрасывается, исходный PCI command
  восстанавливается, и сканирование продолжается. Поэтому наличие других
  modern virtio-blk дисков не мешает найти выделенный диск и не приводит к
  записи в них. Если подходящего диска нет, возвращается `Ok(None)`. Если
  кандидаты были, но ни один не подошёл, а при обработке одного из них была
  ошибка, возвращается первая такая ошибка. Boot SATA/AHCI и любые
  не-virtio-blk функции не изменяются.
- `read(lba, dst)` читает ровно один 512-байтный сектор; `dst.len()` обязан
  быть `512`, иначе `Error::InvalidBufferSize`. Допустимый диапазон LBA:
  `0..16384` (LBA 0 читается). Буфер пользователя копируется в/из bounce-сектора,
  поэтому не обязан быть физически непрерывным.
- `write(lba, src)` принимает ровно 512 байт. `lba == 0` всегда отклоняется с
  `Error::WriteToReservedSector` до постановки запроса в очередь. Запись
  разрешена только для `1..16384`; `lba >= 16384` и переполнение отклоняются с
  `Error::OutOfRange`.
- `flush()` отправляет `VIRTIO_BLK_T_FLUSH` и ждёт завершения с проверкой
  статуса. Feature `VIRTIO_BLK_F_FLUSH` обязателен для любого записываемого
  диска: без него `probe`/`probe_tagged` не отдадут диск. Для read-only
  устройства (`VIRTIO_BLK_F_RO`) без FLUSH `RawDisk::flush` возвращает `Ok(())`,
  поскольку запись запрещена и сохранять нечего.
- `capacity()` возвращает `16384` (секторов по 512 байт, 8 MiB).
- При уничтожении `DataDisk` (`Drop`) устройство сбрасывается, DMA
  останавливается, исходный PCI command восстанавливается. При фатальной
  ошибке транспорта драйвер также останавливает устройство, а последующие
  вызовы возвращают `Error::NotActive`.

Для каждого запроса проверяются `used.idx` (ровно одно завершение, без
скачков), id дескриптора, длина записи used-элемента (`513` для чтения, `1`
для записи/flush) и байт статуса (`OK`, `IOERR`, `UNSUPP`). Все обращения к
очередям и DMA идут через volatile-операции; публикация avail.idx и чтение
used.idx разделены полными барьерами.

Один read/write занимает цепочку из трёх дескрипторов (заголовок 16 байт,
bounce-сектор 512 байт и однобайтный статус). Flush использует два
дескриптора (заголовок и статус). Поэтому размер очереди обязан быть
степенью двойки не меньше 4; `choose_queue_size` выбирает наибольшую степень
двойки не выше `min(device_max, 64)` (для QEMU 256 это 64), а при
`device_max < 4` возвращает `Error::QueueUnavailable`. Цепочки ротируются по
всей таблице дескрипторов непересекающимися тройками, поэтому повторное
использование слота после завершения не задевает соседнюю цепочку. Байт
статуса принадлежит устройству и драйвером перед запросом не инициализируется.

После публикации `avail.idx` драйвер отправляет уведомление queue 0. Во время
ожидания `used.idx` он повторяет уведомление каждые `10_000` итераций
(не более 64 раз): это дешёвая и идемпотентная страховка от потерянного kick
при переходе KVM ioeventfd/AioContext между idle и active. Если
`100_000_000` итераций всё же истекли, транспорт не отключается сразу:
устройство один раз сбрасывается и инициализируется заново, после чего тот же
секторный запрос повторяется. Read/write/flush одного сектора идемпотентны,
поскольку в полёте всегда не более одного запроса. Повторный timeout уже
переводит устройство в состояние `NotActive`.

### Таймауты

Зависимости от таймера/планировщика нет: все ожидания ограничены счётчиками
итераций с `spin_loop()`:

- сброс устройства: `10_000_000` итераций (`Error::ResetTimeout`);
- завершение запроса: `100_000_000` итераций (`Error::IoTimeout`);
- повтор уведомления: каждые `10_000` итераций, до 64 раз, затем один
  reset/reinit и одна повторная попытка запроса;
- стабильное чтение config: до 64 повторов generation (`Error::ConfigTimeout`).

На нормальном QEMU-устройстве запрос завершается за десятки/сотни итераций;
лимиты нужны только чтобы мёртвое устройство не подвесило вызов навсегда.

## Интеграция

```toml
[dependencies]
rustos-data-disk = { path = "../data-disk" }
```

Типичное подключение в ядре (DMA статичен и identity-mapped; для ядра с
собственной таблицей страниц передайте свой `MmioMapper`):

```rust
use rustos_data_disk::{probe, DataDisk, Dma, Error};
use rustos_virtio_input::IdentityMmio;

static mut DATA_DMA: Dma = Dma::new();

fn mount_data_disk() -> Result<Option<DataDisk>, Error> {
    // DATA_DMA используется только этой подсистемой и живёт всё время работы.
    let dma: &'static mut Dma = unsafe {
        &mut *core::ptr::addr_of_mut!(DATA_DMA)
    };
    probe(&IdentityMmio, dma)
}

fn read_sector(disk: &mut DataDisk, lba: u64, out: &mut [u8; 512]) -> Result<(), Error> {
    disk.read(lba, out)
}

fn persist_sector(disk: &mut DataDisk, lba: u64, data: &[u8; 512]) -> Result<(), Error> {
    disk.write(lba, data)?;
    disk.flush()
}
```

Для загрузки ФС начните с `LBA 1`; `LBA 0` оставьте неизменным как заголовок
`RUSTHOME`. Драйвер не выполняет автоматический flush после каждого `write`:
вызывающий код определяет момент durability явным `flush()`.

## Состав каталога

```
Cargo.toml                    пакет rustos-data-disk
src/lib.rs                    публичный API, probe, DMA, polled virtio-blk
src/pci.rs                    PCI CF8/CFC, capabilities, BAR, modern ranges
src/error.rs                  Error + Display
selftest/Cargo.toml           отдельный UEFI-бинарник
selftest/src/main.rs          UEFI smoke-приложение и проверки
selftest/src/uefi.rs          минимальный UEFI ABI для ExitBootServices
selftest/src/io.rs            COM1 и порты ввода-вывода
selftest/drive_qemu.py        автономный QEMU+OVMF smoke с TemporaryDirectory
test.sh                       cargo test + cargo check UEFI
run.sh                        test.sh + сборка UEFI + QEMU smoke
artifacts/uefi-smoke-serial.log  последний живой serial-лог
README.md
```

## Воспроизводимый smoke-тест

`selftest/drive_qemu.py` создаёт уникальный временный каталог
(`/tmp/rustos-data-disk-*`), не использует общие сокеты/артефакты и не трогает
физические диски. QEMU запускается с `q35`, OVMF, `-display none`, `-net none`
и тремя modern virtio-blk дисками (`disable-legacy=on`):

1. decoy 4 MiB — другая ёмкость, должен быть пропущен;
2. decoy 8 MiB с неверной сигнатурой — должен быть прочитан только на LBA 0,
   затем пропущен;
3. целевой образ 8 MiB с `RUSTHOME`, `snapshot=on,cache=writeback`.

Целевой диск и decoy-диски подключены с `snapshot=on`; скрипт дополнительно
сверяет sha256 исходных файлов до/после прогона. Для загрузки используется
эфемерный VFAT ESP внутри временного каталога.

Гость после `ExitBootServices` проверяет:

- `probe` выбирает ровно один валидный диск и возвращает capacity `16384`;
- LBA 0 содержит `RUSTHOME`, читается и остаётся неизменным после попытки
  записи (`WriteToReservedSector`);
- неверные длины буферов отклоняются;
- LBA `16384` и `u64::MAX` отклоняются (`OutOfRange`);
- чтение исходного паттерна LBA 2, перезапись/чтение LBA 1, граничный LBA 16383;
- 70 циклов write+read на LBA 3 (оборот слотов кольца и used ring);
- `flush`, повторное чтение записанных секторов и контроль неизменности LBA 0;
- корректный `drop(DataDisk)` и завершение через ACPI poweroff.

Команды:

```sh
cd data-disk
./test.sh          # host unit tests + UEFI check
./run.sh           # всё выше + release UEFI build + автономный QEMU smoke
```

Требования среды для QEMU-части: `qemu-system-x86_64`, OVMF
(`/usr/share/ovmf/OVMF.fd` или переменная `OVMF`) и установленный target
`x86_64-unknown-uefi`. Отдельный запуск без пересборки:

```sh
cargo build --release --manifest-path selftest/Cargo.toml --target x86_64-unknown-uefi
python3 selftest/drive_qemu.py
```

Скрипты `test.sh`/`run.sh` выставляют `CARGO_BUILD_JOBS=2` и запускают
cargo через `nice -n 10`; QEMU smoke использует `-m 512M -display none`,
timeout 120s и cleanup, target/decoy-образы — `snapshot=on` (загрузочный
VFAT ESP создаётся в уникальном `TemporaryDirectory`).

## Фактические результаты проверки

> Code-only фаза хранения: после усиления `RawDisk` (защита LBA 0,
`VIRTIO_BLK_F_RO`, claim-guard до probe) тесты и QEMU ещё не пересобирались.
Результаты ниже относятся к предыдущему рабочему срезу; новые проверки нужно
повторить в последовательной фазе сборки/приёмки (см.
`.wave-mvp/data-disk/report.md`).

На срезе до code-only правок 24.12 (Rust 1.98.1, QEMU 10.2.1, OVMF) было
проверено:

- `cargo test` — 8 host-тестов на предыдущем срезе, все прошли (в предыдущей
  code-only итерации добавлены ещё 2 теста: claim-key и raw-write policy);
- `cargo check --target x86_64-unknown-uefi` — без ошибок;
- `cargo build --release ... --target x86_64-unknown-uefi` — UEFI-бинарник
  собран;
- автономный QEMU smoke — `PASS`: все проверки, включая два decoy-диска,
  `snapshot=on`, защиту LBA 0, flush, LBA 16383 и 70 оборотов очереди,
  завершились строкой:

```
[data-disk] READY capacity=16384 sector_size=512
[data-disk] checks capacity=true magic=true initial_read=true invalid_sizes=true lba0_ro=true range=true overwrite=true last=true wrap70=true flush=true post_flush=true
[data-disk] dropped (device reset, PCI command restored)
DATA DISK SELFTEST OK
```

Проверка persistent-состояния после перезапуска VM намеренно оставлена
интегратору: smoke использует `snapshot=on` и доказывает flush/readback в
пределах одного запуска, не изменяя исходный образ.

### Code-only итерация после сбоя первого запроса после mount

В реальном госте `kernel-v3` наблюдались timeout не на переполнении
производного кольца, а на первом запросе после завершения `Store::mount`:
`request=130` при одной валидной metadata generation и `request=193` при двух
(разница ровно 63 запроса проверки CRC). Аналогично первый `home` write после
паузы вернул `IoTimeout`. Ротация цепочек дескрипторов сама по себе симптом не
устранила, при этом UEFI smoke с 320 последовательными запросами проходил.

В этой итерации без запуска cargo/QEMU внесено:

- минимальный размер очереди 4 и явная проверка границ цепочки;
- очистка `status` перед запросом удалена (байт принадлежит устройству);
- ограниченный повтор notify во время ожидания completion;
- reset + повторная инициализация очереди и одна повторная попытка запроса
  после первого `IoTimeout`;
- 8 новых host-тестов геометрии колец, poll/re-notify и таймаута (всего 18
  тестов в `src`).

Новые 18 host-тестов, UEFI check/build и live QEMU (включая KVM и сценарий
первого запроса после idle/mount) **в code-only фазе не запускались**.
Обязательная проверка следующей фазы: `cd data-disk && ./run.sh` (в том числе
с `RUSTOS_ACCEL=kvm` для автономного smoke) и полный `kernel-v3` сценарий
`Exchange → Shared`/home save.
