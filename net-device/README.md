# rustos-net-device — polling-драйвер Ethernet e1000 для RustOS

Самостоятельный `no_std`-пакет для Intel 82540EM-класса e1000 (QEMU
`-device e1000`) с интерфейсом приёма/отправки кадров для сетевого стека.
Внешних crates нет, IRQ/MSI не используются: драйвер работает только polling.

Поддерживаемые PCI ID: `8086:100E` (QEMU e1000 / 82540EM), `8086:100F`
(82545EM), `8086:1004` (82543/82544GC-класс). Устройства e1000e (`10D3`) и
virtio-net этим драйвером не поддерживаются.

## Публичный API

```rust
pub const MTU: usize = 1500;
pub const MAX_FRAME_LEN: usize = 1518; // полный Ethernet II без FCS

pub struct MacAddress(pub [u8; 6]);
pub enum LinkState { Down, Up }

#[derive(Default)]
pub struct DriverStats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_dropped: u64,
    pub tx_errors: u64,
}

pub trait BarMapper {
    unsafe fn map_bar(&self, phys: u64, length: u32) -> Result<*mut u8, Error>;
}

pub trait FrameDevice {
    fn mac(&self) -> MacAddress;
    fn link(&self) -> LinkState;
    fn receive(&mut self, frame: &mut [u8]) -> Result<Option<usize>, Error>;
    fn transmit(&mut self, frame: &[u8]) -> Result<(), Error>;
    fn stats(&self) -> DriverStats;
}

#[repr(C, align(4096))]
pub struct Dma { /* private */ }
impl Dma { pub const fn new() -> Self; }

pub struct NetDevice { /* private */ }
impl NetDevice {
    pub fn probe<M: BarMapper>(
        mapper: &M,
        dma: &'static mut Dma,
    ) -> Result<Option<Self>, Error>;
}
impl FrameDevice for NetDevice { /* ... */ }
```

`Error` реализует `Debug`, `Display`, `Copy`, `Clone`, `PartialEq`, `Eq`:
`MissingBar`, `MmioMapping`, `InvalidDma`, `ResetTimeout`, `InvalidMac`,
`InvalidFrame`, `BufferTooSmall`, `LinkDown`, `TxTimeout`, `DeviceStatus`,
`NoDevice`.

### Контракт кадров и линка

- `receive(out)` неблокирующий: возвращает `Ok(Some(len))` для одного
  полного Ethernet II кадра **без FCS**, `Ok(None)` если RX-кольцо пусто.
  При нехватке `out` кадр отбрасывается, дескриптор перерабатывается и
  возвращается `BufferTooSmall`. Битые/слишком короткие/длинные кадры
  считаются в `rx_dropped`.
- `transmit(frame)` принимает полный Ethernet II кадр без FCS длиной
  `14..=1518`; неверная длина — `InvalidFrame`. Кадр копируется в приватный
  DMA-буфер; кадры короче 60 байт дополняются нулями, `IFCS` добавляет FCS.
  При link down запрос не ставится в очередь и сразу возвращается `LinkDown`.
- На QEMU e1000 TX-завершение занимает микросекунды; ожидание ограничено
  `100_000_000` итераций (`TxTimeout`), это не ожидание сети/таймера.
  При таймауте драйвер пытается сбросить MAC и пересобрать оба кольца; если
  сброс не удался, устройство переходит в неактивное состояние и последующие
  вызовы возвращают `DeviceStatus`.
- `link()` читает аппаратный `STATUS.LU` без сна; после `set_link off/on`
  переинициализация не нужна. `rx_frames`, `tx_frames`, `rx_dropped`,
  `tx_errors` — накопительные счётчики.
- `probe` не трогает неподдерживаемые PCI-функции. Для найденного e1000 он
  сохраняет PCI command, временно включает memory space + bus mastering +
  INTx disable, сбрасывает MAC, читает RAL0/RAH0 (unicast MAC), настраивает
  кольца и `RCTL`/`TCTL`. При ошибке/`Drop` контроллер сбрасывается, а
  исходный PCI command восстанавливается. Без NIC возвращается `Ok(None)`.

### DMA и MMIO

`Dma::new()` — `const`, размер ровно 100 KiB, выравнивание 4096:

- RX ring: 32 дескриптора × 16 байт, буферы по 2048 байт;
- TX ring: 16 дескрипторов × 16 байт, буферы по 2048 байт.

`Dma` должен находиться в стабильной identity-mapped памяти (обычно
`static`), его виртуальный адрес используется как физический DMA-адрес.
`BarMapper::map_bar` получает физический адрес 128 KiB BAR0 и должен вернуть
живой CPU-указатель MMIO. Ядро реализует его через
`AddressSpace::identity_map_range(..., WRITABLE | NO_EXECUTE | CACHE_DISABLE)`
и проверку `translate(page) == Some(page)`.

## Адаптер ядра

`kernel-v3/src/net_device.rs` владеет статическими `Dma` и `Option<NetDevice>`
и реализует `BarMapper` поверх таблиц страниц ядра. Публичные функции:

