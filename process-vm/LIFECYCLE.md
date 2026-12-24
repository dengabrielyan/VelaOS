# Process VM lifecycle: stress and regression tests

Новый файл тестов: `tests/lifecycle.rs`.

Тесты используют **только** `rustos_memory_core::paging` и публичный API
`rustos_process_vm`. `Cargo.toml` и библиотека не изменялись.

## Шаблон PE и условия

Каждый запуск создаёт отдельный `ProcessVm<PoolProvider>` над общим
persistent-пулом фреймов (`FramePool`); провайдер отравляет каждый выданный
фрейм байтом `0xA5`, поэтому отсутствие zero-init сразу обнаруживается.

Виртуальный layout (`PeLayout`):

* база образа — `0x0000_7FFF_0000_0000` (`0x7fff00000000`);
* размер образа — `16..=40` страниц (вариант выбирает `16 + variant % 25`);
* `header` — 1 страница `Prot::READ` (`R`);
* `.text` — 4..=8 страниц `Prot::READ_EXECUTE` (`RX`);
* `.rdata` — 3..=6 страниц `Prot::READ` (`R`);
* `.data` — остаток образа, минимум 1 страница, `Prot::READ_WRITE` (`RW+NX`);
* `thunk` — отдельная 1 страница `RX` сразу после образа;
* стек — `reserve_stack(..., 16)`: отдельная нижняя guard-страница
  (`VmState::Guard`) + 16 usable страниц, закоммиченных `commit_stack` как
  `RW+NX`;
* после полной инициализации ровно 7 VMA-сегментов:
  `header R`, `.text RX`, `.rdata R`, `.data RW`, `thunk RX`, `stack guard`,
  `stack usable RW`;
* все страницы шаблона лежат в одном 2-МиБ регионе, поэтому полностью
  инициализированное пространство владеет `PML4 + PDPT + PD + PT` (4 таблицы)
  плюс `image_pages + 1 + 16` data-фреймами. Для каждого запуска проверяется
  точное число аллокаций/освобождений:
  `expected_live = 4 + image_pages + 1 + 16`.

Проверки каждого полного запуска:

* реальные `translate_full` дают `PRESENT | USER`, ожидаемые
  `WRITABLE`/`NO_EXECUTE` для каждой секции, W^X не нарушен;
* все data-фреймы уникальны в пределах VM, принадлежат пулу и allocated;
* каждый data-фрейм полностью нулевой после отравления провайдера;
* guard-страница не отображена и имеет `VmState::Guard`;
* запись/чтение маркеров (первое и последнее машинное слово каждой страницы)
  проходит через физические фреймы;
* TLB-хук получает ровно по одному `flush_page` на закоммиченную страницу в
  возрастающем порядке и не получает `flush_all` во время commit/decommit;
* после teardown `pool.live() == 0`, `alloc_calls == free_calls`, а дельта
  alloc/free равна точному числу фреймов запуска.

## Что покрыто

### 1. `lifecycle_pe_template_256_runs_exact_frame_accounting`

256 последовательных запусков PE-шаблона с вариацией размера образа 16..=40
страниц. Чётные запуски завершаются прямым `destroy(&mut tlb)` со всеми
закоммиченными страницами; нечётные проходят полный цикл
`decommit(image) + decommit(thunk) + decommit(stack usable) -> release` всех
резерваций -> `destroy`. Для каждого запуска проверяются:

* точный TLB-порядок commit и teardown (`commit_flushes = 11463`,
  `teardown_flushes = 11463`);
* отсутствие TLB-вызовов у `release`;
* освобождение всех data-фреймов, нижних таблиц и PML4 (`live = 0`);
* `alloc_calls == free_calls == 12487` за весь тест, то есть ровно
  `data_pages + 4 * runs`.

### 2. `lifecycle_parallel_isolated_spaces_same_virtual_layout`

8 рабочих потоков, 16 раундов = 128 параллельных запусков. В каждом раунде
все потоки одновременно строят VM с **одинаковыми VA** (`PeLayout` одинаков
для всех workers) над общим пулом на 640 фреймов:

