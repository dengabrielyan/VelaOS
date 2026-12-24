# `rustos-process-vm`

Менеджер виртуальной памяти процесса для RustOS: `reserve` / `commit` /
`decommit` / `release` на 4-КиБ страницах поверх **настоящих** 4-уровневых
таблиц страниц и физических фреймов `rustos-memory-core::paging`.

Библиотека:

* строго `#![no_std]`, без `alloc`/heap и без сторонних зависимостей;
* зависит только от локального path-крейта `../kernel-v3/memory-core`;
* не меняет `kernel-v3` и не подменяет таблицы страниц словарём: каждое
  отображение — реальный PTE, каждое выделение — реальный фрейм через
  `FrameProvider`, каждая очистка — реальный `unmap_page` + `free_frame`.

## Файлы

| Путь | Назначение |
|---|---|
| `Cargo.toml` | библиотека `rustos-process-vm`, зависимость `rustos-memory-core = { path = "../kernel-v3/memory-core" }` |
| `src/lib.rs` | весь публичный API и реализация |
| `tests/host_vm.rs` | 24 host-теста с выровненным провайдером, реальными таблицами, отравленными фреймами и журналом TLB/free |
| `tests/contracts.rs` | строгий контракт `release_reservation`/`MEM_RELEASE` (частичный decommit, неверные база/размер), исчерпание 64 VMA и откат, сохранение общих supervisor-ветвей PML4 |
| `uefi-smoke/` | отдельный автономный UEFI-стенд для QEMU smoke с переключением live CR3 |
| `run-uefi-smoke.sh` | воспроизводимый запуск UEFI smoke в QEMU/OVMF |
| `uefi-cpl3-smoke/` | отдельный UEFI-стенд: настоящий CPL3, аппаратные #PF на guard/RO/NX, восстановление и следующий процесс |
| `run-cpl3-smoke.sh` | воспроизводимый запуск CPL3 smoke в QEMU/OVMF (уникальный temp-каталог) |

## Контракт API

### Арена и диапазоны

```rust
pub const PAGE_SIZE: u64 = 4096;
pub const USER_SPACE_LIMIT: u64 = 0x0000_8000_0000_0000; // исключающая граница
pub const DEFAULT_ARENA_START: u64 = 0x0000_0000_0001_0000;
pub const DEFAULT_ARENA_END: u64 = USER_SPACE_LIMIT;
pub const DEFAULT_MAX_VMAS: usize = 64;
```

`VmConfig { arena_start, arena_end }` задаёт арену виртуальных адресов.
Обе границы выровнены на 4 КиБ, `arena_start < arena_end`, арена целиком
лежит в нижней канонической половине (`arena_end <= USER_SPACE_LIMIT`).
Адрес `0` не является допустимым явным hint: `reserve(0, len, ...)` означает
автоматическое first-fit размещение от `arena_start`.

Для любого диапазона `(addr, len)` проверяются, до любых изменений таблиц:

1. `len != 0` — иначе `VmError::InvalidLength`;
2. `len % 4096 == 0` и `addr % 4096 == 0` — иначе `NotPageAligned`;
3. `addr + len` без переполнения `u64` — иначе `AddressOverflow`;
4. `addr` и последний байт `addr + len - 1` каноничны — иначе `NonCanonical`;
   поэтому диапазон `[0x7FFF_FFFF_F000, USER_SPACE_LIMIT)` разрешён, а
   диапазон, заходящий за `USER_SPACE_LIMIT`, отклоняется;
5. весь диапазон внутри арены — иначе `OutsideArena`.

Явный непустой `addr_hint` в `reserve`/`reserve_stack` — точный адрес, без
округления: при пересечении с существующим VMA возвращается `Overlap`.
Автоматическое размещение ищет первый свободный промежуток (`ArenaExhausted`,
если его нет).

### Защита страниц и W^X

```rust
pub struct Prot(u8);
pub const Prot::NONE;         // только для Reserved/Guard, commit отвергает
pub const Prot::READ;         // RO + NX
pub const Prot::READ_WRITE;   // RW + NX
pub const Prot::READ_EXECUTE; // RO + X
```

`Prot::validate()`:

* неизвестные биты или отсутствие `READ` -> `InvalidProtection`;
* `WRITE | EXECUTE` -> `WxViolation` (проверяется до требования `READ`);
* допустимы только `READ`, `READ_WRITE`, `READ_EXECUTE`.

