//! Synthetic PE images for relocation, import and export edge cases.

use rustos_pe_loader::{
    map_image, map_image_with_relocations, Export, Import, PeError, PeFile, RelocKind,
};

const HEADERS_SIZE: usize = 0x200;
const FILE_ALIGN: usize = 0x200;

fn put_u16(buffer: &mut [u8], offset: usize, value: u16) {
    buffer[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(buffer: &mut [u8], offset: usize, value: u64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(buffer: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap())
}

fn get_u64(buffer: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(buffer[offset..offset + 8].try_into().unwrap())
}

/// Build a minimal but structurally valid PE32 or PE32+ image.
fn build_pe(
    pe32_plus: bool,
    sections: &[(&str, u32, &[u8])],
    directories: &[(usize, u32, u32)],
    image_size: u32,
) -> Vec<u8> {
    let optional_size = if pe32_plus { 240 } else { 224 };
    let section_table = 0x58 + optional_size;
    assert!(section_table + sections.len() * 40 <= HEADERS_SIZE);
    for (_, _, data) in sections {
        assert!(data.len() <= FILE_ALIGN);
    }

    let total = HEADERS_SIZE + sections.len() * FILE_ALIGN;
    let mut bytes = vec![0u8; total];
    bytes[0..2].copy_from_slice(b"MZ");
    put_u32(&mut bytes, 0x3c, 0x40);
    bytes[0x40..0x44].copy_from_slice(b"PE\0\0");

    // COFF file header at 0x44.
    put_u16(&mut bytes, 0x44, if pe32_plus { 0x8664 } else { 0x14c });
    put_u16(&mut bytes, 0x46, sections.len() as u16);
    put_u16(&mut bytes, 0x54, optional_size as u16);
    put_u16(&mut bytes, 0x56, 0x22);

    // Optional header at 0x58.
    let optional = 0x58;
    put_u16(&mut bytes, optional, if pe32_plus { 0x20b } else { 0x10b });
    put_u32(&mut bytes, optional + 16, 0x1000);
    if pe32_plus {
        put_u64(&mut bytes, optional + 24, 0x1_4000_0000);
        put_u32(&mut bytes, optional + 108, 16);
    } else {
        put_u32(&mut bytes, optional + 28, 0x40_0000);
        put_u32(&mut bytes, optional + 92, 16);
    }
    put_u32(&mut bytes, optional + 32, 0x1000);
    put_u32(&mut bytes, optional + 36, FILE_ALIGN as u32);
    put_u32(&mut bytes, optional + 56, image_size);
    put_u32(&mut bytes, optional + 60, HEADERS_SIZE as u32);
    put_u16(&mut bytes, optional + 68, 3);

    let directory_table = optional + if pe32_plus { 112 } else { 96 };
    for &(index, rva, size) in directories {
        assert!(index < 16);
        put_u32(&mut bytes, directory_table + index * 8, rva);
        put_u32(&mut bytes, directory_table + index * 8 + 4, size);
    }

    for (index, (name, rva, data)) in sections.iter().enumerate() {
        let record = section_table + index * 40;
        let name_bytes = name.as_bytes();
        assert!(name_bytes.len() <= 8);
        bytes[record..record + name_bytes.len()].copy_from_slice(name_bytes);
        put_u32(&mut bytes, record + 8, 0x1000);
        put_u32(&mut bytes, record + 12, *rva);
        put_u32(&mut bytes, record + 16, FILE_ALIGN as u32);
        put_u32(
            &mut bytes,
            record + 20,
            (HEADERS_SIZE + index * FILE_ALIGN) as u32,
        );
        put_u32(&mut bytes, record + 36, 0x4000_0040);

        let raw = HEADERS_SIZE + index * FILE_ALIGN;
        bytes[raw..raw + data.len()].copy_from_slice(data);
    }

    bytes
}

fn relocation_block(page_rva: u32, entries: &[u16]) -> Vec<u8> {
    let block_size = 8 + entries.len() * 2;
    let mut bytes = vec![0u8; block_size];
    put_u32(&mut bytes, 0, page_rva);
    put_u32(&mut bytes, 4, block_size as u32);
    for (index, &entry) in entries.iter().enumerate() {
        put_u16(&mut bytes, 8 + index * 2, entry);
    }
    bytes
}

fn reloc_entry(kind: u8, offset: u16) -> u16 {
    (u16::from(kind) << 12) | (offset & 0x0fff)
}

#[test]
fn maps_dir64_and_highlow_relocations() {
    let mut data = vec![0u8; 32];
    put_u64(&mut data, 0, 0x1_4000_1000);
    put_u32(&mut data, 8, 0x0040_2000);

    let relocations = relocation_block(
        0x2000,
        &[
            reloc_entry(0, 0),  // ABSOLUTE padding, skipped
            reloc_entry(10, 0), // DIR64 at 0x2000
            reloc_entry(3, 8),  // HIGHLOW at 0x2008
        ],
    );
    let image = build_pe(
        true,
        &[(".reloc", 0x1000, &relocations), (".data", 0x2000, &data)],
        &[(5, 0x1000, relocations.len() as u32)],
        0x3000,
    );

    let pe = PeFile::parse(&image).unwrap();
    assert!(pe.is_pe32_plus());
    assert_eq!(pe.image_base(), 0x1_4000_0000);

    let kinds: Vec<RelocKind> = pe
        .relocations()
        .collect::<Result<Vec<_>, PeError>>()
        .unwrap()
        .into_iter()
        .map(|relocation| relocation.kind)
        .collect();
    assert_eq!(kinds, [RelocKind::Dir64, RelocKind::HighLow]);

    let mut mapped = vec![0u8; 0x3000];
    map_image_with_relocations(&pe, &mut mapped, 0x1000).unwrap();
    assert_eq!(&mapped[..2], b"MZ");
    assert_eq!(get_u64(&mapped, 0x2000), 0x1_4000_2000);
    assert_eq!(get_u32(&mapped, 0x2008), 0x0040_3000);
    // Zero-filled beyond the file-backed part of a section.
    assert_eq!(mapped[0x1500], 0);

    let mut unrelocated = vec![0u8; 0x3000];
    map_image_with_relocations(&pe, &mut unrelocated, 0).unwrap();
    assert_eq!(get_u64(&unrelocated, 0x2000), 0x1_4000_1000);

    let mut plain = vec![0u8; 0x3000];
    map_image(&pe, &mut plain).unwrap();
    assert_eq!(get_u64(&plain, 0x2000), 0x1_4000_1000);

    let mut too_small = vec![0u8; 0x2000];
    assert_eq!(
        map_image(&pe, &mut too_small).unwrap_err(),
        PeError::BufferTooSmall
    );
}

#[test]
fn unsupported_relocations_are_reported() {
    for kind in [1u8, 2, 9] {
        let relocations = relocation_block(0x2000, &[reloc_entry(kind, 0)]);
        let image = build_pe(
            true,
            &[(".reloc", 0x1000, &relocations)],
            &[(5, 0x1000, relocations.len() as u32)],
            0x3000,
        );
        let pe = PeFile::parse(&image).unwrap();
        let mut mapped = vec![0u8; 0x3000];
        assert_eq!(
            map_image_with_relocations(&pe, &mut mapped, 0x1000).unwrap_err(),
            PeError::UnsupportedRelocation,
            "kind {kind}"
        );
    }
}

#[test]
fn malformed_relocation_blocks_are_reported() {
    // Block claims 16 bytes but the directory provides only 12.
    let mut relocations = relocation_block(0x2000, &[reloc_entry(10, 0)]);
    put_u32(&mut relocations, 4, 16);
    let image = build_pe(
        true,
        &[(".reloc", 0x1000, &relocations)],
        &[(5, 0x1000, relocations.len() as u32)],
        0x3000,
    );
    let pe = PeFile::parse(&image).unwrap();
    let mut items = pe.relocations();
    assert_eq!(
        items.next().unwrap().unwrap_err(),
        PeError::MalformedRelocation
    );
    assert!(items.next().is_none());

    // A block smaller than its own header is malformed too.
    let mut relocations = relocation_block(0x2000, &[]);
    put_u32(&mut relocations, 4, 4);
    let image = build_pe(
        true,
        &[(".reloc", 0x1000, &relocations)],
        &[(5, 0x1000, relocations.len() as u32)],
        0x3000,
    );
    let pe = PeFile::parse(&image).unwrap();
    assert_eq!(
        pe.relocations().next().unwrap().unwrap_err(),
        PeError::MalformedRelocation
    );
}

#[test]
fn truncated_section_data_is_an_error() {
    let relocations = relocation_block(0x2000, &[reloc_entry(10, 0)]);
    let image = build_pe(
        true,
        &[(".reloc", 0x1000, &relocations)],
        &[(5, 0x1000, relocations.len() as u32)],
        0x3000,
    );
    // Cut inside the first section's raw data, after the headers.
    let truncated = &image[..HEADERS_SIZE + 0x100];
    let pe = PeFile::parse(truncated).unwrap();
    let mut mapped = vec![0u8; 0x3000];
    assert_eq!(
        map_image(&pe, &mut mapped).unwrap_err(),
        PeError::SectionDataOutOfBounds
    );
}

#[test]
fn pe32_import_thunks_with_names_and_ordinals() {
    let mut data = vec![0u8; 0x60];
    // IMAGE_IMPORT_DESCRIPTOR at 0x00.
    put_u32(&mut data, 0x00, 0x1028); // OriginalFirstThunk
    put_u32(&mut data, 0x0c, 0x1048); // Name
    put_u32(&mut data, 0x10, 0x1038); // FirstThunk (IAT)
                                      // Terminator at 0x14 is already zero.

    // The descriptor array occupies 0x00..0x28, so the thunk tables start
    // after the terminator.
    // ILT at 0x28: name, ordinal, terminator.
    put_u32(&mut data, 0x28, 0x1058);
    put_u32(&mut data, 0x2c, 0x8000_0005);
    // IAT at 0x38 mirrors it.
    put_u32(&mut data, 0x38, 0x1058);
    put_u32(&mut data, 0x3c, 0x8000_0005);
    data[0x48..0x53].copy_from_slice(b"user32.dll\0");
    put_u16(&mut data, 0x58, 7);
    data[0x5a..0x60].copy_from_slice(b"FuncA\0");

    let image = build_pe(
        false,
        &[(".idata", 0x1000, &data)],
        &[(1, 0x1000, 40)],
        0x2000,
    );
    let pe = PeFile::parse(&image).unwrap();
    assert!(!pe.is_pe32_plus());
    assert_eq!(pe.machine(), 0x14c);
    assert_eq!(pe.image_base(), 0x40_0000);

    let imports: Vec<Import<'_>> = pe.imports().collect::<Result<_, _>>().unwrap();
    assert_eq!(imports.len(), 2);
    assert_eq!(imports[0].dll_name, b"user32.dll");
    assert_eq!(imports[0].name, Some(&b"FuncA"[..]));
    assert_eq!(imports[0].hint, Some(7));
    assert_eq!(imports[0].ordinal, None);
    assert_eq!(imports[0].iat_rva, 0x1038);
    assert_eq!(imports[1].name, None);
    assert_eq!(imports[1].ordinal, Some(5));
    assert_eq!(imports[1].iat_rva, 0x103c);
}

#[test]
fn pe32_original_first_thunk_zero_uses_iat() {
    let mut data = vec![0u8; 0x60];
    put_u32(&mut data, 0x0c, 0x1048);
    put_u32(&mut data, 0x10, 0x1038);
    put_u32(&mut data, 0x38, 0x1058);
    data[0x48..0x53].copy_from_slice(b"user32.dll\0");
    put_u16(&mut data, 0x58, 0);
    data[0x5a..0x60].copy_from_slice(b"FuncA\0");

    let image = build_pe(
        false,
        &[(".idata", 0x1000, &data)],
        &[(1, 0x1000, 40)],
        0x2000,
    );
    let pe = PeFile::parse(&image).unwrap();
    let imports: Vec<Import<'_>> = pe.imports().collect::<Result<_, _>>().unwrap();
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].name, Some(&b"FuncA"[..]));
    assert_eq!(imports[0].iat_rva, 0x1038);
}

