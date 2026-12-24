# rustos-virtio-input — virtio-tablet-pci absolute pointer для RustOS

Самостоятельный `no_std`-блок для RustOS: драйвер современного PCI-устройства
`virtio-input`, которое предоставляет абсолютные координаты `ABS_X`/`ABS_Y`.
Он предназначен для замены/дополнения PS/2-мыши в QEMU и на x86_64 UEFI-платформе,
включая работу после `ExitBootServices`. Внешних crates нет (добавлена только локальная path-зависимость на `rustos-drivers`), целевой таргет —
`x86_64-unknown-uefi` (stable Rust 1.98.1).

Драйвер выполняет polling внутри своего input worker (не в GUI-потоке): он не
устанавливает обработчик прерываний, не использует MSI-X и не трогает PS/2.
Для многопоточного конвейера используйте `poll_into` → bounded dispatcher ring;
старый `poll_once` оставлен для fallback/selftest и внутренней реализации worker.
Если подходящего планшета нет или
инициализация не удалась, вызывающий код должен просто оставить включённым
существующий путь PS/2.

## Состав каталога

```
Cargo.toml                 библиотека rustos-virtio-input (+ локальный path rustos-drivers)
src/
  lib.rs                   публичные реэкспорты
  error.rs                 Error (без паник)
  event.rs                 разбор EVDEV-событий, масштабирование, SYN_*
  pci.rs                   PCI CF8/CFC, capabilities, BAR, modern virtio
  queue.rs                 DMA-регион и split virtqueue (layout, fences)
  device.rs                discovery, feature negotiation, queue 0, polling
selftest/
  Cargo.toml               отдельный UEFI-бинарник
  src/main.rs              UEFI selftest и протокол с QMP-драйвером
  src/uefi.rs              минимальный UEFI ABI
  src/io.rs                COM1, inb/outb/outw
  drive_qemu.py            QEMU q35 + OVMF + QMP + serial verifier
run.sh                     test.sh + сборка EFI + оба живых QEMU-прогона
test.sh                    cargo test + cargo check UEFI
artifacts/
  tablet-serial.log        живой лог с virtio-tablet-pci
  pxb-tablet-serial.log    живой лог virtio-tablet-pci на pxb q35 root bus
  no-tablet-serial.log     живой лог без планшета (PS/2 fallback)
```

## Публичный API

```rust
use rustos_virtio_input::{
    AxisCalibration, Buttons, DecoderStats, DeviceInfo, Discovery, DmaRegion,
    DriverStats, Error, IdentityMmio, MmioMapper, PciAddress, PointerEvent,
    PointerPacket, PollEnqueueOutcome, PollOutcome, VirtioInput, DMA_REGION_SIZE,
};

// Двухфазный вариант, если нужно сначала залогировать найденное устройство:
impl VirtioInput {
    pub fn discover<M: MmioMapper>(mapper: &M) -> Result<Option<Discovery>, Error>;
}
impl Discovery {
    pub fn init(
        self,
        width: u32,
        height: u32,
        queue_size: u16, // 0 => 16; иначе степень двойки 1..=256
        dma: DmaRegion,
    ) -> Result<VirtioInput, Error>;
    pub fn pci_address(&self) -> PciAddress;
    pub fn x_axis(&self) -> AxisCalibration;
    pub fn y_axis(&self) -> AxisCalibration;
}

// Обычный одношаговый вариант:
impl VirtioInput {
    pub fn probe<M: MmioMapper>(
        mapper: &M,
        width: u32,
        height: u32,
        queue_size: u16,
        dma: DmaRegion,
    ) -> Result<Option<Self>, Error>;

    pub fn poll_once<F: FnMut(PointerEvent)>(
        &mut self,
        on_event: F,
    ) -> Result<PollOutcome, Error>;

    /// Worker-путь: bounded producer → input dispatcher; GUI не вызывает device poll.
    pub fn poll_into<const N: usize>(
        &mut self,
        producer: &mut rustos_drivers::input::InputProducer<'_, N>,
    ) -> Result<PollEnqueueOutcome, Error>;

    pub fn wait_event<F: FnMut(PointerEvent)>(
        &mut self,
        max_spins: u32,
        on_event: F,
    ) -> Result<PollOutcome, Error>;

    pub fn shutdown(&mut self) -> Result<(), Error>;
    pub fn info(&self) -> DeviceInfo;
    pub fn current(&self) -> PointerPacket;
    pub fn stats(&self) -> DriverStats;
    pub fn decoder_stats(&self) -> DecoderStats;
    /// Пересчитать абсолютные координаты под новый размер экрана после
    /// смены режима: последние raw X/Y масштабируются в новые extents,
    /// невиданные оси остаются в центре, кнопки сохраняются.
    pub fn set_display_size(&mut self, width: u32, height: u32) -> Result<(), Error>;
    pub fn active(&self) -> bool;
}

pub enum PointerEvent {
    Packet(PointerPacket),
    SyncDropped,
}

pub struct PointerPacket {
    pub x: u32,       // 0..=width-1
    pub y: u32,       // 0..=height-1
    pub buttons: Buttons, // left/right/middle
    pub wheel: i32,   // дельта REL_WHEEL за этот SYN_REPORT
}
```