`commit` всегда ставит листовой PTE с `PRESENT | USER`; для `READ_WRITE`
добавляется `WRITABLE` и `NO_EXECUTE`; для `READ` — `NO_EXECUTE` без
`WRITABLE`; для `READ_EXECUTE` — ни `WRITABLE`, ни `NO_EXECUTE`. Таким
образом, ни один лист не может быть одновременно writable и executable.
Промежуточные таблицы получают `PRESENT | WRITABLE` и `USER`, если запрошен
`USER` (поведение `AddressSpace`).

`NO_EXECUTE` в PTE действует только при включённом `EFER.NXE`; библиотека
не включает NXE (это делает интегратор/стенд до использования таблиц).

### VMA и операции

Внутри `ProcessVm<F, const MAX_VMAS: usize = 64>` хранится отсортированный
массив непересекающихся сегментов `VmaInfo { start, len, state, kind, prot }`:

* `VmState`: `Reserved` (нет PTE и фреймов), `Committed` (есть PTE и
  zero-initialized фреймы), `Guard` (страница-ловушка стека, нет PTE);
* `VmKind`: `Private`, `Image`, `Stack`, `Shared` (метаданные; `Shared`
  сейчас тоже получает приватные фреймы);
* соседние сегменты с одинаковыми `(state, kind, prot)` сливаются, кроме
  `Guard`: guard-страницы никогда не сливаются, чтобы каждая стековая
  резервация сохраняла отдельную guard-страницу.

`MAX_VMAS` — const-generic параметр, значение по умолчанию 64. Heap не
используется; при нехватке слотов возвращается `OutOfVmaSlots` до изменения
таблиц/фреймов. Разбиения и слияния VMA выполняются in-place.

#### `reserve(addr_hint, len, kind) -> Result<VmRange, VmError>`

Создаёт VMA в состоянии `Reserved`, без фреймов, без PTE и без TLB-вызовов.
При `addr_hint == 0` — first-fit; при ненулевом — точный адрес. Проверяет
диапазон, пересечения и вместимость VMA.

#### `commit(addr, len, prot, tlb) -> Result<VmRange, VmError>`

Требует, чтобы `[addr, addr + len)` был полностью и непрерывно покрыт
`Reserved`-сегментами (один или несколько). Ошибки до изменений:

* `GuardPage` — диапазон задевает guard-страницу;
* `AlreadyCommitted` — уже есть `Committed`-страница;
* `NotReserved` — дырка/непокрытый диапазон;
* `AlreadyMapped` — в реальных таблицах уже есть PTE (preflight);
* `OutOfVmaSlots` — не хватает слотов под разбиение границ;
* `InvalidProtection` / `WxViolation`.

Для каждой страницы по порядку:

1. `frames_mut().alloc_frame()` -> при `None` ошибка `OutOfFrames`;
2. проверка выравнивания и ширины физ. адреса (`InvalidFrame`);
3. обнуление всех 4096 байт по `phys_offset + phys` (для `with_config`
   `phys_offset == 0`, то есть identity mapping; для
   `with_config_and_phys_offset` — заданное смещение);
4. `AddressSpace::map_page(virt, phys, flags)`;
5. `tlb.flush_page(virt)`.

При любой ошибке на шагах 1–4 вызывается откат: все уже отображённые в этом
вызове страницы снимаются через `unmap_page`, для каждой вызывается
`tlb.flush_page(virt)`, затем освобождается её data-фрейм; пустые нижние
таблицы освобождает сам `unmap_page`. Метаданные VMA при неудачном `commit`
не меняются. Если откат сам не смог освободить/снять страницу, возвращается
`RollbackFailed(PagingError)` вместо исходной ошибки.

После успешного отображения всех страниц VMA разбиваются по границам
диапазона, выбранные куски получают `Committed` и `prot`, соседние
одинаковые куски сливаются. Возвращается `VmRange { start, len }`.

Порядок TLB при успехе: ровно один `flush_page(virt)` на страницу после
установки PTE. При откате: `flush_page` после каждой успешной map-страницы,
затем ещё один `flush_page` после unmap в откате и только потом `free_frame`.

#### `decommit(addr, len, tlb) -> Result<VmRange, VmError>`

