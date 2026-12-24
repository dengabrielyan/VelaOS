# RustOS: контракт драйверов, шин и ресурсов (v1)

Статус: рабочий контракт волны MVP. Версия интерфейса —
`DRIVER_CONTRACT_VERSION = 1` (`rustos_drivers::DRIVER_CONTRACT_NAME =
"rustos-driver-contract"`). Контракт не зависит от бренда/модели CPU:
сопоставление идёт только по шине, vendor/device ID, классу PCI/USB и
ACPI `_HID`.

## Состав

| Путь | Назначение |
|---|---|
| `drivers/` | `no_std`-крейт `rustos-drivers`: типы, сопоставление, ресурсы, жизненный цикл, реестр, ACPI/AML-парсеры, host-тесты |
| `kernel-v3/src/drivers.rs` | машинный адаптер: PCI CF8/CFC, ACPI RSDP/RSDT/XSDT/DSDT, встроенные адаптеры владельцев, диагностика, снимок для UI |
| `docs/drivers/README.md` | этот документ: контракт, расширение, проверка и пробелы |
| `.wave-mvp/drivers/` | координация, патчи/инструкции, артефакты QEMU, отчёт |

Крейт `drivers` не обращается к железу и не зависит от других крейтов
RustOS. Машинный код остаётся в `kernel-v3/src/drivers.rs` и существующих
модулях владельцев (`storage`, `sink`/`ps2`/`tablet`, `net_device`, `audio`,
`capture`, `usb`, `wifi`).

## Идентичность устройства

`HardwareId` — аддитивный enum:

* `Pci(PciId)` — адрес `bus:device.function`, vendor/device, subsystem
  vendor/device, `PciClass { base, subclass, prog_if }`, revision, header type;
* `Acpi(AcpiId)` — `AcpiHid` (до 8 ASCII-символов, например `PNP0303`) и `uid`;
* `Usb(UsbId)` — bus/address, vendor/product, class/subclass/protocol;
* `Platform(PlatformId)` — именованное платформенное устройство.

`Bus`: `Pci`, `Acpi`, `Usb`, `Platform`, `Ps2`, `Legacy`.
Транспорт virtio на PCI — это `Bus::Pci` с vendor `1af4`; это не отдельная
зависимость от CPU.

## Сопоставление с драйверами

`MatchRule` (статическая таблица в `DriverDescriptor::matches`):

| Правило | Специфичность | Совпадение |
|---|---:|---|
| `PciVendorDevice { vendor, device: Some }` | 90 | точные PCI VID:PID |
| `PciVendorDevice { device: None }` | 40 | любой PID данного vendor |
| `PciClass { prog_if: Some }` | 80 | base+subclass+prog_if |
| `PciClass { subclass: Some, prog_if: None }` | 65 | base+subclass |
| `PciClass { subclass: None }` | 50 | base class |
| `AcpiHid` | 90 | точный ACPI HID |
| `UsbId { product: Some }` | 90 | точный USB VID:PID |
| `UsbId { product: None }` | 40 | любой PID данного vendor |
| `UsbClass { protocol: Some }` | 75 | class+subclass+protocol |
| `UsbClass { subclass: Some }` | 65 | class+subclass |
| `UsbClass` | 50 | base class |
| `PlatformName` | 90 | именованная платформа |
| `Bus` | 10 | любое устройство шины |

Побеждает наибольшая специфичность; при равенстве — ранее
зарегистрированный драйвер. Поэтому точный драйвер конкретного контроллера
перекрывает классовый fallback. Правила проверяются host-тестами на PCI
устройствах с разными vendor ID (например, AHCI `8086:a102` и `1022:7901`)
одним и тем же классовым правилом.

## Ресурсы

`ResourceSet` — ограниченный список (до 12 ресурсов на устройство):

* `Mmio { base, len }` — физическое окно MMIO (base != 0, len > 0, без
  переполнения);
* `IoPort { base, len }` — окно портов x86 (в пределах 64 KiB);
* `Irq { line, trigger, shareable }` — линия, режим (`LevelHigh`,
  `LevelLow`, `EdgeRising`, `EdgeFalling`) и разрешено ли совместное
  использование (PCI INTx — `shareable = true`);
* `Dma { addr, len, max_addr, coherent }` — либо выделенная coherent-область
  (`addr != 0 && len != 0`), либо запрос/ограничение (`addr == 0 && len == 0`;
  `max_addr == 0` означает «предел адресации ещё неизвестен»).