#[test]
fn named_exports_are_parsed() {
    let mut data = vec![0u8; 0x80];
    // IMAGE_EXPORT_DIRECTORY at 0x00.
    put_u32(&mut data, 12, 0x1040); // Name
    put_u32(&mut data, 16, 1); // OrdinalBase
    put_u32(&mut data, 20, 2); // NumberOfFunctions
    put_u32(&mut data, 24, 1); // NumberOfNames
    put_u32(&mut data, 28, 0x1050); // AddressOfFunctions
    put_u32(&mut data, 32, 0x1058); // AddressOfNames
    put_u32(&mut data, 36, 0x105c); // AddressOfNameOrdinals
    data[0x40..0x49].copy_from_slice(b"test.dll\0");
    put_u32(&mut data, 0x50, 0x2000);
    put_u32(&mut data, 0x54, 0x2010);
    put_u32(&mut data, 0x58, 0x1060);
    put_u16(&mut data, 0x5c, 1);
    data[0x60..0x64].copy_from_slice(b"Foo\0");

    let image = build_pe(
        true,
        &[(".edata", 0x1000, &data)],
        &[(0, 0x1000, 0x80)],
        0x2000,
    );
    let pe = PeFile::parse(&image).unwrap();
    let directory = pe.export_directory().unwrap().unwrap();
    assert_eq!(directory.dll_name, b"test.dll");
    assert_eq!(directory.ordinal_base, 1);
    assert_eq!(directory.number_of_functions, 2);
    assert_eq!(directory.number_of_names, 1);
    assert_eq!(directory.function_rva(0), Some(0x2000));
    assert_eq!(directory.function_rva(1), Some(0x2010));
    assert_eq!(directory.function_rva(2), None);
    assert_eq!(directory.name_ordinal_index(0), Some(1));

    let exports: Vec<Export<'_>> = pe
        .exports()
        .unwrap()
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        exports,
        [Export {
            name: b"Foo",
            ordinal: 2,
            rva: 0x2010,
        }]
    );
}

#[test]
fn image_without_export_directory_returns_none() {
    let image = build_pe(true, &[], &[], 0x1000);
    let pe = PeFile::parse(&image).unwrap();
    assert!(pe.export_directory().unwrap().is_none());
    assert!(pe.exports().unwrap().is_none());
}