`probe` возвращает:

- `Ok(Some(device))` — найден modern virtio-input с обоими `ABS_X` и `ABS_Y`,
  устройство инициализировано, очередь 0 активна;
- `Ok(None)` — подходящего абсолютного указателя нет (в том числе если в системе
  есть только virtio-клавиатура/относительная мышь или legacy-only устройство);
  PS/2 можно оставить без изменений;
- `Err(error)` — планшет был опознан, но инициализация не удалась; устройство
  сбрасывается и PCI command register восстанавливается в `Discovery::init` /
  `Drop`, ошибка не приводит к панике; вызывающий код также оставляет PS/2.

`DmaRegion::new(virt, phys, len)` — `unsafe`: вызывающий гарантирует контракт
памяти, описанный ниже. Для OVMF достаточно `IdentityMmio` и статического
page-aligned массива; для ядра с собственной таблицей страниц реализуйте
`MmioMapper`.

### Пример для интеграции в kernel-v3

```rust
use rustos_virtio_input::{DmaRegion, IdentityMmio, PointerEvent, VirtioInput};

// Экран уже выбран (например, 1920x1080), DMA-буфер выделен страницами
// и физически непрерывен; virt/phys относятся к одним и тем же байтам.
let dma = unsafe { DmaRegion::new(dma_virt, dma_phys, 16 * 1024) };
let mapper = IdentityMmio; // или свой MmioMapper для direct-map ядра

match VirtioInput::probe(&mapper, screen_w, screen_h, 8, dma) {
    Ok(Some(mut tablet)) => {
        // Планшет активен: не подавайте события PS/2-мыши в курсор.
        // Клавиатурную часть i8042 при этом можно оставить включённой.
        // LEGACY/fallback (single-thread или selftest): в многопоточном
        // конвейере GUI НЕ вызывает poll_once; worker использует poll_into:
        loop {
            let _ = tablet.poll_once(|event| match event {
                PointerEvent::Packet(packet) => {
                    // packet.x/packet.y уже в координатах экрана
                    // packet.buttons.left/right/middle, packet.wheel
                    let _ = packet;
                }
                PointerEvent::SyncDropped => {
                    // Сбросить зажатые кнопки/состояние указателя в UI.
                }
            });
            // ... отрисовать кадр, обработать клавиатуру, повторить ...
        }
    }
    Ok(None) => {
        // PS/2 fallback: оставить штатный путь мыши как есть.
    }
    Err(error) => {
        // Залогировать ошибку и оставить PS/2 fallback.
        let _ = error;
    }
}
```