Перед `start` реестр проверяет конфликты с уже активными устройствами:
пересечение MMIO, I/O-портов, выделенных DMA-областей и эксклюзивных IRQ.
Совместные IRQ (PCI INTx) не конфликтуют. Реестр не является менеджером
физической памяти/IOMMU: он проверяет выданные платформой ресурсы.

## Жизненный цикл и ошибки

`Driver: Sync` содержит версионированную таблицу:

```rust
pub trait Driver: Sync {
    fn descriptor(&self) -> DriverDescriptor;
    fn probe(&self, id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError>;
    fn start(&self, id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError>;
    fn poll(&self, id: &HardwareId, resources: &ResourceSet) -> Result<u32, DriverError> { Ok(0) }
    fn stop(&self, id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> { Ok(()) }
}
```

Порядок и правила:

1. `probe` — только проверка/идентификация. `Err(Unsupported)` — чистый отказ
   (реестр пробует следующий подходящий драйвер и не считает это сбоем).
   `Err(ProbeFailed/...)` — сбой probe, также непоправимый для драйвера, но
   фиксируется в диагностике (`failed_attempts`, `last_failure`).
2. `start` — захват ресурсов и приведение устройства в рабочее состояние.
   При ошибке `start` реестр best-effort вызывает `stop` этого драйвера и
   пробует следующий кандидат. Конфликт ресурсов даёт
   `ResourceConflict` на стадии `Start`.
3. `poll` — неблокирующая обработка активного устройства. Вызывается
   `poll_all`; ошибка одного устройства переводит только его в `Failed`
   (`stage = Poll`), остальные продолжают опрашиваться.
4. `stop` — освобождение ресурсов. Вызывается `stop_all`/`stop_device`/
   `remove_device`/`restart_device` и в kernel shutdown.

Состояния записи устройства (`DeviceState`):
`Discovered -> Unbound | Active | Failed`, затем `Stopped`/`Removed`;
явный `restart_device` сбрасывает попытки и проходит цикл заново.
Фазы `probe`/`start`/`poll`/`stop` отражаются в `ErrorStage` ошибок и в
счётчиках `poll_count`/`last_poll_work`.

`DriverError` — явные варианты без аллокаций: `ContractMismatch`,
`InvalidDescriptor`, `DuplicateDriver`, `DuplicateDevice`, `RegistryFull`,
`NoMatchingDriver`, `Unsupported`, `ProbeFailed`, `StartFailed`,
`PollFailed`, `StopFailed`, `ResourceConflict`, `ResourceInvalid`,
`ResourceUnavailable`, `HardwareTimeout`, `HardwareFault`, `IoError`,
`DmaError`, `NotImplemented`, `InvalidState`, `NotFound` и др.
`DriverDescriptor` с другой `contract_version` не вызывается:
`ContractMismatch { expected, found }`.

Ёмкости реестра: 64 устройства, 24 драйвера, 12 ресурсов на устройство.
Отсутствие устройств/драйверов — безопасный no-op; отчёт печатает
`devices: none (registry idle, safe)`.

## Машинное обнаружение в `kernel-v3/src/drivers.rs`

### PCI

* Механизм #1: `0xCF8/0xCFC`; сканируются все 256 шин, 32 слота, функции
  по header type bit 7 (multi-function). Отсутствующие слоты (`0xFFFF`)
  пропускаются.
* Читаются VID:PID, class/subclass/prog-if, revision, header type, subsystem
  IDs (для type 0), BAR0..BAR5, interrupt line.
* BAR: 32-битные и 64-битные memory BAR, I/O BAR. Размер определяется
  стандартной пробой записи всех единиц при временно снятом decode с
  восстановлением исходного BAR и команды. Окна > 1 GiB, не степень двойки,
  нулевые и unassigned пропускаются; для type 1 (bridge) BAR не трогаются.
* Для классов, которым нужен bus-master DMA (`01`, `02`, `03`, `04`, `0c`,
  `0d` или vendor `1af4`), добавляется `Dma`-запрос с
  `max_addr = 0` (неизвестное ограничение), а не выдуманный буфер.
* IRQ line из config space (кроме `0` и `0xff`) попадает как совместный
  level-high ресурс.

### ACPI

1. RSDP берётся из UEFI configuration table (`ACPI_20_TABLE_GUID`/ACPI 1.0
   fallback) в `main.rs` до `ExitBootServices`; hint передаётся в
   `BootInfo::acpi_rsdp`. Резервный поиск — EBDA (`0x40E`) и
   `0xE0000..0x100000`.