Требует полного покрытия `Committed`-сегментами; дырка, `Reserved` или
`Guard` -> `NotCommitted`. До изменений проверяются слоты VMA и наличие
реальных PTE (`MappingMismatch` при расхождении).

Для каждой страницы:

1. `AddressSpace::unmap_page(virt)` (очищает PTE и освобождает ставшие
   пустыми PT/PD/PDPT);
2. `tlb.flush_page(virt)`;
3. `free_frame(phys)` возвращает data-фрейм провайдеру.

После этого диапазон переводится в `Reserved` с `Prot::NONE` (kind
сохраняется), соседние `Reserved` одного kind сливаются. Резервация
сохраняется для повторного `commit` или `release`.

#### `release(addr, len) -> Result<VmRange, VmError>`

Удаляет только уже деактивированные сегменты (`Reserved` и/или `Guard`).
Если в диапазоне есть `Committed` — `StillCommitted` без изменений.
Диапазон может пересекать несколько смежных `Reserved`/`Guard` сегментов
(например, вся стековая резервация после `decommit` usable-части) или
часть `Reserved`-сегмента; при удалении середины остаются два сегмента с
настоящей дыркой, через которую соседние VMA не сливаются.

`release` не меняет PTE и поэтому **не вызывает TLB** (все страницы уже
декоммичены). Повторный `release` по дырке/отсутствующему диапазону ->
`NotReserved`.

#### `release_reservation(addr, len) -> Result<VmRange, VmError>`

Строгая часть контракта Windows `MEM_RELEASE`: диапазон обязан начинаться и
заканчиваться на границах VMA и не может разрезать Reserved-сегмент. Поэтому
после `decommit` части резервации и последующего `decommit` остальных страниц
вся исходная резервация освобождается, а неверная база/частичный размер
возвращают `NotReserved` без изменения VMA и таблиц. Фронтенд Win32
дополнительно обязан проверять `lpAddress == base` исходного `VirtualAlloc` и
`dwSize == 0`; смешение с мягким `release` не требуется.

### Стек и отдельная guard page

```rust
pub fn reserve_stack(addr_hint, stack_pages) -> Result<StackRegion, VmError>;
pub fn commit_stack(&mut self, stack: &StackRegion, tlb: &mut dyn TlbFlush) -> Result<(), VmError>;
```

`StackRegion { reservation, guard, usable }`:

* `reservation` — `(stack_pages + 1) * 4096` байт;
* `guard` — **нижняя** отдельная страница 4 КиБ, состояние `Guard`,
  kind `Stack`, без PTE; её нельзя закоммитить (любой `commit`, задевающий
  guard, возвращает `GuardPage`);
* `usable` — `stack_pages * 4096` байт непосредственно выше guard-страницы,
  растёт вниз в сторону guard.

`commit_stack` проверяет структуру `StackRegion` (включая checked-арифметику
и отсутствие переполнений), проверяет, что guard всё ещё существует как
`Guard`-VMA, и коммитит `usable` как `READ_WRITE` (RW + NX). Устаревший
`StackRegion` или повреждённая структура -> `InvalidStackRegion`.
`reserve_stack(0, stack_pages)` требует два слота VMA; `stack_pages == 0` ->
`InvalidLength`, переполнение -> `AddressOverflow`.

### Завершение процесса и баланс фреймов

```rust
pub fn destroy(self, tlb: &mut dyn TlbFlush) -> Result<(), VmError>;
```

`destroy`:

1. проходит все `Committed`-сегменты, для каждой страницы вызывает
   `unmap_page`, затем `tlb.flush_page(virt)`, затем `free_frame(phys)`;
2. `AddressSpace::unmap_page` сам освобождает опустевшие PT/PD/PDPT;
3. вызывает `tlb.flush_all()`;
4. освобождает PML4-фрейм через `free_frame(pml4_phys())`;
5. возвращает первую ошибку, если она была, иначе `Ok(())`.

После успешного `destroy` у провайдера не остаётся ни data-фреймов, ни
таблиц, ни PML4. `Drop` делает best-effort очистку с `NoTlbFlush`, если
`destroy` не был вызван; это допустимо только для неактивного адресного
пространства. Перед `destroy`/`Drop` активного пространства необходимо
переключить CR3 на другое адресное пространство.

### TLB-контракт

```rust
pub trait TlbFlush {
    fn flush_page(&mut self, virt: u64);
    fn flush_all(&mut self);
}
pub struct NoTlbFlush; // no-op, только для неактивного пространства
```