`poll_once` не блокируется: он забирает завершённые дескрипторы, разбирает
8-байтные события, вызывает `on_event` для каждого `PointerEvent`, возвращает
все использованные дескрипторы в available ring и посылает одно notify, если
что-то было обработано. `wait_event(max_spins, ...)` — ограниченный по числу
итераций цикл вокруг `poll_once` без зависимости от таймера/планировщика.

### Input worker producer (v1, CODE ONLY)

Для многопоточного конвейера используйте `poll_into`. Он опрашивает device
только в input worker-контексте, декодирует `PointerEvent::Packet` в
`rustos_drivers::input::InputEventKind::PointerAbsolute` и `SyncDropped` в
`InputEventKind::SyncDropped`, публикует через bounded `InputProducer` и
вызывает wake. При полном/закрытом ring все descriptor'ы сначала возвращаются
в virtqueue, затем возвращается `Error::EventQueueFull` /
`Error::EventQueueClosed` (явная backpressure). `PollEnqueueOutcome` содержит
`poll: PollOutcome` и `enqueued: u32`. GUI не должен вызывать `poll_once` или
`poll_into`; он получает только события от dispatcher worker через bounded
command/event queue. Детали ownership, wake/completion и PS/2/USB mappings — в
`.wave-mvp/drivers/input-worker-contract.md` и `docs/drivers/README.md`.

Текущая интеграция `kernel-v3/src/gui.rs` пока остаётся legacy polling-циклом;
перенос на producer → dispatcher выполняется release/shell-ui после снятия
запрета на сборку. Host-тесты `poll_into_*` добавлены в
`virtio-input/src/device.rs`, `virtio-input/Cargo.lock` (и lock selftest)
обновлены под path-зависимость `rustos-drivers`; запуск тестов выполняется
в следующей тестовой фазе после снятия CODE ONLY.

## Как устроено обнаружение и инициализация

Публичный API не изменён; discovery внутри использует ту же legacy
mechanism #1 (`0xCF8`/`0xCFC`), но не перебирает слепо все 256 × 32 слота.

1. Обход начинается с root bus 0. Для каждого присутствующего устройства
   читается header type; функции с header type 1 (PCI/PCIe bridge,
   PCI-to-PCI и pcie-root-port) дают secondary bus из регистров
   `0x18..0x1A`, который ставится в очередь обхода. Массив `visited[256]`
   исключает повторные заходы и циклы; downstream-мосты обходятся
   рекурсивно.
2. После исчерпания дерева шины 0 сканируются известные дополнительные
   root bus q35 — `1..=4` (например, `pxb-pcie` с `bus_nr` из этого
   диапазона) и их мосты. Для tablet на bus 0 дополнительные шины уже не
   сканируются.
3. Если планшет не найден, выполняется ограниченный fallback: на каждой
   ещё не посещённой шине читается только slot 0 function 0 (одно чтение
   vendor/device). Если там мост, его secondary bus сканируется в пределах
   общего бюджета в 8 дополнительных шин. Это находит q35 `pxb-pcie` с
   произвольным `bus_nr`, у которого root port стоит на `00.0` (QEMU так и
   делает для pxb), и не возвращается к перебору 256 × 32.
4. Проверяются только функции vendor `0x1AF4` с device id `0x1052`
   (modern) или `0x1012` (transitional, если у неё есть modern capabilities).
5. Для кандидата разбирается список PCI capabilities: vendor-specific capability с
   `cfg_type` 1 (common), 2 (notify), 3 (ISR), 4 (device). Обязательны common
   (>= 0x38 байт), notify (>= 2 байт + `notify_off_multiplier` в 20-байтной
   capability) и device config (>= 16 байт для EV_BITS/ABS_INFO). ISR
   проверяется по длине, если присутствует. Первые 4 байта заголовка каждой
   capability читаются одним dword-циклом.
6. BAR каждой capability должен быть назначенным memory BAR (32- или 64-bit);
   I/O BAR, нулевой BAR, переполнение `offset + length` и выход за 64-bit
   отвергаются. Размер самого BAR через запись в BAR не измеряется.