2. `discover_acpi_early(rsdp_hint)` обязательно вызывается до `vm::init`
   (переключения CR3): после переключения низкие страницы BIOS/ACPI
   (`0xE0000`) не входят в адресное пространство ядра, и обращение к ним
   даёт #PF. Ранний скан кеширует сводку и HID в статическом буфере.
3. Проверяются контрольные суммы RSDP (20/36 байт), XSDT/RSDT, каждого SDT;
   поддерживаются XSDT (64-bit) с fallback на RSDT (32-bit).
4. Из FADT (`FACP`) берётся `X_DSDT`/`DSDT`; сканируются DSDT и SSDT.
5. AML-сканер (ограниченный, не полный интерпретатор) ищет
   `NameOp "_HID"` с DWordConst EISA ID или StringPrefix. Байты EISA ID в
   таблицах прошивки идут в сетевом порядке (`41 d0 0c 0f` = `PNP0C0F`).
   На QEMU/OVMF q35 находятся 9 HID: `PNP0A08`, `PNP0C0F`, `PNP0103`,
   `PNP0A06`, `PNP0303`, `PNP0F13`, `PNP0400`, `PNP0501`, `PNP0B00`.
6. Ограничения: не более 96 записей корневой таблицы, 48 таблиц, 32 HID;
   физические адреса таблиц только ниже 4 GiB (identity map ядра); таблицы
   без контрольной суммы/слишком большие пропускаются с `errors`.

### Встроенные адаптеры и владельцы

Все встроенные таблицы имеют `DriverKind::Adapter`: они не выполняют I/O
сами, а подтверждают, что владелец-подсистема инициализирована. Реальный
обмен остаётся в существующих модулях.

| Драйвер | Правило | Владелец | Когда `Active` | Реальный путь |
|---|---|---|---|---|
| `input-ps2-adapter` | ACPI `PNP0303`, `PNP0F13` | `input` | `Owner::InputPs2` (PS/2/COM1 путь поднят в `init_console`) | `sink`, `ps2`, `ps2_irq` |
| `input-virtio-tablet-adapter` | PCI `1af4:1052`, `1af4:1012` | `input` | `set_tablet_ready(...)` после `tablet.probe` в GUI; active в GUI QEMU | `tablet.rs` + `rustos-virtio-input` |
| `storage-ahci-adapter` | class `01.06.01` (AHCI) | `storage` | `init(fs.is_mounted())` | `storage.rs` AHCI/FAT32 |
| `network-e1000-adapter` | PCI `8086:100e` (QEMU 82540EM) | `nic` | `set_owner_ready(Owner::Network, ...)` после `net_device::init` | `net_device.rs` + `net-device` |
| `audio-hda-adapter` | class `04.03` (HDA) | `audio` | `audio::init` вызывает `set_owner_ready(Owner::Audio, true/false)` | `audio.rs` + `rustos-audio` |
| `capture-class-adapter` | USB class `0e.01/0e.02` (UVC); PCI `04:80` пока не матчится | `capture` | `Owner::Capture` при наличии пути захвата | `capture` (интеграция владельцем) |
| `usb-xhci-adapter` | class `0c.03.30` (xHCI) | `usb` | `Owner::Usb` после `UsbService::probe`; controller active в GUI EPYC+xHCI, устройства не перечислены | `usb.rs` |
| `usb-hid-adapter` | USB class `03:01:01` (boot kbd), `03:01:02` (boot mouse), `03:00:00` | `usb` | `Owner::Usb`; для `HardwareId::Usb` class 03, зарегистрированного после xHCI enumeration | `usb.rs` (poll HID) |
| `wlan-class-adapter` | class `0d.80.00` | `wifi` | `Owner::Wifi` после подтверждения firmware/драйвера | `wifi.rs` |

Если владелец не привязан, устройство остаётся `state=unbound` с
`declined_by=<driver> error=unsupported`; это не сбой и не ложное «работает».
Например, на QEMU с e1000/HDA/xHCI/tablet без соответствующих owners отчёт
показывает эти устройства `unbound` с корректными ресурсами.

## API ядерного адаптера (`kernel-v3/src/drivers.rs`)

* `discover_acpi_early(rsdp_hint: u64)` — до `vm::init`.
* `init(storage_mounted: bool)` — после `storage::mount`, регистрирует
  встроенные адаптеры, PCI/ACPI устройства, выполняет `bind_all` и один
  `poll_all`, печатает отчёт.
