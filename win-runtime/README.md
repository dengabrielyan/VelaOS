# rustos-win-runtime

`win-runtime` is the host-independent `no_std` Win32 user-mode layer used by
`pe-kernel`. It owns the extended import catalog, arguments/environment and
CRT startup values, guest file-handle table, guest heap, module table and the
extensible USER32/GDI layer of the window gateway. It contains no privileged
code, no external crates and no host pointers in the guest ABI.

## Crate layout

| File | Responsibility |
| --- | --- |
| `src/catalog.rs` | Authoritative `ApiFunction`/`API_SPECS` table (160 named exports) |
| `src/runtime.rs` | Bounded per-run launch state, CRT argv/env, guest heap, module table, file handles |
| `src/api.rs` | Handlers for every catalog entry; all guest accesses go through checked backend calls |
| `src/backend.rs` | `GuestBackend` (memory/console/exit/guest-descriptor I/O) and `HostServices` seams |
| `src/call.rs` | Win64 register/stack argument decoding (`arg`) |
| `src/window.rs` | `register_window_call`, `WindowCall`, `register_wndproc_lookup`, `wndproc_for` |
| `src/utf.rs` | Strict UTF-8/UTF-16 conversion for `MultiByteToWideChar`/`WideCharToMultiByte` |
| `fixtures/` | Independently built PE32+ CUI/GUI fixtures and reproducible `build.sh` |
| `tools/import_matrix.py` | Pure-Python PE import audit and application matrix generator |

`win-runtime` is re-exported by `rustos_pe_kernel` as `win32_runtime`.

## ABI and `pe-kernel` contract

- Thirteen legacy hand-written thunks remain at `thunk_base + 0..416`
  (`THUNK_COUNT = 13`); legacy syscall numbers `1..7, 9..14` are unchanged.
- Extended catalog thunks start at `API_THUNK_OFFSET = 512` with
  `API_THUNK_STRIDE = 16`; the current catalog occupies all 160 slots of
  `MAX_API_THUNKS = 160`. Generic thunk code preserves Win64 `rdi`/`rsi`,
  leaves `rcx/rdx/r8/r9` and stack arguments intact, sets
  `rax = 0x4000 + id` (`WIN32_SYSCALL_BASE`) and executes `int 0x80`.
- `user32!DispatchMessageW` is patched to the dedicated thunk at
  `DISPATCH_MESSAGE_W_OFFSET = 3072`, not to a generic slot. The thunk reads
  `[rcx]` (`HWND`), issues `rax = 0x41`, `rdi = hwnd` (`SYS_WIN_GET_WNDPROC`),
  then calls `WNDPROC(hwnd, message, wParam, lParam)` using Win64 shadow
  space. It preserves `rbx`, `rdi` and `rsi`; a null `MSG*`, null `HWND` or
  null lookup result returns zero. `GetProcAddress(user32, "DispatchMessageW")`
  returns this dedicated address through `GuestBackend::export_address`.
- The `int 0x80` dispatcher validates saved `CS & 3 == 3`, forwards all four
  register arguments and saved user RSP, preserves Win64 nonvolatile XMM
  state with `fxsave64`/`fxrstor64`, and returns `rax` directly. Guest
  pointers are never dereferenced by the handler; `pe-kernel/src/win32.rs`
  validates every read/write range through `RegionTable` and `PageMap`.
- `GetLastError`/`SetLastError` preserve the per-run pattern: failures set
  the Win32 error through the dispatcher, successful calls keep the prior
  value, and `syscall::begin`/`end` clear it to zero.

## Launch and runtime contract

`pe-kernel` exposes:

```rust
rustos_pe_kernel::run_program(host, image)
rustos_pe_kernel::run_program_with_parameters(host, image, &parameters)
rustos_pe_kernel::run_program_with_config_and_parameters(host, image, &config, &parameters)
rustos_pe_kernel::inspect_imports(image) -> Result<ImportReport, PeKernelError>
```