* реестр `frame -> (round, worker)` под `Mutex` проверяет, что ни один
  физический фрейм (включая PML4) не принадлежит двум живым VM одного
  раунда;
* после барьера сборки проверяется точный общий live-баланс:
  `pool.live() == 8 * expected_live` (пик 488 одновременных фреймов);
* каждый worker пишет уникальные маркеры в свои data-фреймы, после барьера
  все проверяют, что их маркеры не перезаписаны соседними пространствами;
* teardown чередует прямой `destroy` и `decommit -> release -> destroy`,
  после каждого раунда общий пул возвращается в `live = 0`;
* итог: `allocs = frees = 6056`, `live = 0`, ошибок изоляции нет.

### 3. `lifecycle_allocation_failures_rollback_and_exact_frames`

13 сценариев отказа в середине выделения:

* capacity 0 — отказ выделения PML4 (`OutOfFrames`, 0 аллокаций);
* capacity 1..=4 — отказ на каждой ранней стадии первой страницы PE
  (data + PDPT/PD/PT), с проверкой, что остаётся только PML4;
* отказ в середине commit `.rdata` после уже закоммиченных `header` и
  `.text` (k = 0, 1, 2, 3 свободных фреймов; k < размер `.rdata`);
* отказ в середине `commit_stack` 16-страничного стека после полностью
  закоммиченных образа и thunk (k = 0, 1, 5, 15).

Для каждого отказа проверяются:

* ошибка ровно `VmError::OutOfFrames`;
* снимок `vmas()` до и после отказа полностью совпадает;
* ранее закоммиченные страницы сохраняют физические фреймы и маркеры;
* все страницы неудавшегося диапазона не отображены и остаются
  `Reserved`/`Guard`;
* `pool.live()` возвращается к значению до вызова, дельта alloc = free = k;
* TLB-хук получает ровно `2*k` вызовов `flush_page` (map + rollback) в
  ожидаемом порядке, без `flush_all`;
* после `drop` или `destroy` пул полностью чист (`live = 0`, alloc == free).

Итого: 13 кейсов, 26 страниц отката, все фреймы возвращены.

### 4. `lifecycle_tlb_hooks_order_pe_template`

Регрессии TLB hooks на общем журнале событий провайдера и `PoolTlb`:

* `reserve`/`reserve_stack` не порождают ни аллокаций, ни TLB-событий;
* `commit` первой страницы: data + PDPT/PD/PT, последнее событие —
  `FlushPage(virt)`, без `Free`/`FlushAll`;
* commit остальных секций и стека — по одному `FlushPage` на страницу;
* отклонённый `release` закоммиченного диапазона не вызывает TLB и не
  освобождает фреймы;
* `decommit` секции `.text`: точная череда `FlushPage(v), Free(phys)` для
  каждой страницы (flush строго до free);
* повторный commit секции: новые страницы нулевые, flush по странице;
* `decommit` всего образа через несколько VMA с разными правами — точная
  череда `FlushPage(v), Free(phys)` в возрастающем порядке;
* `decommit` стека: для каждого data-фрейма `FlushPage` раньше `Free`;
  освобождение опустевших PT/PD/PDPT допускается внутри `unmap_page`;
* `release` всех резерваций — ноль событий TLB/free;
* `destroy` полностью декоммиченного пространства — ровно
  `[FlushAll, Free(PML4)]`;
* `destroy` полностью закоммиченного PE: после фильтрации free нижних
  таблиц точная последовательность
  `[FlushPage(v), Free(data_phys)] ... -> FlushAll -> Free(PML4)`,
  причём `FlushAll` строго раньше освобождения PML4;
* откат середины `.rdata`: для каждого data-фрейма два `FlushPage`
  (map + rollback unmap), и `Free(data)` только после второго flush;
* `Drop` после частичной инициализации/отката не добавляет TLB-событий
  (`NoTlbFlush`).

### 5. `lifecycle_drop_during_partial_initialization`

7 сценариев `Drop` при частичной инициализации:

1. только созданный VM (один PML4);
2. только зарезервированные image/thunk/stack (без commit);
3. закоммичен только `header`;
4. частично закоммичены `header` + `.text`, thunk/stack только
   зарезервированы, попытка commit через guard отклонена `GuardPage`;
5. отказ середины `.rdata` с успешным откатом, затем `Drop`;
6. отказ середины `commit_stack` с успешным откатом, затем `Drop`;
7. полностью инициализированный PE, закрытый через `Drop` без `destroy`.

Во всех случаях проверяется: `live = 0`, `alloc_calls == free_calls`, ни один
TLB-hook не вызван (события только `Alloc`/`Free`), все 138 суммарно
выделенных фреймов возвращены.

## Команды проверки

Из корня репозитория `rustos`:

```bash
# Только новые lifecycle-тесты (debug), с измерениями в stdout
cargo test --manifest-path process-vm/Cargo.toml --test lifecycle -- --nocapture

# Все host-тесты process-vm (host_vm + lifecycle)
cargo test --manifest-path process-vm/Cargo.toml

# Оптимизированный прогон lifecycle для измерений
cargo test --release --manifest-path process-vm/Cargo.toml --test lifecycle -- --nocapture
```

## Результаты измерений

Окружение: Linux x86_64, rustc/cargo 1.98.1, host-провайдер в памяти;
измерения включают отравление/обнуление/проверку всех 4096 байт каждой
страницы и проверки реальных таблиц, а не только вызовы API.

### Debug (`cargo test`, без оптимизаций)

```text
[lifecycle] sequential runs=256 elapsed_ms=508.268 us_per_run=1985.4 image_pages=16..=40 data_pages=11463 allocs=12487 frees=12487 live=0 commit_flushes=11463 teardown_flushes=11463 flush_all_per_run=1
[lifecycle] parallel workers=8 rounds=16 launches=128 elapsed_ms=89.958 us_per_launch=702.8 identical_va_base=0x7fff00000000 peak_simultaneous_frames=488 allocs=6056 frees=6056 live=0
[lifecycle] failures cases=13 rollback_pages=26 elapsed_ms=0.817 all_frames_returned=true
[lifecycle] tlb_hooks vm1_events=64 vm2_destroy_events=89 rollback_events=8 elapsed_ms=5.782
[lifecycle] partial_drop cases=7 frames_returned=138 elapsed_ms=5.015 all_frames_returned=true no_tlb_on_drop=true
```

Итог debug: `5 passed; 0 failed` в `lifecycle.rs` (плюс 24/24 в `host_vm.rs`
при общем прогоне `cargo test`).

### Release (`--release`)

```text
[lifecycle] sequential runs=256 elapsed_ms=23.951 us_per_run=93.6 image_pages=16..=40 data_pages=11463 allocs=12487 frees=12487 live=0 commit_flushes=11463 teardown_flushes=11463 flush_all_per_run=1
[lifecycle] parallel workers=8 rounds=16 launches=128 elapsed_ms=13.072 us_per_launch=102.1 identical_va_base=0x7fff00000000 peak_simultaneous_frames=488 allocs=6056 frees=6056 live=0
[lifecycle] failures cases=13 rollback_pages=26 elapsed_ms=0.389 all_frames_returned=true
[lifecycle] tlb_hooks vm1_events=64 vm2_destroy_events=89 rollback_events=8 elapsed_ms=0.522
[lifecycle] partial_drop cases=7 frames_returned=138 elapsed_ms=0.932 all_frames_returned=true no_tlb_on_drop=true
```

Итог release: `5 passed; 0 failed`.

## Примечания

* Адреса в логах не печатаются намеренно, чтобы измерения были стабильными;
  проверяется база `0x7fff00000000` и одинаковый layout всех параллельных
  пространств.
* `FramePool` — тестовая модель глобального аллокатора фреймов: каждый
  `ProcessVm` получает отдельный `PoolProvider`-handle, пул переживает
  запуски и после teardown остаётся полностью пустым.
* В параллельном тесте `catch_unwind` вокруг фаз сборки/teardown не даёт
  одному упавшему worker'у подвесить остальных на барьерах; ошибки
  собираются и выводятся после join.