Библиотека **никогда** сама не выполняет `invlpg` и не пишет CR3. Она
вызывает переданный hook строго так:

| Операция | Вызовы TLB |
|---|---|
| `reserve`, `reserve_stack`, `release` | нет (PTE не меняются) |
| `commit` успех | `flush_page(virt)` после `map_page` каждой страницы |
| `commit` откат | `flush_page(virt)` после `unmap_page` каждой откатываемой страницы, **до** `free_frame(data)` |
| `decommit` | `flush_page(virt)` после `unmap_page`, **до** `free_frame(data)` |
| `destroy` | `flush_page(virt)` после каждого `unmap_page`, **до** `free_frame(data)`; затем `flush_all()` **до** `free_frame(pml4)` |

Обязанности вызывающего:

* `NoTlbFlush` допустим только когда это адресное пространство не активно
  ни на одном CPU (host-тесты, пассивная сборка таблиц, после переключения
  CR3 прочь).
* Если CR3 указывает на это пространство, реализация `flush_page` должна
  выполнить локальный `invlpg` (и SMP shootdown всем CPU с этим PML4), а
  `flush_all` — инвалидацию всех трансляций (например reload CR3 +
  shootdown).
* Важное ограничение `AddressSpace::unmap_page`: он освобождает опустевшие
  PT/PD/PDPT **до возврата** из `unmap_page`, то есть до вызова
  `flush_page`. Поэтому между `unmap_page` и синхронным `flush_page`
  нельзя допускать повторного использования освобождённых фреймов или
  конкурентного обхода таблиц; `ProcessVm` сам не выделяет фреймы в этом
  окне (data-фрейм освобождается уже после flush). Вызывающий должен
  обеспечивать кворум/SMP-shootdown и запрет конкурентной раздачи фреймов
  на время операции.
* Перед `destroy` активного пространства нужно переключить CR3 прочь:
  `destroy` вызывает `flush_all` перед освобождением PML4, но после
  возврата из `destroy` старый CR3 уже недействителен.

`address_space()` даёт только `&AddressSpace<F>`; мутабельного доступа к
таблицам в обход VMA нет.

## Ошибки

`VmError` (все варианты `Copy + Debug + PartialEq + Eq + Display`):

`InvalidArena`, `InvalidLength`, `NotPageAligned`, `AddressOverflow`,
`NonCanonical`, `OutsideArena`, `ArenaExhausted`, `InvalidProtection`,
`WxViolation`, `Overlap`, `NotReserved`, `AlreadyCommitted`, `NotCommitted`,
`StillCommitted`, `GuardPage`, `InvalidStackRegion`, `OutOfVmaSlots`,
`OutOfFrames`, `AlreadyMapped`, `MappingMismatch`, `InvalidFrame`,
`Paging(PagingError)`, `FreeFrame(PagingError)`, `RollbackFailed(PagingError)`.

## Проверка

### Воспроизводимые команды

Из корня репозитория `rustos`:

```bash
# 1. Host-тесты с настоящими таблицами и выровненным провайдером
cargo test --manifest-path process-vm/Cargo.toml

# 2. Сборка no_std-библиотеки под UEFI target
cargo build --manifest-path process-vm/Cargo.toml --target x86_64-unknown-uefi

# 3. Автономный UEFI/QEMU smoke с live CR3 (свой временный каталог,
#    -display none, -net none, snapshot=on, без физических дисков)
./process-vm/run-uefi-smoke.sh

# 4. Автономный CPL3 #PF smoke: guard / RO / NX + восстановление + следующий процесс
./process-vm/run-cpl3-smoke.sh

# 5. Только новые регрессии строгого MEM_RELEASE, 64 VMA и общих PML4-ветвей
cargo test --manifest-path process-vm/Cargo.toml --test contracts
```

### Подтверждённые результаты

На момент сдачи (rustc/cargo 1.98.1, x86_64, OVMF/QEMU установлены в
окружении):

