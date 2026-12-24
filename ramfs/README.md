# rustos-ramfs

`rustos-ramfs` is VelaOS's first read/write filesystem crate. It is a
`#![no_std]`, zero-dependency, allocation-free in-memory filesystem intended
to replace the 48 KiB `home-fs` prototype and to establish the VFS/handle
semantics for a future persistent filesystem.

## What is implemented

- Fixed-capacity data arena (`DATA_BLOCKS` × 256-byte blocks) with a free list
  and block recycling after truncate/unlink.
- Fixed-capacity node table containing the root directory and files/directories
  with parent/sibling lists.
- UTF-8 names up to 96 bytes, `/` and `\` separators, repeated separator and
  `.` normalization, `..` clamping at the root.
- `mkdir`, `create_file`, `create`, `create_new`, `open`, `open_or_create`,
  `close`, `read`, `read_at`, `write`, `write_at`, `seek`, `tell`,
  `truncate`, `truncate_handle`, `unlink`, `remove_file`, `remove_dir`,
  `rename`, `stat`, `lookup`, `handle_stat`, `exists` and `list_dir`.
- Read-only, write-only and read/write handles with a cursor; handle slots are
  tagged and stale handles are rejected after close, unlink or slot reuse.
- `NoSpace` checks happen before file data is changed; writes past EOF create
  zero-filled gaps and shrinking files zeros the unused tail of the last block.
- No unsafe code (`#![forbid(unsafe_code)]`).

## Example

```rust
use rustos_ramfs::{OpenMode, RamFs};

let mut fs: RamFs = RamFs::new();
fs.mkdir("/docs").unwrap();
let file = fs.create("/docs/hello.txt").unwrap();
fs.write(file, b"hello VelaOS").unwrap();
fs.seek(file, 0).unwrap();
let mut buffer = [0u8; 32];
let read = fs.read(file, &mut buffer).unwrap();
assert_eq!(&buffer[..read], b"hello VelaOS");
fs.close(file).unwrap();
fs.rename("/docs/hello.txt", "/docs/readme.txt").unwrap();
```

## Limits and design notes

- The default instance has 256 data blocks (64 KiB), 128 nodes and 64 open
  handles, all compile-time capacities. Use `RamFs<DATA_BLOCKS, MAX_NODES,
  MAX_HANDLES>` to choose other sizes; large instances can be placed in a
  static because `RamFs::new()` is a `const fn`.
- Names are case-sensitive UTF-8. NUL, control characters and `:` are rejected,
  matching the conservative FAT-compatible name policy.
- `rename` is atomic and refuses to replace an existing destination; moving a
  directory into itself or a descendant returns `Cycle`.
- `unlink` deletes a file or an empty directory and invalidates open handles to
  the deleted node. Open handles to a moved node stay valid.
- The filesystem is volatile. Persistence, on-disk image format, journaling,
  page cache integration and syscall/handle-table adapters are future layers.
- `NoSpace` is returned for exhaustion of either the data arena or node
  slots; `TooManyOpenFiles` is returned before creating a file when no handle
  slot is available.

## Verification

Run on a host after the code-only phase:

```sh
cargo test --manifest-path ramfs/Cargo.toml --offline
cargo check --manifest-path ramfs/Cargo.toml --target x86_64-unknown-uefi --offline
```

The host test suite covers nested paths, normalization, rename/cycle rules,
capacity and slot reuse, handle permissions and stale handles, offsets,
zero-filled growth, truncate tail cleanup, UTF-8 names and path traversal.