`LaunchParameters` carries `executable_path`, `command_line` and a slice of
`EnvironmentVar { name, value }`. The runtime copies them into bounded fixed
storage at run start and materializes validated guest copies for
`GetCommandLineA/W`, `GetEnvironmentStringsA/W`, `GetEnvironmentVariableA/W`,
`GetCurrentDirectoryA/W`, CRT `__p___argc`, `__p___argv`, `__p___wargv`, and
initial environment helpers as requested. `GetModuleFileNameA/W`,
`GetModuleHandleA/W`, `LoadLibraryA/W`, `FreeLibrary` and `GetProcAddress`
operate on the built-in module table (`kernel32.dll`, `kernelbase.dll`,
`ucrtbase.dll`, `msvcrt.dll`, `user32.dll`, `gdi32.dll`, plus
`api-ms-win-crt-*` aliases). Unknown modules/functions return
`ERROR_MOD_NOT_FOUND`/`ERROR_PROC_NOT_FOUND`; no fake DLL handles are made.

`PeKernelHost::win32_host()` is an optional seam returning `HostServices`.
When it returns `None`, file/stat/current-directory calls return
`ERROR_NOT_SUPPORTED`; the runtime never fabricates a successful file
operation. When present, file handles are represented only by opaque guest
descriptor numbers in a per-run handle table, mapped through `HostServices`
`file_open/read/write/size/close/stat/current_directory`. No host pointer
ever enters guest state. The runtime heap window is
`HEAP_BASE = 0x0000_7FFF_0002_0000` .. `HEAP_END = 0x0000_7FFF_0010_0000`
(`HEAP_SIZE = 0xE0000`); the host backend maps pages lazily via
`GuestBackend::map_zeroed_pages`, and all allocations remain inside that
validated window.

## Implemented API surface

The source-derived catalog (`python3 win-runtime/tools/import_matrix.py`)
currently contains 160 entries:

| DLL family | Named exports | Examples |
| --- | ---: | --- |
| `kernel32.dll` / `kernelbase.dll` | 82 | process/thread IDs, command line, environment/module basics, UTF-8 console code pages, file handles/attributes/`GetFileAttributesExA/W`, `GetTempPathA/W`, `ExpandEnvironmentStringsA/W`, heap/local/global memory, virtual memory, `IsBadStringPtrA/W`, `lstrcmp*` |
| `ucrtbase.dll` / `msvcrt.dll` | 46 | `malloc/calloc/realloc/free`, memory/string/wide-string basics including `strcpy/strcat/strrchr/strstr/wcsncpy`, `__acrt_iob_func`, `fwrite`, argv/env startup, `exit/abort`, `getenv` |
| `user32.dll` | 31 | window/class/message gateway basics, `MessageBoxA/W`, `GetSystemMetrics`, paint/text/dialog helpers |
| `gdi32.dll` | 16 | brushes, pens, shapes, text metrics/output, select/delete, pixel/color/mode |

Every USER32/GDI entry (`ApiFunction::is_window_gateway()`) dispatches through
the registered window gateway. With no handler the result is failure
`ERROR_CALL_NOT_IMPLEMENTED` (120); it never returns a fabricated success.
The gateway has 64 route slots and `win-gui::gateway::register_all()` registers
the functions implemented by `win-gui`. `pe-kernel` now depends on
`rustos-win-gui`: `syscall::configure_win32` calls `register_all()` and installs
the `win_gui_now_ms` clock hook backed by `set_millisecond_clock`, while
`run_program_with_config_and_parameters` calls `on_process_exit()` before the
run, on configuration failure and after `enter_user`. The wait hook remains
host-owned and is not cleared by `on_process_exit()`; pe-kernel preserves the
host-configured screen dimensions while clearing per-process window state.

## Verified fixtures and reproducible checks

The following commands are the reproducible verification sequence for the
next build/test phase (they were not run during the CODE ONLY phase):

```sh
python3 win-runtime/tools/import_matrix.py --check-repo
cargo test --manifest-path win-runtime/Cargo.toml
cargo test --manifest-path win-gui/Cargo.toml
cargo test --manifest-path pe-kernel/Cargo.toml --lib
(cd win-runtime/fixtures && ./build.sh)
cargo build --manifest-path pe-kernel/selftest/Cargo.toml --target x86_64-unknown-uefi --release
tmp="$(mktemp -d /tmp/win-api-uefi.XXXXXX)"
python3 kernel-v3/tools/mkdisk.py --kernel pe-kernel/selftest/target/x86_64-unknown-uefi/release/selftest.efi -o "$tmp/selftest.img"
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file="$tmp/selftest.img",if=ide,snapshot=on \
  -net none -serial stdio -display none -no-reboot
```