* `cargo test --manifest-path process-vm/Cargo.toml` — **24 passed в
  `tests/host_vm.rs` + 5 passed в `tests/lifecycle.rs` + 3 passed в
  `tests/contracts.rs`** (все прогоны выполнялись до code-only фазы; после
  неё добавить/перепроверить новые файлы в общей последовательной сборке).
  Покрыто: валидация длины/выравнивания/каноничности/переполнения/арены;
  пересечения и first-fit; RO/RW/RX/NX/USER и W^X; нулевая инициализация
  отравленных (`0xA5`) и повторно используемых фреймов; соседние страницы
  с разными защитами; частичные commit/decommit/release и слияние/дырки;
  guard page стека и `commit_stack`; исчерпание фреймов на всех ранних
  стадиях (PML4, data, PDPT/PD/PT, вторая страница, граница 2 МиБ);
  откат с проверкой освобождения data/таблиц/PML4 и порядка TLB до free;
  освобождение таблиц в нескольких PML4-слотах; 40 циклов с точным
  балансом фреймов; `phys_offset != 0`; best-effort `Drop`; строгий
  `release_reservation` после частичного decommit; 64 VMA; shared PML4.
* `cargo build --manifest-path process-vm/Cargo.toml --target
  x86_64-unknown-uefi` — успешно.
* `./process-vm/run-uefi-smoke.sh` (прогон до code-only фазы) —
  **`PROCESS-VM UEFI SMOKE OK`**.
  Ключевые строки последнего прогона (адреса зависят от OVMF):

  ```text
  pool: base 0xde42000, 256 frames (1024 KiB EfiLoaderCode)
  EFER.NXE: 0xd00 -> 0xd00
  old CR3: 0xf801000
  PML4 physical: 0xde42000 (live frames 1)
  W^X rejection: OK
  image: 0x1000..0x4000, RO/RW/RX frames [233058304, 233074688, 233078784]
  stack: guard 0x4000, usable 0x5000..0x7000 (RW+NX), guard unmapped
  3 table cycles: frame balance preserved
  bridge page under old CR3: executable, probe OK
  trampoline: 64 bytes copied to 0xdf32000
  live CR3 test: CR4 0x668 -> 0x668 (mask 0x300000), result 0x10101
  live CR3: loaded 0xde42000, verified CR3, zero page and marker 0x525553544f535056 via 0x2000->0xde47000, restored 0xf801000
  destroy: 23 allocations, 23 frees, 0 live frames (PML4 included)
  PROCESS-VM UEFI SMOKE OK
  ```

  `result 0x10101` означает: `mov r10, cr3` под процессным CR3 совпал с
  `pml4_phys()` (бит 0), страница данных была нулевой до записи (бит 16),
  запись маркера и чтение обратно через живое отображение совпали (бит 8).
  После возврата trampoline CR3 восстановлен в `0xf801000`, маркер виден в
  физическом фрейме через старую identity-таблицу.

UEFI smoke использует собственный стенд `uefi-smoke/`: свой пул из 256
страниц `EfiLoaderCode`, свой провайдер с отравлением фреймов, свою
реализацию `TlbFlush` (`invlpg` + reload CR3), bridge-страницу, отображённую
identity и RX одновременно в старом и процессном CR3, и позиционно-
независимый trampoline. Скрипт создаёт уникальный `mktemp` каталог,
работает с `fat:ro` ESP и `snapshot=on` (QEMU vvfat не допускает `rw`
одновременно с read-only snapshot), `-display none`, `-net none`, без
`/dev/sd*` и внешних томов; временный каталог удаляется по `trap`.

`uefi-cpl3-smoke/` — отдельный стенд для R03: после `ExitBootServices` он
строит собственные identity-таблицы в `AddressSpace`, для каждого случая
создаёт новый `ProcessVm`, копирует в дочерний корень общую supervisor-ветвь
родителя и переключает CR3. Настоящая ring-3 программа проверяет запись в
guard-страницу стека (ожидается `#PF` error `0x6`), запись в RO+NX страницу
(`0x7`) и выборку инструкции из RW+NX страницы (`0x15`); после каждого
аппаратного `#PF` обработчик фиксирует vector/error/CR2/RIP/CS/CPL,
возвращается в ring 0, уничтожает дочерний VM с проверкой точного баланса
фреймов и сохранности общей ветви, затем запускает следующий процесс. Последний
процесс пишет маркер в RW-страницу и завершается через DPL3 `int 0x80`.
Сборка и QEMU-прогон этого нового стенда **не выполнялись в code-only
фазе**; команда проверки: `./process-vm/run-cpl3-smoke.sh` (ожидаемый маркер
`PROCESS-VM CPL3 SMOKE OK`).

