# rustos-pe-loader

A `#![no_std]`, zero-dependency PE32/PE32+ parser and image mapper for RustOS.
It is designed to parse untrusted executables from a UEFI loader or kernel:
every read is bounds-checked and malformed input produces a typed
`PeError`, never a panic. The crate contains no `unsafe` code.

## What it provides

- DOS header (`MZ`, `e_lfanew`), `PE\0\0` signature, COFF file header.
- Optional header in both PE32 (`0x10b`) and PE32+ (`0x20b`) layouts.
- Data directories and the section table, all strictly bounds-checked.
- Accessors for machine, image base, image size, entry point, subsystem,
  header size, section/file alignment and PE32+ detection.
- `rva_to_file_offset` with section-aware translation.
- Import iteration (descriptors and thunks), including `OriginalFirstThunk == 0`
  fallback to `FirstThunk`, named and ordinal imports, and IAT RVAs.
- Base relocation blocks with `ABSOLUTE`, `HIGH`, `LOW`, `HIGHLOW`, `HIGHADJ`,
  `DIR64` and unknown-kind reporting.
- Export directory, named exports, ordinals and function RVAs.
- `map_image` / `map_image_with_relocations`: copies headers and sections into
  a caller buffer, zero-fills the image and applies `DIR64` and `HIGHLOW`
  relocations for a chosen delta.
- Optional header stack/heap sizes:
  `size_of_stack_reserve()`, `size_of_stack_commit()`,
  `size_of_heap_reserve()`, `size_of_heap_commit()` (normalized `u64` for
  PE32 and PE32+).
- `PeFile::validate_sections()`: strict structural validation before mapping:
  power-of-two file/section alignment, aligned `SizeOfImage`/headers/RVAs/raw
  offsets, headers inside file and image, at most 96 sections, raw data inside
  the file and after headers, virtual spans inside `SizeOfImage`, pairwise
  non-overlapping virtual spans. `map_image`/`map_image_with_relocations`
  invoke it automatically and return typed `PeError`s.

## Using it from a UEFI loader

```rust
use rustos_pe_loader::{map_image_with_relocations, PeFile};

fn load(file: &[u8], image: &mut [u8], load_base: u64) -> Result<u32, rustos_pe_loader::PeError> {
    let pe = PeFile::parse(file)?;
    let delta = (load_base as i64).wrapping_sub(pe.image_base() as i64);
    map_image_with_relocations(&pe, image, delta)?;

    for import in pe.imports() {
        let import = import?;
        let _dll = import.dll_name;
        match (import.name, import.ordinal) {
            (Some(name), _) => { let _ = name; }
            (_, Some(ordinal)) => { let _ = ordinal; }
            _ => {}
        }
        let _iat_rva = import.iat_rva;
    }
    Ok(pe.entry_point_rva())
}
```

Allocate `SizeOfImage` bytes (for example with UEFI `AllocatePages`), call the
mapper, resolve imports, then jump to `image_base + entry_point_rva`. The crate
itself never allocates and works on `x86_64-unknown-uefi`.

## Limits

- Only `DIR64` and `HIGHLOW` relocations are applied by the mapper; other kinds
  return `PeError::UnsupportedRelocation`. `ABSOLUTE` entries are skipped.
- `SizeOfImage` must fit the destination buffer; extra bytes are left untouched.
- Section copies use `min(VirtualSize, SizeOfRawData)` (or the raw size when
  `VirtualSize` is zero), so zero-filled tails behave like `.bss`.
- The parser reads only the file image; it does not resolve forwarder exports
  or load DLLs.
- `validate_sections` rejects malformed/overlapping/aligned-out sections;
  callers that need a loadable x86-64 console image add their own machine,
  subsystem, entry-point and import policy checks (done by `pe_image` /
  `pe-kernel`).

## Testing

Host tests use `fixtures/demo.exe` and synthetic PE32/PE32+ images:

- `tests/demo.rs`: real `demo.exe` headers, imports, truncation prefixes and
  malformed tables.
- `tests/synthetic.rs`: PE32/PE32+ synthetic imports/exports/relocations.
- `tests/large_and_validation.rs`: real 104,960-byte PE32+ `large.exe`
  (29 image pages, 96 KiB `.rdata` blob, 4 KiB `.data`, real DIR64 `.reloc`),
  all real fixtures through strict validation, and invalid section/alignment
  cases; plus real `exports.exe` (2,048 bytes, linker-generated
  export directory with `rustos_exported_fn @1` and
  `RUSTOS_EXPORTED_DATA @7 DATA`) parsed by `exports()`/`export_directory()`.

Reproducible large fixture:

```sh
./pe-loader/tests/fixtures/build-large.sh
./pe-loader/tests/fixtures/build-exports.sh
cargo test --manifest-path pe-loader/Cargo.toml
cargo build --manifest-path pe-loader/Cargo.toml --target x86_64-unknown-uefi
```

```sh
cargo test --manifest-path outputs/rustos/pe-loader/Cargo.toml
cargo check --manifest-path outputs/rustos/pe-loader/Cargo.toml --target x86_64-unknown-uefi
```

The fixture declares `SizeOfImage = 0x4000` (three sections at RVAs
`0x1000`/`0x2000`/`0x3000`); the test asserts that real value.