7. Через device config (`EV_BITS` для `EV_ABS`) проверяется наличие битов
   `ABS_X` и `ABS_Y`. Клавиатуры и относительные мыши не имеют обоих битов и
   пропускаются: их status/features/queue не изменяются. Для чтения config
   селекторы `select`/`subsel` временно записываются, а `config_generation`
   проверяется до и после чтения с ограниченным числом повторов (64).
   Если у функции изначально был выключен memory decode, он временно
   включается на время чтения и восстанавливается для неподходящего устройства.
8. Для найденного планшета читаются `ABS_INFO` для X и Y (signed `min`/`max`).

Инициализация (`Discovery::init`):

- сохраняет исходный PCI command, включает memory space, bus mastering и
  `INTx disable` (polling-драйвер не хочет незанятых IRQ);
- сбрасывает устройство (`device_status = 0`) с ограниченным ожиданием;
- проходит `ACK -> DRIVER`, читает device features и согласует только
  `VIRTIO_F_VERSION_1` (feature 32, bit 0 высокого слова). Остальные
  features, включая `VIRTIO_F_ACCESS_PLATFORM`, отклоняются;
- выставляет `FEATURES_OK` и проверяет, что устройство его не сбросило;
- выбирает очередь 0, пишет размер `min(requested, device_max)`, физические
  адреса descriptor/avail/used таблиц, включает очередь и читает
  `queue_notify_off`;
- выставляет `DRIVER_OK` и проверяет статус;
- инициализирует все дескрипторы как 8-байтные write-only приёмники событий,
  публикует их в available ring и звонит в notify.

`Drop` (и явный `shutdown`) сбрасывает устройство, останавливает DMA и
восстанавливает исходный PCI command. При ошибке инициализации локальный
`VirtioInput` также проходит этот cleanup.

## Память, MMIO и DMA

### DMA-регион

Нужен один физически непрерывный регион размером **16 KiB**
(`DMA_REGION_SIZE = 16384`), выровненный на 4 KiB и по `virt`, и по `phys`.
`DmaRegion` хранит оба адреса:

```rust
unsafe { DmaRegion::new(virt_ptr, phys_addr, 16 * 1024) }
```

Требования:

- `virt` и `phys` описывают одни и те же байты (identity mapping в OVMF или
  direct-map аллокатор ядра);
- регион живёт всё время работы `VirtioInput`, не освобождается и не
  пересекается с другими DMA-буферами;
- пока устройство использует очередь, CPU-код не создаёт Rust-ссылки на эти
  байты: драйвер работает с ними только через `read_volatile`/`write_volatile`;
- физический адрес помещается в 64-bit PCI/queue-регистры и не переполняет
  адресное пространство.

Раскладка фиксированная (внутри 16 KiB):

| Смещение | Размер | Назначение |
|---|---|---|
| `0x0000` | до `4096` | descriptor table: до 256 × 16 байт |
| `0x1000` | до `516` | available ring (`flags`, `idx`, `ring[]`) |
| `0x2000` | до `2052` | used ring (`flags`, `idx`, `{id,len}[]`) |
| `0x3000` | до `2048` | 256 буферов событий по 8 байт |

Свободные байты после `0x3800` не используются. В selftest выбран размер
очереди 8, чтобы 132 обработанных события (64 пакета) гарантированно
доказали многократный оборот дескрипторов.

### DMA-модель и барьеры

Драйвер явно не согласует `VIRTIO_F_ACCESS_PLATFORM`: device bus address —
это guest-physical адрес без IOMMU-трансляции. На x86_64 DMA когерентно
относительно CPU. Все поля split-ring и 8-байтные буферы читаются/пишутся
volatile-операциями в little-endian. Публикация доступных дескрипторов
сопровождается полным `SeqCst` fence до и после записи `avail.idx` и перед
MMIO notify; чтение `used.idx` сопровождается fence после чтения, после чего
безопасно читать used-элементы и буферы событий. Изменение `used.idx`
проверяется на разумность: скачок больше размера очереди — `CorruptUsedRing`,
недопустимый id дескриптора — `CorruptDescriptor`; оба случая возвращают
ошибку, а не паникуют.