## Схема подключения

### Текущая зависимость

Сейчас:

```text
rustos-process-vm  --path ../kernel-v3/memory-core-->  rustos-memory-core
```

`rustos-process-vm` использует только публичные элементы
`rustos_memory_core::paging`:

* `AddressSpace` (`new`, `new_with_phys_offset`, `pml4_phys`, `frames`,
  `frames_mut`, `map_page`, `unmap_page`, `is_mapped`, `translate`,
  `translate_full`);
* `FrameProvider`, `PageFlags`, `PagingError`, `Translation`, `PAGE_SIZE`,
  `PHYS_ADDR_MASK`, `is_canonical`.

Цикла Cargo больше нет: `rustos-kernel-v3` зависит от `rustos-process-vm`,
а тот — от самостоятельного пакета `rustos-memory-core` (path
`../kernel-v3/memory-core`), не от `rustos-kernel-v3`. При переносе или
расширении `paging.rs` нельзя снова добавлять обратную зависимость
`rustos-memory-core -> rustos-process-vm` или `rustos-process-vm -> rustos-kernel-v3`.

Подключение из отдельного крейта/бинарного стенда (не из пакета
`rustos-kernel-v3`):

```toml
[dependencies]
rustos-process-vm = { path = "../process-vm" }
rustos-kernel-v3  = { path = "../kernel-v3" } # только если нужны PageFlags/Translation/FrameProvider напрямую
```

В `kernel-v3` при этом никакие `Cargo.toml`, `lib.rs` или `paging.rs` не
меняются.

### Нециклический путь при переносе paging в общую библиотеку

1. Вынести `paging.rs` (и нужные для него типы `FrameProvider`,
   `PageFlags`, `PagingError`, `Translation`, `PAGE_SIZE`,
   `PHYS_ADDR_MASK`, `is_canonical`) в общий no_std-крейт без зависимостей,
   например `rustos-paging` (или в существующий `rustos-mm`, если он
   станет общим).
2. В `rustos-kernel-v3` подключить общий крейт и либо импортировать типы
   оттуда, либо оставить `pub mod paging { pub use rustos_paging::*; }`
   как совместимый re-export. Реализация `FrameProvider` для
   `FrameAllocator` может остаться в `kernel-v3` или переехать вместе с
   аллокатором.
3. В `process-vm/Cargo.toml` заменить `rustos-kernel-v3 = { path =
   "../kernel-v3" }` на зависимость от общего крейта, а в начале
   `process-vm/src/lib.rs` заменить один `use rustos_kernel_v3::paging::{...}`
   на путь общего крейта.
4. После этого `rustos-kernel-v3` (или отдельный `rustos-proc`, который
   зависит и от paging, и от `rustos-process-vm`) может добавить
   `rustos-process-vm` в зависимости **без цикла**:

```text
rustos-proc / kernel binary
   ├── rustos-kernel-v3 (или только shared paging + свои подсистемы)
   └── rustos-process-vm
          └── shared paging crate   (НЕ rustos-kernel-v3)
```

Пока paging не вынесен, единственный нециклический вариант для кода вне
`kernel-v3` — отдельный крейт/бинарь, верхний уровень которого зависит от
обоих (именно так устроен `uefi-smoke`).

### Реализация TLB в ядре

В `kernel-v3` `arch::invlpg`/`read_cr3`/`write_cr3` находятся в приватном
модуле бинарного крейта, поэтому hook реализуется в точке интеграции:

```rust
struct KernelTlb;

impl rustos_process_vm::TlbFlush for KernelTlb {
    fn flush_page(&mut self, virt: u64) {
        // SAFETY: ring 0, canonical page in this process space.
        unsafe { crate::arch::invlpg(virt) };
    }

    fn flush_all(&mut self) {
        let cr3 = crate::arch::read_cr3();
        // SAFETY: reloading the currently active PML4.
        unsafe { crate::arch::write_cr3(cr3) };
    }
}
```

Для SMP `flush_page` должен дополнительно выполнить IPI shootdown всем CPU,
у которых этот PML4 может быть активен; локальный `invlpg` одного CPU
недостаточно.

### Провайдер фреймов

`ProcessVm` владеет `F: FrameProvider` (внутри `AddressSpace<F>`).
Следовательно:

