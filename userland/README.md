# VelaOS userland runtime

`vela-userland` is the first `no_std` runtime scaffold for native VelaOS
ELF64 programs written in Rust. It provides thin wrappers over the initial
`int 0x80` user ABI defined by the sibling `vela-user-abi` crate:

- `write`, `write_all`, `write_str`, `write_line`, `print`, `eprint`;
- `getpid`, `yield_now` and non-returning `exit`;
- `entry!` for emitting a C-ABI `_start` entry point;
- a panic handler for `target_os = "none"` that writes a diagnostic and exits
  with code 1.

The runtime is not yet wired into `kernel-v3`; the VelaOS kernel currently
supports the older limited `int 0x80` compatibility path for PE demo programs.
The next integration step is a kernel syscall dispatcher for
`vela_user_abi::SyscallId` plus an `elf-user` launch path.

## Build the example ELF

The target and linker script are bare-metal, static, and have no dynamic
interpreter, TLS, or relocations:

```sh
rustup target add x86_64-unknown-none
cd userland
cargo build --release --target x86_64-unknown-none \
  --bin hello --features bare-metal
```

The linker script places separate RX, R, and RW/NX `PT_LOAD` segments at the
`0x400000` user base and aligns segment boundaries to 4 KiB, matching the
W^X policy enforced by `elf-user`.

The resulting ELF can be validated by host tests now. Loading it through
`rustos_elf_user` requires a kernel-side physical-memory writer and a process
address space; that adapter is intentionally outside this crate's scope.

## Host checks

```sh
cargo test --manifest-path user-abi/Cargo.toml
cargo test --manifest-path userland/Cargo.toml
```