### MMIO

Библиотека использует современные MMIO-capabilities virtio PCI и
`IdentityMmio` для UEFI-окружения, где BAR identity-mapped. Если ядро
использует higher-half/direct-map, реализуйте `MmioMapper`:

```rust
pub trait MmioMapper {
    /// # Safety
    /// phys..phys+length — диапазон BAR; вернуть CPU-указатель на MMIO,
    /// остающийся валидным на всё время работы драйвера.
    unsafe fn map_mmio(&self, phys: u64, length: u32) -> Result<*mut u8, Error>;
}
```

Драйвер обращается только к полям common/notify/device config; ISR capability
проверяется, но polling-путь на него не опирается. Устройство должно быть
доступно в ring 0 (порты PCI configuration space + MMIO).

## События и координаты

Поддерживаются:

- `EV_ABS`, `ABS_X`/`ABS_Y` — сырые значения хранятся отдельно по осям;
  до первого абсолютного события по оси её экранная координата равна
  исходному центру `width/2` / `height/2`, а отсутствие одной оси в
  следующем пакете сохраняет её последнее значение;
- `EV_KEY`, `BTN_LEFT`/`BTN_RIGHT`/`BTN_MIDDLE` (0 — отпущено,
  ненулевое, включая autorepeat 2, — нажато);
- `EV_REL`, `REL_WHEEL` — накапливается в `wheel` текущего пакета с
  насыщением `i32`;
- `EV_SYN`, `SYN_REPORT` — только здесь публикуется `PointerEvent::Packet`;
- `EV_SYN`, `SYN_DROPPED` — сбрасывает накопленное и текущее состояние
  (оси снова не заданы, координаты — исходный центр, кнопки отпущены,
  колесо 0), выдаёт `PointerEvent::SyncDropped` и игнорирует события до
  следующего `SYN_REPORT`.

Масштабирование в экранный диапазон `0..=width-1` / `0..=height-1`
выполняется целочисленно:

```
clamped = clamp(raw, min, max)
scaled  = (clamped - min) * (extent) / (max - min)
```

где `extent = width - 1` (или `height - 1`). Оба множителя не больше
`u32::MAX`, произведение считается в `u64` и не переполняется; вычитание
делается в `i64` до клампинга. При `max <= min` или нулевом размере экрана
масштаб возвращает 0; `PointerDecoder::new` отвергает `width == 0` или
`height == 0`.

Начальные координаты декодера — центр экрана `(width/2, height/2)`
(совпадает с начальной позицией курсора GUI RustOS). Пакет только с
кнопками или колесом не сдвигает курсор; первый одиночный `ABS_X` меняет
только X, оставляя Y в центре, и наоборот — до первого `EV_ABS` по этой оси.
После первой абсолютной координаты по оси отсутствие события по ней в
следующем `SYN_REPORT` сохраняет последнюю позицию.

## Подключение к kernel-v3 и отключение дублирования PS/2

Драйвер намеренно не вызывает i8042 и не меняет настройки PS/2. Правильная
интеграция в ядро:

1. Выбрать финальный режим экрана (ширина/высота, например 1920×1080) **до**
   создания драйвера: координаты масштабируются при инициализации.
   Начальный центр декодера `(width/2, height/2)` совпадает с начальным
   курсором GUI RustOS, поэтому первый пакет только с кнопкой не вызывает
   скачка в `(0, 0)`; до первого `EV_ABS` по оси её координата не меняется.
2. Подготовить статический или page-allocator DMA-регион 16 KiB, физически
   непрерывный и page-aligned; при необходимости реализовать `MmioMapper`,
   который отобразит BAR-диапазоны, возвращаемые capability.
