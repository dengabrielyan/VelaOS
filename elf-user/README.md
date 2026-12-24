# rustos-elf-user

Загрузчик собственных статических ELF64 x86-64 user-программ для RustOS
(направление варианта A — собственная чистая Rust-ОС).

Крейт `no_std`, без heap и внешних зависимостей. Он валидирует `Elf64_Ehdr`
и `Elf64_Phdr`, map'ит `ET_EXEC`/`ET_DYN` `PT_LOAD` сегменты в
`rustos_process_vm::ProcessVm` с W^X, копирует file-backed байты через
`PhysicalMemory` и оставляет BSS нулевым. Стек создаётся отдельным RW/NX
диапазоном с нижней guard-страницей, которая не имеет PTE.

## Ограничения первой версии

- только little-endian ELF64 x86-64 (`EM_X86_64`);
- `ET_EXEC` с `load_bias == 0` или `ET_DYN` с явным ненулевым page-aligned
  `load_bias`; динамические релокации (`.rela.dyn`) не применяются;
- `PT_INTERP`, `PT_DYNAMIC`, `PT_TLS` отклоняются с явной ошибкой;
- `PT_GNU_STACK` с `PF_X` отклоняется (исполняемый стек запрещён);
- байтовые диапазоны `PT_LOAD` не должны перекрываться; общая страница
  нескольких сегментов допустима только при одинаковых правах (иначе
  `PageProtectionConflict`);
- запись в user-память идёт только через вызывающий `PhysicalMemory`-sink
  после `ProcessVm::translate`, без разыменования произвольных адресов.

## Сборка x86_64-unknown-none

Для запуска нужен статический ELF без интерпретатора и TLS:

```sh
rustc --target x86_64-unknown-none -C panic=abort -C relocation-model=static \
  -o userprog.elf userprog.rs
```

После сборки загрузите файл через `rustos_elf_user::load_elf64` с
`&mut ProcessVm`, реализацией `PhysicalMemory` (например, identity-mapped
RAM) и `TlbFlush`-хуком.

## Проверка (последовательная фаза)

```sh
cargo test --manifest-path elf-user/Cargo.toml
```