```rust
pub fn init(space: &mut AddressSpace<&mut FrameAllocator<'static>>) -> bool;
pub fn is_available() -> bool;
pub fn mac() -> Option<[u8; 6]>;
pub fn link() -> LinkState;
pub fn receive(frame: &mut [u8]) -> Result<Option<usize>, Error>;
pub fn transmit(frame: &[u8]) -> Result<(), Error>;
pub fn stats() -> DriverStats;
```

`init` вызывается один раз после `ExitBootServices`, перехода на CR3 ядра и
`storage::mount`. Отсутствие/ошибка NIC не блокирует загрузку; в COM1/консоль
печатается `[net] READY ...` либо `[net] NIC ...`. Все вызовы выполняются из
одного (главного/GUI) потока. Сетевой стек получает кадры через `receive` и
отправляет через `transmit`; для своего `Link` он переводит `LinkState::Up`
в `link_up() == true`, `Error::LinkDown` в `NoLink`, а `Ok(())` в `Sent`.

Интеграция с общим API `drivers`: release вызывает
`drivers::set_owner_ready(Owner::Network, network_ready)`; встроенный
`NetworkE1000Adapter` в `kernel-v3/src/drivers.rs` после этого связывает
PCI `8086:100E` с именем `network-e1000-adapter` (owner `nic`, kind
`adapter`). При отсутствии NIC readiness остаётся `false`, устройство не
появляется/не притворяется активным.

## QEMU network (`vm/network.sh`)

`vm/network.sh` только формирует массив `RUSTOS_NET_ARGS` (и описание
`RUSTOS_NET_DESC`) и не вызывает `ip`/`brctl`/`nmcli`/`sudo`, не меняет
сетевые настройки хоста.

| `RUSTOS_NET_MODE` | Аргументы QEMU | Назначение |
|---|---|---|
| `nat` (по умолчанию) | `-netdev user,id=net0 -device e1000,netdev=net0` | user-mode NAT через текущую сеть ПК; без `hostfwd` |
| `off` / `none` | `-net none` | без NIC |
| `bridge` | `-netdev bridge,id=net0,br=$RUSTOS_NET_BRIDGE -device e1000,netdev=net0` | явно указать уже настроенный bridge |
| `tap` | `-netdev tap,id=net0,ifname=$RUSTOS_NET_TAP,script=no,downscript=no -device e1000,netdev=net0` | явно использовать уже созданный TAP, без скриптов |

Для `bridge` проверяется существование `/sys/class/net/<name>/bridge`, для
`tap` — `/sys/class/net/<name>/tun_flags`; имена валидируются. Ошибка выбора
завершает запуск понятным сообщением. `vm/run-rustos-vm.sh` уже source'ит
скрипт: интерактивный запуск по умолчанию получает NAT, `--headless` — `off`
если `RUSTOS_NET_MODE` не задан явно. `-net none` остаётся только для
явного off/headless.

Примеры:

```sh
vm/run-rustos-vm.sh image                         # интерактивно, NAT
RUSTOS_NET_MODE=off vm/run-rustos-vm.sh --headless
RUSTOS_NET_MODE=nat vm/run-rustos-vm.sh --headless
RUSTOS_NET_MODE=bridge RUSTOS_NET_BRIDGE=br0 vm/run-rustos-vm.sh image
RUSTOS_NET_MODE=tap RUSTOS_NET_TAP=tap0 vm/run-rustos-vm.sh image
```

## Проверка и воспроизводимость

```sh
cd net-device
./test.sh            # host tests + UEFI check + vm/network.sh contract
./run.sh             # test.sh + UEFI selftest build + живой QEMU e1000 smoke
```

`selftest/drive_qemu.py` создаёт уникальный `TemporaryDirectory`, поднимает
OVMF/q35 с `-display none -monitor none` и e1000 user-NAT, без физических
дисков и без выхода во внешнюю сеть. Гость (standalone UEFI app) отправляет
ARP и ICMP echo на шлюз slirp `10.0.2.2`, проверяет ответ, затем хост через
QMP `set_link net0 off` отключает линк: гость обязан увидеть Down и получить
`Error::LinkDown` на TX; после `set_link net0 on` гость повторяет ARP/ICMP и
ещё 40 ping-пар, переполняя RX-кольцо (32) и TX-кольцо (16) несколько раз.
Лог последнего прогона: `artifacts/qemu-e1000-selftest.log`.

Фактический результат (Rust 1.98.1, QEMU 10.2.1, OVMF):

```
[net] READY mac=52:54:00:12:34:56 link=Up
[net-selftest] PHASE1 OK arp+icmp rx_frames=2 tx_frames=2
[net-selftest] LINK DOWN
[net-selftest] TX_LINK_DOWN_REJECTED
[net-selftest] LINK UP
[net-selftest] RECOVERED arp+icmp+ring41 rx_frames=44 tx_frames=44 rx_dropped=0 tx_errors=0
[net-selftest] dropped (reset + PCI command restored)
NET DEVICE SELFTEST OK
PASS: QEMU e1000 user-NAT ARP/ICMP, QMP link down/up via net0, TX rejected while down, ARP/ICMP recovered
```