3. Вызвать `VirtioInput::probe` после `ExitBootServices`, когда PCI BAR уже
   назначены прошивкой/PCI-перечислением ядра и MMIO доступен в ring 0.
4. Если результат `Ok(Some(tablet))` — это единственный источник координат
   указателя. Отключите/игнорируйте события PS/2-мыши: для i8042 можно
   замаскировать IRQ12 и/или прекратить подавать auxiliary-байты в
   mouse-парсер, не выключая клавиатурную часть (IRQ1/порт 0x60). Не
   запускайте одновременно два обработчика курсора (PS/2 + virtio).
5. Если `Ok(None)` или `Err` — оставьте PS/2-путь полностью рабочим.
   Драйвер не трогал PS/2, поэтому fallback не требует отката.
6. В input worker-е вызовите `poll_into` и передайте события в bounded
   dispatcher ring. `poll_once`/`wait_event` допустимы только как
   legacy/fallback или внутри самого worker; GUI не опрашивает устройство.
   `PointerPacket` уже отмасштабирован под выбранный экран; `wheel` — дельта
   за пакет; `SyncDropped` требует сбросить зажатые кнопки в UI.

Драйвер не предназначен для hot-unplug: если устройство исчезло после
успешного `probe`, `poll_once`/`poll_into` вернёт ошибку/перестанет получать события;
переключение обратно на PS/2 — задача интегратора (проверить ошибку и
восстановить IRQ12/PS2-путь).

## Проверка

### Скрипты

```sh
cd outputs/rustos/virtio-input
./test.sh   # cargo test + cargo check --target x86_64-unknown-uefi
./run.sh    # test.sh + release UEFI build + два живых QEMU+OVMF прогона

# профиль числа обращений к PCI в host-моках:
cargo test -- --nocapture | grep PROFILE

# дополнительный живой прогон: tablet за q35 pxb-pcie -> pcie-root-port:
python3 selftest/drive_qemu.py --pxb
```

`run.sh` собирает `selftest/target/x86_64-unknown-uefi/release/rustos-virtio-input-selftest.efi`,
раскладывает его как `EFI/BOOT/BOOTX64.EFI` в уникальный временный каталог
(`tempfile.mkdtemp`), запускает `selftest/drive_qemu.py` (два прогона: планшет
и без планшета) с `fat:ro:...`, `snapshot=on`, `-display none` и сохраняет
сырые serial-логи в `artifacts/`; временный каталог удаляется после прогона.
Опциональный `--pxb` запускает третий
живой прогон с `pxb-pcie,bus_nr=2`, `pcie-root-port` и планшетом на
downstream-шине 3; ожидается `pci=3:0.0`.

QEMU-прогон планшета:

```sh
qemu-system-x86_64 -machine q35 -m 256M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:ro:<уникальный-temp-каталог>,if=ide,index=0,snapshot=on \
  -net none -display none \
  -device virtio-keyboard-pci \
  -device virtio-mouse-pci \
  -device virtio-tablet-pci \
  -serial unix:/tmp/rustos-virtio-input-<pid>-tablet-serial.sock,server,nowait \
  -qmp unix:/tmp/rustos-virtio-input-<pid>-tablet-qmp.sock,server=on,wait=off \
  -no-reboot
```

Драйвер QEMU подключается к QMP, выполняет `qmp_capabilities` и через
`input-send-event` с QAPI-событиями `abs`/`btn` прогоняет:

- первые пакеты только с кнопками `left` press/release — обе координаты
  обязаны остаться в центре `(512, 384)`, без прыжка в `(0, 0)`;
- первый одиночный `abs x=0` — X становится 0, Y остаётся 384 (центр),
  затем приходит `abs y=0` и завершает верхний левый угол;
- четыре угла (0/32767 по обеим осям) и возврат;
- центр и движение обратно;
- одиночные события только по X или только по Y (проверка сохранения
  последней позиции второй оси);