The selftest uses only its own temporary image, `snapshot=on`, `-display none`
and no network. The last completed UEFI/QEMU run (before the final CODE ONLY
edits: official `win-gui` gateway wiring in `pe-kernel`, ordinal rejection
selftest and EOF/virtual-release host tests) exited 0 and printed
`PE-KERNEL SELFTEST OK` with these real PE results:

- `demo.exe` exit 0, `native.exe` exit 42, `handles.exe` exit 0;
- `winapi_suite.exe` (42 imports incl. arguments/environment, guest file I/O,
  heap/virtual memory, CRT and the new `IsBadStringPtr`/`lstrcmp`/wide-string
  calls) exit 0;
- `window_strict.exe` exit 0 (unregistered gateway returned `ERROR_CALL_NOT_IMPLEMENTED`)
  and `window_gateway.exe` exit 0 (registered handlers were invoked) in that
  pre-integration selftest; the final selftest now exercises the official
  `win-gui` gateway through the GUI fixtures below while host tests retain
  strict/unregistered gateway coverage;
- `gui_paint.exe` exit 0 with `calls=60 gdi=33 paint=5 wndproc=5 wait=4`;
  `gui_events.exe` exit 0 with `calls=42 gdi=12 paint=4 wndproc=5 wait=4`;
  `gui_timer.exe` exit 0 with `calls=170 gdi=81 paint=39 timer=2 wndproc=14`;
- `missing_imports.exe` rejected before ring 3 with
  `UnsupportedFunction` and a three-issue diagnostic report.

The final CODE ONLY edits add `ordinal.exe` (linker-emitted ordinal import),
an ordinal rejection selftest, EOF/virtual-release host tests, the import
matrix tool and the `pe-kernel` -> `win-gui` gateway wiring; they still need
the build/QEMU pass above. The final selftest expects `gui_paint`/`gui_events`
to exit 0 after 1..64 wait-hook closures and `gui_timer` to exit 0 with zero
wait-hook closures (timer messages kept the queue populated). `winapi_suite.exe`
and the three GUI fixtures were rebuilt before the last completed QEMU run.

See [`APP-MATRIX.md`](APP-MATRIX.md) for the repository and host-installed
application matrix and the next missing imports.

## Current limitations

- No printf families (`__stdio_common_vsprintf/vswprintf/vfprintf`, ntdll
  `_vsnprintf`), no registry/service/COM/shell/network/advapi32/comctl32
  implementations. Real Wine programs in `APP-MATRIX.md` remain statically
  blocked by those imports and were not launched in RustOS.
- No `CreateProcess`, threads, synchronization objects (`CreateEvent`,
  `WaitForSingleObject`, `SetEvent`), directory enumeration (`FindFirstFile`),
  file mapping, console input/overlapped I/O, TEB/PEB/GS/TLS, SEH/unwind, or
  PE32/i386/.NET execution. Unsupported imports are rejected before ring 3;
  unsupported gateway calls fail with `ERROR_CALL_NOT_IMPLEMENTED`.
- `VirtualAlloc` currently backs guest allocations only inside the runtime
  heap window (`NULL` + `MEM_COMMIT|MEM_RESERVE`, `PAGE_READWRITE`). Exact-base
  `MEM_RELEASE` with zero size is validated and rollback-safe, but separate
  reserve/commit and partial `MEM_DECOMMIT` are not implemented and return
  `ERROR_INVALID_PARAMETER`; a host VFS/VM provider must supply real
  multi-volume, drive-letter, Unicode-case and permission semantics for R17.
- `pe-kernel` now wires `win-gui::gateway::register_all()` and its clock hook
  automatically. Remaining release work is in `kernel-v3`: implement
  `PeKernelHost::win32_host`, pass real launch parameters to
  `run_program_with_parameters`, install the interactive wait hook and
  screen-size feed (`win_gui::api::set_wait_hook`/`set_screen_size`), and
  connect `gui/src/winapps.rs` input/present routing with the 3-second budget.
  The standalone selftest demonstrates the synchronous gateway and GUI
  lifecycle; production interactive hosting remains with `win-apps`/`release`.