`test.sh` проверяет 6 host-тестов (PCI config/BAR/ID, DMA layout, длины и
padding кадров, MAC) и контракт `vm/network.sh` для всех режимов, включая
ошибки. Для kernel-интеграции есть
`selftest/kernel_smoke.py --kernel <efi>`: он собирает временный GPT/FAT32
образ штатным `kernel-v3/tools/mkdisk.py`, загружает его с e1000 user-NAT и
ждёт `[net] READY` и активный `network-e1000-adapter` в отчёте drivers.
Флаги `--require-net-stack` и `--exercise-link` дополнительно проверяют
реальный DHCP/IPv4-обмен через `net-stack` и переключение линка QMP
`set_link` down/up; `--absent-nic` проверяет безопасную загрузку с `-net none`.

Интеграционный прогон в изолированной копии **актуального live-дерева**
полного kernel-v3 release (`--features uefi,gui`, снимок 15:21, без патчей)
прошёл:

- `cargo build --release --target x86_64-unknown-uefi --features uefi,gui` —
  успешно (предупреждения относятся к соседним незавершённым модулям);
- QEMU q35 + OVMF + `e1000` user NAT (`snapshot=on` для временного образа):
  ```
  [net] READY driver=e1000 mac=52:54:00:12:34:56 link=up max_frame=1518
  DRIVERS: owner-ready network=true detached=0 newly_bound=1 active=4 unbound=11 failed=0
  [02] pci 0000:00:02.0 ven=8086 dev=100e ... state=active driver=network-e1000-adapter owner=nic kind=adapter polls=0 work=0 resources=mmio:0x81080000:0x20000,...
  ```
  общий отчёт: `devices=15 active=4 (adapters=4) failed=0 unbound=11`.
- лог: `artifacts/kernel-integrated-e1000.log`; артефакт net-only:
  `artifacts/kernel-net-only.log`.
- запуск `--require-net-stack --exercise-link` (тот же EFI):
  ```
  [net] stack init mode=dhcp nic=yes mac=52:54:00:12:34:56
  [net] link up mac=52:54:00:12:34:56
  [net] dhcp discover
  [net] dhcp request
  [net] ipv4 ip=10.0.2.15 prefix=24 mask=255.255.255.0 gateway=10.0.2.2 dns0=10.0.2.3 dns1=none
  [net] dhcp bound ip=10.0.2.15 mask=255.255.255.0 gateway=10.0.2.2 dns0=10.0.2.3 dns1=none lease_ms=86400000 ...
  [net] link down
  [net] link up mac=52:54:00:12:34:56
  [net] dhcp renew
  PASS: integrated kernel e1000 + drivers active + net-stack DHCP/IPv4 exchange + QMP link down/up
  ```
  Это реальный двусторонний обмен кадрами через `e1000` и `KernelLink`:
  Discover/Request отправлены драйвером, Offer/ACK приняты и разобраны
  `rustos-net-stack`, после link down/up стек снова увидел линк и запросил
  renewal. Лог: `artifacts/kernel-net-stack-e1000.log`.
- запуск `--absent-nic` (`-net none`): `[net] NIC none (supported e1000 not
  present)`, `[net] stack init mode=dhcp nic=no`,
  `[gui] desktop ready`, без PANIC; сетевой адаптер отсутствует в registry.
  Лог: `artifacts/kernel-no-nic.log`.

В текущем `kernel.rs` `drivers::init` вызывается раньше `net_device::init`:
первый `probe` получает `Owner::Network=false` и clean `Unsupported`, а после
`set_owner_ready(Network, true)` обновлённый `rustos-drivers` повторяет clean
decline для `Unbound` и привязывает адаптер (`newly_bound=1`). Поэтому
перенос порядка не обязателен; `.wave-mvp/nic/patches/reorder-net-init-before-drivers.patch`
оставлен лишь как необязательная косметика.

## Ограничения и честный статус

- Проверен реальный QEMU e1000; физическое железо e1000 и QEMU
  `e1000-82544gc`/`e1000-82545em` модели не запускались.
- Внешний выход через NAT в автотесте намеренно не проверялся (правила волны
  запрещают отправлять данные наружу); двусторонний обмен доказан с
  NAT-шлюзом `10.0.2.2`. NAT настроен на использование текущей сети хоста
  без `hostfwd`.
- Bridge/TAP режимы проверены на формирование аргументов и валидацию
  read-only sysfs; реальное подключение к bridge/TAP требует заранее
  настроенного и разрешённого пользователю интерфейса хоста и в этом
  окружении не проверялось.
- Драйвер однопоточный, TX синхронный по завершению аппаратного слота; API
  `FrameDevice` не является `Send`/`Sync` и не рассчитан на конкурентные
  вызовы из разных потоков.