* `set_owner_ready(owner: Owner, ready: bool)` — владелец сообщает о
  готовности (до `init` только запоминается; после — rebind и обновлённый
  отчёт). Явный вызов запоминает owner как настроенный, поэтому последующий
  `init` не перетирает намеренный `false`. При переходе `true -> false`
  адаптеры этого owner вызывают `stop` и становятся `Stopped`; при
  `false -> true` они автоматически проходят `restart -> probe/start`.
  `set_tablet_ready(bool)` — сахар для `Owner::InputTablet`. Строка
  диагностики содержит `detached` и `reattached`.
* `register_driver(&'static dyn Driver)` — подключение внешнего драйвера
  (например, из крейта владельца), с немедленным bind, если `init` уже был.
* `register_device(HardwareId, ResourceSet, source) -> Result<usize, DriverError>`,
  `bind_device(index)`, `unbind_device(index)`, `remove_device(index)` —
  горячее добавление/снятие устройств (например, после USB-перечисления или
  переподключения). `register_device` после `init` сразу проходит bind и
  печатает отчёт; неуспешный bind остаётся в записи как `unbound/failed`.
  После `remove_device` тот же `HardwareId` можно зарегистрировать заново.
* `poll() -> (polled, failed)`, `shutdown()` (stop_all), `report()`,
  `write_report_to(&mut dyn fmt::Write)`, `counts()`.
* Для shell-ui: `is_initialized()`, `snapshot_count()`, `snapshot(index) ->
  Option<DeviceSummary>`, `for_each_snapshot(|DeviceSummary| ...)`.
  `DeviceSummary` содержит `id`, `bus`, `vendor_id`, `device_id`, `has_ids`,
  `class/subclass/prog_if`, `state`, `driver`, `owner`, `adapter`, `source`,
  `failure`, `declined_by`. Пустой реестр даёт 0 записей; фиктивных строк нет.
* Для GUI (`feature = "gui"`) доступен готовый адаптер `device_registry()`,
  возвращающий `rustos_gui::system::DeviceRegistry` (пустой, но
  `initialized=true` при нуле устройств; без выдуманных строк). Текущий
  `kernel-v3/src/gui.rs` уже имеет свой `device_snapshot()` поверх
  `for_each_snapshot()` и добавляет отдельно помеченные виртуальные WLAN-строки.

## Input worker contract v1 (bounded rings, ownership, wake/completion)

Архитектурная цель — убрать опрос устройств из GUI (`.wave-mvp/FULL-MULTITHREAD-ARCH.md`).
Минимальная часть контракта опубликована в `drivers/src/bounded.rs` и
`drivers/src/input.rs`; версии — `WORKER_QUEUE_VERSION=1`,
`INPUT_CONTRACT_VERSION=1`, бюджет по умолчанию `DEFAULT_INPUT_BUDGET=64`.

* `Channel<T: Copy, N>` — lock-free bounded SPSC-кольцо с фиксированной
  ёмкостью. `split()` выдаёт уникальные `Producer`/`Consumer` (повторный
  `split()` до drop обоих endpoints — `AlreadyClaimed`); endpoints не `Clone`.
  `QueueError::{Full, Empty, Closed, InvalidCapacity, AlreadyClaimed}` и
  `QueueState::{Empty, Partial, Full, Closed}` явны. Переполнение ничего не
  перезаписывает. `close()` закрывает producer, а consumer сначала дочитывает
  буфер и затем получает `Closed`.
* `AtomicWake`/`WakeSignal` — no_std счётчик wake-поколений (`wake`, `take`,
  `is_pending`), который input worker может заменить scheduler/IPI-реализацией.
* `InputProducer`/`InputConsumer` (`InputChannel<const N: usize>`) — producer
  публикует нормализованные `InputEvent::Key`, `PointerRelative`,
  `PointerAbsolute`, `SyncDropped`; только успешный `publish` увеличивает
  sequence и делает wake. Consumer (input dispatcher worker, **не GUI**) делает
  `dispatcher_turn(budget, sink)`, получает `DrainOutcome { popped,
  budget_exhausted, closed }`; `budget_exhausted` требует новый turn,
  `closed` завершает worker и освобождает DMA.
