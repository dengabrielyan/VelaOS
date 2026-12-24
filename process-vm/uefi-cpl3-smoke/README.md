# process-vm-uefi-cpl3-smoke

Автономный UEFI/QEMU стенд для `rustos-process-vm` (R03). Он проверяет не
PTE-флаги, а реальные аппаратные `#PF` из CPL3 с последующим возвратом в
ring 0 и запуском следующего изолированного процесса.

## Контракт проверки

Стенд выходит из `ExitBootServices`, строит `AddressSpace<PoolProvider>` с
identity-отображением `0..4 ГиБ` (6 таблиц), загружает свой CR3, GDT/TSS и
IDT. Для каждого случая создаётся новый `ProcessVm<&mut PoolProvider, 64>`
в слоте 255; в дочерний PML4 копируется только supervisor-ветвь родителя.
Стек — отдельная guard-страница + 2 usable страницы (RW+NX).

| Случай | Ring-3 действие | Ожидаемый аппаратный результат |
|---|---|---|
| `guard` | запись в guard-страницу стека | `#PF`, `vector=14`, `error=0x6` (not-present write user), `CR2=0x7fff00100000` |
| `read-only` | запись в present RO+NX страницу | `#PF`, `vector=14`, `error=0x7` (protection write user), `CR2=RO_VA` |
| `nx` | `call` в present RW+NX страницу | `#PF`, `vector=14`, `error=0x15` (instruction fetch, user), `CR2=NX_VA` |
| `success` | запись `42` в RW-страницу и DPL3 `int 0x80` | `reason=0`, `vector=0x80`, `CS=0x1b`, маркер в физическом фрейме равен 42 |

Все fault-случаи обязаны иметь `CS & 3 == 3`, `reason=14`, RIP в кодовой
странице (или `NX_VA` для NX). После каждого возврата в ring 0 стенд:

1. восстанавливает parent CR3 до любого освобождения таблиц;
2. вызывает `vm.destroy(&mut X86Tlb)`;
3. проверяет, что `parent.frames().live()` вернулся к `baseline` (6
   родительских таблиц), `allocs == frees + baseline`, а
   `invalid_frees == 0`, `double_frees == 0`;
4. проверяет, что общая supervisor-ветвь родителя (`translate(0x1000)` и
   конец identity-диапазона) жива;
5. запускает следующий свежий `ProcessVm`.

## Команда

```bash
./process-vm/run-cpl3-smoke.sh
```

Скрипт собирает `process-vm/uefi-cpl3-smoke` под `x86_64-unknown-uefi`,
создаёт уникальный `mktemp` каталог с `fat:ro` ESP и запускает QEMU/OVMF:
`-display none -net none -no-reboot`, загрузочный диск с `snapshot=on`.
Общие run-скрипты, физические диски, `/dev/sd*` и чужие артефакты не
используются.

Ожидаемые маркеры:

```text
[cpl3] guard: vector=14 error=0x6 ... cs=0x1b cpl=3 reason=14 PASS
[cpl3] read-only: vector=14 error=0x7 ... cs=0x1b cpl=3 reason=14 PASS
[cpl3] nx: vector=14 error=0x15 ... cs=0x1b cpl=3 reason=14 PASS
[cpl3] success: vector=128 error=0x0 ... cs=0x1b cpl=3 reason=0 PASS
[cpl3] summary: 4 isolated processes, 3 hardware #PF (guard/RO/NX), 1 normal CPL3 exit ...
PROCESS-VM CPL3 SMOKE OK
```

## Статус

Исходник создан в code-only фазе и **ещё не собирался/не запускался**;
до последовательной фазы R03 остаётся неподтверждённым в QEMU. При первой
сборке возможны мелкие ошибки компиляции/линковки — их нужно исправить в
этой зоне до фиксации результата в `.wave-mvp/pe-memory/report.md`.