- `left` press → drag по X и Y → release;
- `right` и `middle` press/release;
- колесо: QMP `btn` `wheel-up`/`wheel-down` (`down=true`); QEMU
  `virtio-tablet` преобразует их в `EV_REL/REL_WHEEL` (+1/−1), что видно
  в `wheel=`;
- 40 дополнительных синхронизированных пакетов при размере очереди 8 для
  проверки возврата и повторного использования дескрипторов.

После каждого QMP-события драйвер ждёт соответствующую строку
`[pointer] packet #N ...`, поэтому переполнение очереди не гонка: гость
печатает строку уже после возврата дескриптора и notify. По завершении
драйвер посылает `DONE\n` в COM1 RX; гость печатает статистику, проверяет
условия и завершает QEMU через ACPI S5.

Второй прогон запускается **без** `virtio-tablet-pci`, но с
`virtio-keyboard-pci` и `virtio-mouse-pci`: гость обязан напечатать
`VIRTIO INPUT SELFTEST NO-DEVICE (PS/2 FALLBACK PRESERVED)` и завершиться с
кодом 0.

Опциональный `--pxb` прогон использует:

```sh
-device virtio-keyboard-pci -device virtio-mouse-pci \
-device pxb-pcie,id=pxb0,bus=pcie.0,bus_nr=2 \
-device pcie-root-port,id=rp0,bus=pxb0,chassis=1,slot=0 \
-device virtio-tablet-pci,bus=rp0
```

и прогоняет тот же QMP-сценарий; устройство должно быть найдено как
`pci=3:0.0`.

### Фактические результаты этого блока

- `cargo test`: 33 host-теста + 1 doc-test, все проходят.
- `cargo check --target x86_64-unknown-uefi`: успешно.
- Release UEFI selftest собирается без внешних crates.
- Живой tablet-прогон QEMU 10.2.1 + `/usr/share/ovmf/OVMF.fd`:
  - `pci=0:4.0`, `vendor=0x1af4`, `device=0x1052` (при одновременно
    подключённых virtio-клавиатуре и относительной мыши они пропущены);
  - negotiated `queue_size=8`, диапазоны `x/y = 0..32767`;
  - 64 синхронизированных пакета, 132 raw events, 132 возвращённых
    дескриптора, `max_used_batch=2`, 67 notify;
  - `malformed_events=0`, `decoder_dropped=0`;
  - button-only пакеты `#1/#2` остались в `(512, 384)`, X-only пакет `#3`
    дал `(0, 384)` (Y сохранён в центре), затем `#4` дал `(0, 0)`;
  - четыре угла, центр, single-axis retention, drag/release, right/middle,
    колесо ±1 и 40 стресс-пакетов подтверждены и гостем, и QMP-драйвером;
  - QEMU завершился с кодом 0 после ACPI S5.
- Живой pxb-прогон (`--pxb`): найден `pci=3:0.0` за
  `pxb-pcie,bus_nr=2 -> pcie-root-port -> bus 3`, пройдены те же 64 пакета /
  132 события / 132 дескриптора, QEMU exit 0; лог
  `artifacts/pxb-tablet-serial.log`.
- Живой no-tablet-прогон: `DEVICE: none (PS/2 fallback preserved)`,
  `VIRTIO INPUT SELFTEST NO-DEVICE (PS/2 FALLBACK PRESERVED)`, код 0.

Профиль числа обращений к PCI (host `MockBus`, один read = один цикл
`CONFIG_ADDRESS`/`CONFIG_DATA`; старый полный обход 256 × 32 делал бы минимум
8192 vendor-чтений ещё до чтения header/capabilities):

| Сценарий host-теста | config reads | writes | Комментарий |
|---|---:|---:|---|
| tablet на bus 0 (`0:4.0`) | 82 | 0 | клавиатура/мышь пропущены |
| tablet за вложенными мостами `0 -> 5 -> 6` | 99 | 0 | обход по secondary bus |
| tablet за pxb root bus 2 -> root port -> bus 3 | 127 | 0 | известный extra root bus |
| tablet на неизвестной root bus 77 -> bus 78 | 266 | 0 | bounded fallback по slot 0 |
| нет планшета (q35 base + virtio keyboard/mouse) | 464 | 0 | ~17.7× меньше 8192 |
| fallback-цепочка длиннее бюджета (8 шин) | 687 | 0 | обход останавливается по бюджету |