* Производители: virtio-input уже содержит
  `VirtioInput::poll_into::<N>(&mut InputProducer<'_, N>) ->
  Result<PollEnqueueOutcome, Error>` (публикация `PointerAbsolute`/`SyncDropped`
  с явными `Error::EventQueueFull/EventQueueClosed` после возврата descriptors
  в virtqueue); PS/2 (`ps2::Event`) и USB HID (`usb::Event`) должны вызывать
  `InputProducer::publish` из своих worker-потоков и не опрашиваться из GUI.
  Точные mapping-правила и цикл dispatcher приведены в
  `.wave-mvp/drivers/input-worker-contract.md`.
* Текущее состояние: это **CODE ONLY**-добавление; сборка, host-тесты новых
  модулей и перенос `gui.rs`/PS/2/USB workers ещё не выполнены. До интеграции
  `gui.rs` остаётся legacy polling-цикл, поэтому многопоточный конвейер не
  считается принятым.

## Как добавить поддержку конкретного контроллера

1. Создайте драйвер в зоне владельца (отдельный крейт/модуль) с
   `impl rustos_drivers::Driver`.
2. Опишите `DriverDescriptor`:
   `contract_version = DRIVER_CONTRACT_VERSION`, уникальные `name`/`owner`,
   честный `description`, `kind = Native`, статическую таблицу `matches`.
   Для конкретного контроллера используйте `MatchRule::pci_id(vendor, device)`
   (или `PciClass` с подклассом/prog-if, `UsbClass`, `AcpiHid`). Не
   привязывайтесь к vendor CPU.
3. Реализуйте `probe` без побочных эффектов: проверяйте `HardwareId`/ресурсы
   и возвращайте `Unsupported`, если это не ваш вариант (например, неподходящая
   ревизия или отсутствует обязательный BAR).
4. В `start` проверьте обязательные ресурсы (`first_mmio`, `io_port`, `irq`,
   DMA-запрос), включите memory/bus-master при необходимости, замапьте MMIO
   через инфраструктуру ядра (identity-map окно BAR) и инициализируйте
   устройство. При ошибке верните `DriverError` — реестр вызовет `stop` и
   попробует следующий драйвер.
5. Реализуйте `poll` как неблокирующий шаг (возвращайте объём работы) и
   `stop` с освобождением/остановкой DMA и снятием владения.
6. Если данные уже обслуживает существующий модуль ядра, не дублируйте I/O:
   сделайте адаптер (`DriverKind::Adapter`) и ставьте `Owner`-readiness только
   после успешной инициализации реального пути.
7. Подключение:
   * если драйвер — статический объект в модуле владельца, вызовите
     `crate::drivers::register_driver(&MY_DRIVER)` после инициализации модуля
     (или до `drivers::init`, если объект доступен раньше);
   * если это фасад существующей подсистемы — `set_owner_ready(Owner::..., ..)`
     (или расширьте `Owner`/`MatchRule` в `drivers` и ядерном адаптере).
8. Добавьте host-тесты в свой крейт и QEMU-проверку на своей временной копии;
   в отчёт включайте только реально пройденные сценарии.

Пример скелета:

```rust
use rustos_drivers::{
    Driver, DriverDescriptor, DriverError, DriverKind, HardwareId, MatchRule, ResourceSet,
    DRIVER_CONTRACT_VERSION,
};

struct MyController;
static MY_DRIVER: MyController = MyController;
static MATCHES: &[MatchRule] = &[MatchRule::pci_id(0x1234, 0x5678)];

impl Driver for MyController {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "my-controller",
            owner: "my-subsystem",
            description: "native driver for XYZ controller",
            kind: DriverKind::Native,
            matches: MATCHES,
        }
    }
    fn probe(&self, _id: &HardwareId, res: &ResourceSet) -> Result<(), DriverError> {
        if res.first_mmio().is_none() { return Err(DriverError::Unsupported); }
        Ok(())
    }
    fn start(&self, _id: &HardwareId, _res: &ResourceSet) -> Result<(), DriverError> {
        // map BAR, enable memory/bus-master, init controller
        Ok(())
    }
    fn stop(&self, _id: &HardwareId, _res: &ResourceSet) -> Result<(), DriverError> {
        // quiesce, release DMA/IRQ
        Ok(())
    }
}
```

Регистрация из модуля-владельца:
`crate::drivers::register_driver(&crate::my_controller::MY_DRIVER)`.

## Проверка