* Для одиночного активного пространства в bring-up можно передать
  `ProcessVm::new(&mut memory.allocator)`: `&mut FrameAllocator`
  реализует `FrameProvider`. Но заём удерживается, пока жив `ProcessVm`,
  поэтому остальной код не сможет одновременно пользоваться
  `memory.allocator`.
* Для нескольких процессов нужен handle-провайдер (ZST/структура с
  доступом к глобальному синхронизированному аллокатору), например:

```rust
struct GlobalFrames;

impl rustos_kernel_v3::paging::FrameProvider for GlobalFrames {
    fn alloc_frame(&mut self) -> Option<u64> {
        // В реальном ядре — под блокировкой/с отключением прерываний.
        unsafe { (*core::ptr::addr_of_mut!(MEMORY)).allocator.alloc() }
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), rustos_kernel_v3::paging::PagingError> {
        // ... проверить/вернуть ошибку FrameAllocator::free ...
    }
}
```

и создавать `ProcessVm::with_config(GlobalFrames, VmConfig::DEFAULT)` для
каждого процесса. Альтернатива — отдельный компартмент/пул фреймов на
процесс.

Требования к `FrameProvider` (контракт `kernel-v3`, библиотека ему
доверяет): каждый выданный фрейм выровнен на 4 КиБ, лежит в пределах
`PHYS_ADDR_MASK`, доступен для записи по `phys_offset + phys` (при
identity mapping `phys_offset == 0`), не выдаётся повторно до освобождения
и успешно освобождается ровно один раз.

### Пример использования в процессе/PE-загрузчике

```rust
use rustos_process_vm::{ProcessVm, Prot, VmConfig, VmKind, NoTlbFlush};

let mut vm = ProcessVm::with_config(frames, VmConfig::DEFAULT)?;
let mut tlb = KernelTlb;

// Резервируем весь образ PE, затем коммитим секции с их защитами.
let image = vm.reserve(0, size_of_image, VmKind::Image)?;
vm.commit(image.start + text_off, text_len, Prot::READ_EXECUTE, &mut tlb)?; // .text RX
vm.commit(image.start + rdata_off, rdata_len, Prot::READ, &mut tlb)?;        // .rdata R
vm.commit(image.start + data_off, data_len, Prot::READ_WRITE, &mut tlb)?;    // .data RW

// Стек: guard-страница снизу + usable сверху, usable получает RW+NX.
let stack = vm.reserve_stack(0, stack_pages)?;
vm.commit_stack(&stack, &mut tlb)?;

// Завершение процесса: сначала переключить CR3 на kernel/другой процесс,
// затем освободить данные, таблицы и PML4.
// vm.destroy(&mut tlb)?;
```

Для сисколлов `mm_reserve/commit/decommit/release` (`VirtualAlloc`):

* `MEM_RESERVE` -> `reserve`;
* `MEM_COMMIT` -> `commit` (проверить `MEM_WRITE`/`MEM_EXECUTE` -> `Prot`,
  W^X вернёт `WxViolation`);
* `MEM_DECOMMIT` -> `decommit` (диапазон страниц внутри `Committed`);
* `MEM_RELEASE` -> проверить `lpAddress == base` исходного `VirtualAlloc` и
  `dwSize == 0`, затем вызвать `release_reservation(base, len)`. Строгий
  метод принимает только целые VMA-сегменты без разрезания; после
  частичного `decommit` и последующего `decommit` остатка вся резервация
  освобождается, а неверная база/частичный размер дают `NotReserved` без
  изменения состояния. Мягкий `release` остаётся для внутренних сценариев.

Для проверки пользовательских указателей (`copy_from_user`) используйте
`find_vma(addr)`: требуется `state == Committed`, `prot` с `READ`/`WRITE`
и чтобы весь буфер не пересекал границу VMA; `translate_full` даёт
физический адрес и флаги реального PTE.

## Ограничения (явно)

1. **Только x86-64, 4 уровня (48-битная каноничность), страницы 4 КиБ.**
   `ProcessVm` не создаёт huge pages. Для `AddressSpace` подготовлен
   согласованный патч `.wave-mvp/pe-memory/patches/paging-ownership-huge-split.patch`:
   он добавляет явный `destroy_inactive` с учётом shared PML4-ветвей,
   `split_2m_page` и автоматическое дробление 2-МиБ листа при `unmap_page`
   с явным `OutOfFrames`/`HugePageConflict` для 1 ГиБ. В общем
   `kernel-v3/src/paging.rs` патч ещё должен применить владелец `release`;
   до применения конфликт с существующим 2-МиБ отображением возвращается как
   `Paging(HugePageConflict)`.