Числа профиля фиксируются тестами (`cargo test -- --nocapture | grep PROFILE`);
на реальном q35 набор присутствующих функций может менять точное число
чтений, но отсутствие устройства остаётся в пределах сотен, а не 8192+.

Пример конца живого лога (`artifacts/tablet-serial.log`):

```
[virtio-input] READY queue_size=8 x_min=0 x_max=32767 y_min=0 y_max=32767 width=1024 height=768
[pointer] packet #1 x=512 y=384 left=true right=false middle=false wheel=0
[pointer] packet #2 x=512 y=384 left=false right=false middle=false wheel=0
[pointer] packet #3 x=0 y=384 left=false right=false middle=false wheel=0
[pointer] packet #4 x=0 y=0 left=false right=false middle=false wheel=0
...
[pointer] packet #64 x=802 y=592 left=false right=false middle=false wheel=0
[virtio-input] stats used_descriptors=132 malformed_events=0 notifications=67 max_used_batch=2 decoder_raw_events=132 decoder_packets=64 decoder_dropped=0 decoder_ignored=2
[virtio-input] checks reused=true corners=true center=true buttons=true wheel=true counters=true packets=64
VIRTIO INPUT SELFTEST OK
```

## Ограничения и что не проверено

- Discovery не делает полный перебор 256 × 32: обходятся только bus 0,
  достижимые через header-type-1 мосты шины, известные дополнительные root
  buses `1..=4`, а bounded fallback проверяет только slot 0 на остальных
  шинах и сканирует не более 8 downstream-шин после найденного там моста.
  Экзотическая неизвестная root bus с мостом не в слоте 0 или цепочка длиннее
  8 fallback-шин может быть не найдена; для текущих q35/pxb-конфигураций
  (root port на `00.0`, tablet на bus 0 или за обычным мостом) устройства не
  теряются.
- Только polling; нет IRQ/ISR-обработчика, MSI-X и `event_idx`. Это
  осознанный минимальный транспорт для интеграции в событийный цикл ядра.
- Только modern PCI transport (memory BAR). Legacy virtio (I/O BAR, legacy
  device-specific registers) не поддерживается; transitional
  устройство принимается только если у него есть полный набор modern
  capabilities.
- Не проверяется реальный размер BAR (запись all-ones в BAR не делается);
  проверяются тип, назначенный ненулевой адрес, диапазон и переполнение.
- Нет IOMMU/`VIRTIO_F_ACCESS_PLATFORM`; DMA-адреса — guest-physical.
- Нет hotplug/recovery, suspend/resume, нескольких планшетов одновременно,
  поворота экрана и изменения разрешения без пересоздания драйвера.
- Поддерживаются только `ABS_X`/`ABS_Y`, три кнопки мыши и вертикальное
  `REL_WHEEL`; pressure/tilt/multitouch/горизонтальное колесо и прочие
  EV_KEY игнорируются.
- `SYN_DROPPED` покрыт host-тестом декодера; через QMP `input-send-event`
  вызвать именно `SYN_DROPPED` у virtio-tablet в этом стенде не удалось,
  поэтому живьём проверены сброс через unit test (включая возврат к центру),
  а не через QMP.
- Проверено в QEMU 10.2.1 q35 + OVMF и в UEFI PE приложении после
  `ExitBootServices`; реальное железо/другой firmware/ECAM-Only система не
  проверялись.
- Интеграция в `kernel-v3`, GUI и загрузочный образ в этом блоке не
  изменялась; публичный API сохранён, изменения ограничены
  `outputs/rustos/virtio-input/`.