* `cargo test --manifest-path drivers/Cargo.toml` — **18 тестов** (6 ACPI +
  12 реестра), успешно в изолированном прогоне до фазы CODE ONLY:
  версии контракта, сопоставление по ID/классам/ACPI/USB,
  CPU-независимость, порядок `probe->start->poll->stop`, fallback после
  `ProbeFailed`/`StartFailed` с вызовом `stop`, `Unsupported`, конфликты
  MMIO/IRQ и совместные IRQ, изоляция ошибок `poll`, `stop_all`,
  restart/remove/дубликаты, `unbind_device`/`unbind_all`, повторный probe
  после `Unsupported` при смене readiness, отсутствие устройств, отчёт и
  валидация ресурсов.
* Изолированная сборка актуального дерева `kernel-v3`:
  `cargo build --target x86_64-unknown-uefi --release --features uefi` и
  `--features uefi,gui` из каталога `kernel-v3` — успешно (конфиг
  `kernel-v3/.cargo/config.toml` с `getrandom_backend="custom"` обязателен
  для GUI-зависимостей); `rustos-drivers` собирается под
  `x86_64-unknown-uefi`. Оба профиля приняты до последующих правок
  `configured_owners`/detach-reattach; их нужно пересобрать в следующей
  последовательной фазе (CODE ONLY запрещает сборки в текущем чате).
* QEMU+OVMF q35, собственные временные образы (snapshot), `-display none`,
  уникальные логи (артефакты в `.wave-mvp/drivers/artifacts/`):
  * `-cpu Haswell` (Intel) и `-cpu EPYC` (AMD), минимальный набор устройств:
    одинаковый результат — 5 PCI + 9 ACPI, active 3 (AHCI + PS/2 клавиатура
    и мышь), `failed=0`, `polled=3`, на shutdown `stopped=3 failed=0
    active_remaining=0`, QEMU exit 0;
  * `-cpu Haswell` с e1000 + ich9-intel-hda + virtio-tablet-pci + qemu-xhci:
    9 PCI + 9 ACPI; корректно определены BAR (включая 64-битный BAR
    virtio-tablet `0x800000000:0x4000`), классы `02.00.00`, `04.03.00`,
    `09.80.00`, `0c.03.30`; без owners устройства `unbound` с
    `declined_by`, active 3, `failed=0`, shutdown `stopped=3`.
  * тот же набор с реальными `net_device::init` и `audio::init` из
    изолированной копии: после `owner-ready network=true` —
    `newly_bound=1 active=4`, `[net] READY`; после `owner-ready audio=true`
    — `newly_bound=1 active=5`; в отчёте `network-e1000-adapter state=active`
    и `audio-hda-adapter state=active`, на shutdown `stopped=5 failed=0
    active_remaining=0`, QEMU exit 0.
  * GUI `--features uefi,gui`, Haswell, e1000 + HDA + virtio-tablet-pci
    (изолированная `QEMU -display none`, `restrict=on`, свой образ):
    `[input] absolute tablet ready`, `owner-ready input-tablet=true`,
    `input-virtio-tablet-adapter state=active`, network/audio active
    (`active=6`, `failed=0`), `sendkey ctrl-q` → `[gui] exit requested` →
    `DRIVERS: stop stopped=6 failed=0 inactive=11`, QEMU exit 0.
  * GUI `--features uefi,gui`, EPYC + e1000 + HDA + virtio-tablet + qemu-xhci:
    десктоп достигнут, `usb-xhci-adapter state=active` (`active=7`), но
    USB-устройства не перечислены (`port 5 enumeration failed: xHCI poll
    timeout`, devices=0) и тестовый монитор не завершил QEMU по ctrl-q;
    это ограничение USB/тестового сценария, не адаптера реестра.
  * **R13 PCI-топология:** `-cpu Haswell`, девять вложенных `pci-bridge`
    (`br0..br8`) и e1000 на `bus=br8, addr=0x3` (шина 9, слот 3, не slot 0):
    реестр нашёл `0000:09:03.0` (`ven=8086 dev=100e class=02.00.00`),
    всего 15 PCI + 9 ACPI, `pci_stored=15`, `pci_errors=0`, BAR0
    `0x81000000:0x20000`, I/O BAR и IRQ; в text-сборке без NIC-owner
    адаптер корректно `unbound/declined`, QEMU exit 0. Лог:
    `.wave-mvp/drivers/artifacts/qemu-haswell-bridge-chain.log`.
  * **UI-снимок:** `gui-smoke.py` на Haswell с e1000 + HDA + virtio-tablet
    прошёл `PASS: status=0` до фазы CODE ONLY; `kernel-v3/src/gui.rs`
    `device_snapshot()` вызывает `for_each_snapshot()` и передаёт строки в
    `Ui::set_devices`; лог `.wave-mvp/drivers/artifacts/qemu-gui-current-haswell.log`.