2. **Нет demand paging, page-fault handler, `mprotect` и copy-on-write.**
   Изменить защиту можно только `decommit` + `commit` (с потерей данных).
   `Shared` — только метка kind; общих/файловых/swap-страниц нет.
3. **Нет heap/аллокатора в библиотеке.** VMA хранятся в inline-массиве
   `MAX_VMAS` (по умолчанию 64); фрагментация может вернуть
   `OutOfVmaSlots`. Имён/строк VMA нет.
4. **Только нижняя каноническая пользовательская половина.** Арена по
   умолчанию `[0x1_0000, USER_SPACE_LIMIT)`; все листовые PTE ставятся с
   `USER`. Ядро/верхняя половина в это пространство не маппятся.
5. **W^X проверяется на `Prot`.** Один лист никогда не writable+executable;
   но библиотека не контролирует алиасы, созданные в обход неё (мутабельный
   `AddressSpace` не отдаётся), и не включает `EFER.NXE` — это обязанность
   интегратора. В ring 0 доступ к `USER`-страницам при `CR4.SMEP/SMAP`
   требует их временного снятия (UEFI smoke делает это условно; в его
   прогоне `CR4=0x668`, биты уже были 0).
6. **TLB-хук локальный.** Библиотека не делает CR3 switch, не выполняет
   IPI/SMP-shootdown и не защищает от конкурентного использования таблиц.
   `NoTlbFlush` безопасен только для неактивного пространства. Из-за
   освобождения пустых таблиц внутри `AddressSpace::unmap_page` до возврата
   из него нельзя допускать конкурентного переиспользования фреймов до
   завершения синхронного `flush_page`/shootdown. `destroy`/`Drop`
   активного пространства без предварительного переключения CR3
   недопустимы.
7. **Операции не потокобезопасны.** Нет внутренних блокировок: вызывающий
   сериализует reserve/commit/decommit/release/destroy и page-fault
   handler для одного процесса.
8. **`release` мягче Windows `MEM_RELEASE`; строгий вариант —
   `release_reservation`.** Мягкий `release` допускает освобождение любого
   полностью декоммиченного непрерывного диапазона (включая часть
   резервации и середину с образованием дырки). `release_reservation`
   запрещает разрезать VMA и принимает только диапазон на границах VMA;
   проверка `lpAddress == base` и `dwSize == 0` остаётся на фронтенде
   Win32 (`win-api`/`win-runtime`).
9. **Провайдер доверенный.** Ошибки провайдера (`InvalidFrame`,
   `OutOfFrames`, `FreeFrame`, `RollbackFailed`) диагностируются, но при
   нарушении контракта (двойная выдача, невалидный free, неотображаемый
   `phys_offset`) корректность не гарантируется. Во время `decommit`/
   `destroy` ошибка `free_frame` после уже снятого PTE не откатывает
   частично изменённое состояние.
10. **`ProcessVm` владеет провайдером.** Нельзя одновременно иметь
    несколько `ProcessVm<&mut FrameAllocator<'_>>` с одним и тем же
    аллокатором; для многопроцессности нужен handle-провайдер (см. выше).
11. **Два разных UEFI-стенда.** Старый `uefi-smoke/` проверяет live CR3,
    zero-init и запись/чтение через живое отображение, а также PTE-флаги
    через `translate_full`. Новый `uefi-cpl3-smoke/` предназначен для
аппаратного доказательства R03 (CPL3 `#PF` error/CR2: guard `0x6`, RO `0x7`, NX `0x15`,
    восстановление и следующий процесс) и **ещё не собирался/не запускался
    в code-only фазе**. До фактического прогона `run-cpl3-smoke.sh` R03
    остаётся не подтверждённым в QEMU; старый smoke его не заменяет.
12. **Зависимости без цикла.** `rustos-process-vm` зависит от
    `rustos-memory-core` (`../kernel-v3/memory-core`), а `kernel-v3` — от
    `rustos-process-vm`; добавлять `rustos-kernel-v3` обратно в
    зависимости `process-vm` или `memory-core` запрещено. Будущий перенос
    `paging` в общий крейт должен сохранять эту однонаправленность.
