# rustos-win32-shim

Minimal `no_std`, zero-dependency `kernel32.dll`-compatible shim for the
RustOS UEFI PE loader. It runs small Windows PE32+ console executables (such
as `fixtures/demo.exe`) on bare metal by providing the few imports they use.

## Exports

| Symbol | Signature | Behavior |
| --- | --- | --- |
| `GetStdHandle` | `extern "system" fn(u32) -> *mut c_void` | Returns Windows-style pseudo-handles for stdin/stdout/stderr; `INVALID_HANDLE_VALUE` + `ERROR_INVALID_PARAMETER` otherwise. |
| `WriteFile` | `extern "system" fn(*mut c_void, *const u8, u32, *mut u32, *mut c_void) -> i32` | Console writes for stdout/stderr through the registered writer; validates pointers, rejects non-null `OVERLAPPED`; returns `BOOL`. |
| `ExitProcess` | `extern "system" fn(u32) -> !` | Calls the registered exit handler; halts forever if none is registered. |
| `GetLastError` / `SetLastError` | `extern "system" fn() -> u32` / `fn(u32)` | Process-wide error value (per-thread on Windows, equivalent on single-threaded bare metal). |

All are `#[unsafe(no_mangle)]`, so a linked PE resolves them by name.

## Configuration and resolution

```rust
pub type OutputWriter = unsafe fn(bytes: *const u8, len: usize);
pub type ExitHandler = unsafe fn(exit_code: u32) -> !;

pub fn set_output_writer(writer: Option<OutputWriter>);
pub fn output_writer() -> Option<OutputWriter>;
pub fn set_exit_handler(handler: Option<ExitHandler>);
pub fn exit_handler() -> Option<ExitHandler>;

pub fn resolve_import(dll: &[u8], func: &[u8]) -> Option<*const ()>;
pub fn resolve_export(func: &[u8]) -> Option<*const ()>;
```

`resolve_import` accepts `kernel32.dll` or `kernel32`, case-insensitively,
and matches function names exactly (case-sensitively), ignoring trailing NUL
bytes. Unknown DLLs or functions return `None`.

## Loader integration notes

- Call `set_output_writer` before transferring control to the PE; the writer
  must consume the bytes without unwinding or re-entering the shim.
- Call `set_exit_handler` with a function that prints the exit code and then
  returns to firmware (`ResetSystem`) or halts. Without it, `ExitProcess`
  spins forever.
- Installed pseudo-handles are compared by their low 32 bits, so both
  sign-extended and zero-extended encodings work.
- The shim has no input support: `GetStdHandle(STD_INPUT_HANDLE)` returns an
  identifier, but no read function is exported.
- State is held in lock-free atomics; it is sound for the single-threaded
  loader and race-free if threading is ever added. `GetLastError` is global,
  not per-thread.

## Building and testing

```sh
cargo test  --manifest-path outputs/rustos/win32-shim/Cargo.toml
cargo check --manifest-path outputs/rustos/win32-shim/Cargo.toml --target x86_64-unknown-uefi
```