* Полный текст shell (`run.sh`) на изолированной копии прошёл штатные
  проверки VFS/PE/выключения; новые строки `DRIVERS` не ломают сценарий.
* **Не проверено после CODE ONLY:** последние изменения `CONFIGURED_OWNERS`,
  owner detach/reattach и публичные hotplug-обёртки требуют следующего
  последовательного `cargo test`/UEFI build и QEMU-прогона; в текущем чате
  они не запускались.

## Пробелы и границы применимости

Ниже — то, что контракт **не** делает; это не следует выдавать за
универсальную поддержку:

* **PCI**: только legacy mechanism #1 (`CF8/CFC`), без ECAM/MMCONFIG; нет
  MSI/MSI-X, IOMMU/SMMU, ATS/PASID, SR-IOV, power management и hotplug;
  bridge windows не разбираются (скан всех 256 шин достаточен для QEMU, но
  не заменяет топологию PCIe); type-1 BAR не читаются; resizable BAR и
  окна > 1 GiB пропускаются; BAR sizing кратковременно снимает decode
  (безопасно в однопользовательском ядре, но требует осторожности при
  наличии другого активного владельца).
* **ACPI**: нет полного AML namespace/interpreter; извлекаются только
  константные `_HID` (EISA DWord/String), без `_UID`, `_CID`, `_STA`, `_CRS`,
  `_PRT`, power/resource methods и методов устройств; несколько устройств с
  одинаковым HID сворачиваются в одну запись; таблицы читаются только из
  identity-mapped памяти ниже 4 GiB и только до переключения CR3; лимиты
  96 корневых записей / 48 таблиц / 32 HID; FACS/DSDT-ресурсы не
  транслируются в `ResourceSet`; MADT/MCFG/HPET только фиксируются как
  факты наличия, не разбираются в ресурсы/IRQ-роутинг.
* **Ресурсы**: нет глобального менеджера IRQ/портов/MMIO (конфликты
  проверяются только между активными устройствами реестра; IRQ0/PIC/PIT не
  зарезервированы формально); DMA — только ограничение/запрос или описание
  уже выделенной области, без аллокатора DMA/IOMMU; нет горячего
  перераспределения BAR.
* **Реестр**: фиксированные ёмкости (64/24/12), синхронный single-core
  spinlock, колбэки не должны повторно входить в реестр; нет асинхронного
  probe, выгрузки модулей, suspend/resume и автоматического перезапуска
  после `poll`-ошибки; `Matched`/`Probed` — переходные фазы внутри bind, а не
  хранимые состояния. `configured_owners` сохраняет явный `false` до `init`,
  но если release не сообщает readiness PS/2, сохраняется прежний default
  `InputPs2=true`; отсутствие PS/2 при этом не должно выдаваться за факт.
  Записи `Removed` сохраняют индекс и занимают слот до конца ёмкости (64):
  частые USB reconnect/refresh могут исчерпать реестр; `usb.rs` должен
  учитывать ошибку `register_device` и не выполнять лишние refresh.
* **Адаптеры**: это фасады, реальный I/O остаётся у владельцев. Наличие
  адаптера не означает, что конкретный контроллер уже поддержан:
  `network-e1000-adapter` намеренно покрывает только QEMU e1000 `8086:100e`
  (другие e1000/Realtek/virtio-net останутся unbound до своего драйвера);
  `audio-hda-adapter` — стандартный класс HDA, но реальный звук зависит от
  `audio.rs`; `capture-class-adapter` матчит только UVC USB-классы
  (`0e:01/0e:02`), а PCI `04:80` без отдельного драйвера остаётся unbound
  даже при `Owner::Capture=true`; `capture-class-adapter` и `wlan-class-adapter`
  без readiness/реального драйвера честно unbound; UVC-камера и WLAN на
  физическом/эмулированном оборудовании в этой волне не подтверждены;
  `storage-ahci-adapter` активен только при успешно смонтированном FAT32
  (AHCI без FAT32 остаётся unbound, хотя контроллер может быть обнаружен);
  virtio-tablet активен только после `set_tablet_ready` из GUI;
  `usb-xhci-adapter` подтверждает готовность контроллера. Интеграция
  `UsbDeviceRecord` в registry (`usb.rs::refresh_topology` → `register_device`/
  `remove_device`, интерфейсный `primary_class`) добавлена владельцем `usb`
  в фазе CODE ONLY и ещё не собиралась/не проверялась; до неё USB-устройства
  (`HardwareId::Usb`) не попадали в реестр. `usb-hid-adapter` — фасад над уже
  существующим poll HID; поддержка конкретного HID report определяется
  декодером `usb.rs`, а не одним правилом класса.
* **R13 (drivers/usb):** PCI-поиск вне slot 0, за девятью мостами и на шине
  9 проверен (см. лог). Ввод только через USB после ExitBootServices,
  USB HID-перечисление и физическое переподключение не проверены: в GUI
  qemu-xhci-прогоне контроллер поднялся, но перечисление устройства
  завершилось `xHCI poll timeout`; CODE ONLY интеграция `UsbDeviceRecord` в
  registry требует сборки и QEMU-проверки (включая повтор после reconnect).
* **R18 (drivers/exchange, storage):** слой drivers описывает AHCI через
  класс `01:06:01`, MMIO BAR, IRQ и DMA-запрос, а адаптер активен только
  после успешного mount. Проверка COMRESET, секторов 4 КиБ, GPT и снятия
  диска относится к `storage`/`exchange` и в этой сессии не выполнялась;
  ATAPI, USB-накопители, port multiplier, NCQ, один polling-слот и identity
  DMA при IOMMU не заявлены как поддержанные.
* **R20 (spec/drivers/capture/wifi/audio):** QEMU-модели и физическое
  железо разделены в матрице ниже; физические монитор, Secure Boot,
  микрофон, камера, Wi-Fi и звук в этой сессии не проверялись (нет доступа
  и оборудования), поэтому их статус — «не проверено», а не PASS.
* **R22 (release/drivers):** контракт v1 — single-core polling/single-core
  spinlock; SMP, APIC, MSI/MSI-X, синхронизация между ядрами, TLB shootdown
  до переиспользования кадров, sleep/resume, yield/getpid в этой зоне не
  реализованы и не проверялись; это P2-развитие.
* **Проверка**: реальное физическое железо, hotplug, MSI-X, несколько
  одновременных контроллеров одного класса и не-QEMU прошивки не
  проверялись; Intel/AMD QEMU-модели подтверждают отсутствие зависимости от
  CPU vendor в коде, но не заменяют проверку на реальных машинах.

## Матрица R20: QEMU и физические устройства

| Устройство | QEMU-модель / что проверено | Драйвер/фасад | Физическое железо |
|---|---|---|---|
| PS/2 клавиатура/мышь | q35 `i8042`: ACPI `PNP0303`/`PNP0F13`, adapter active | `input-ps2-adapter` + `sink`/`ps2` | не проверено |
| Virtio tablet | q35 `virtio-tablet-pci`: `1af4:1052`, active после `set_tablet_ready` | `input-virtio-tablet-adapter` + `tablet.rs` | не проверено |
| SATA/AHCI диск | q35 AHCI `8086:2922`, BAR/IRQ/DMA, FAT32 mount, active | `storage-ahci-adapter` + `storage.rs` | не проверено; R18 открыт |
| Ethernet | q35 `e1000` `8086:100e`, active после NIC init; ARP/ICMP — `nic` selftest | `network-e1000-adapter` + `net_device.rs` | не проверено; другие NIC — unbound |
| Звук HDA | q35 `ich9-intel-hda`/`hda-output`, `04.03`, active после `audio::init`; data path `audio` | `audio-hda-adapter` + `audio.rs` | не проверено; запись микрофона не открывалась |
| USB xHCI | q35 `qemu-xhci` `1b36:000d` class `0c:03:30`, controller active; устройства не перечислены (`poll timeout`); USB HID/UVC-регистрация в registry — CODE ONLY, не проверена | `usb-xhci-adapter`, `usb-hid-adapter` + `usb.rs` | не проверено; R13 открыт |
| UVC/камера | класс `0e:01/0e:02` в `MatchRule` поддержан; физическая/эмулированная UVC-камера не перечислена | `capture-class-adapter` (при readiness) + `capture.rs` | не проверено |
| Wi-Fi | PCI `0d:80:00` — правило класса; виртуальная модель Wi-Fi не является WLAN-адаптером | `wlan-class-adapter` + `wifi.rs` | не проверено; firmware/radio не заявлены |
| Монитор / Secure Boot | вне зоны drivers; GOP/ACPI не даёт аппаратной проверки Secure Boot | release/spec | не проверено |
