//! Real >64 KiB PE fixture and strict section-validation regressions.

use rustos_pe_loader::{
    map_image, map_image_with_relocations, PeError, PeFile,
};

const LARGE: &[u8] = include_bytes!("fixtures/large.exe");
const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");
const CLOCK: &[u8] = include_bytes!("../../fixtures/clock/clock.exe");
const HANDLES: &[u8] = include_bytes!("../../fixtures/handles/handles.exe");
const NATIVE: &[u8] = include_bytes!("../../fixtures/win64/native.exe");
const EXPORTS: &[u8] = include_bytes!("fixtures/exports.exe");

fn put_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u16(data: &mut [u8], offset: usize, value: u16) {
    data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn section_table_offset(data: &[u8]) -> usize {
    let e_lfanew = u32::from_le_bytes(data[0x3c..0x40].try_into().unwrap()) as usize;
    let opt_size = u16::from_le_bytes(
        data[e_lfanew + 4 + 16..e_lfanew + 4 + 18]
            .try_into()
            .unwrap(),
    ) as usize;
    e_lfanew + 4 + 20 + opt_size
}

fn optional_offset(data: &[u8]) -> usize {
    let e_lfanew = u32::from_le_bytes(data[0x3c..0x40].try_into().unwrap()) as usize;
    e_lfanew + 4 + 20
}

#[test]
fn real_large_exe_is_over_64k_and_maps_all_pages() {
    assert!(LARGE.len() > 64 * 1024, "fixture must exceed the old 64 KiB barrier");
    let pe = PeFile::parse(LARGE).unwrap();
    assert!(pe.is_pe32_plus());
    assert_eq!(pe.machine(), 0x8664);
    assert_eq!(pe.subsystem(), 3);
    assert_eq!(pe.size_of_image(), 0x1d000);
    assert_eq!(pe.size_of_image() as usize / 4096, 29);
    assert!(pe.size_of_image() > 64 * 1024);
    assert_eq!(pe.size_of_stack_reserve(), 0x10_0000);
    assert_eq!(pe.size_of_stack_commit(), 0x1000);
    assert_eq!(pe.size_of_heap_reserve(), 0x10_0000);
    assert_eq!(pe.size_of_heap_commit(), 0x1000);
    pe.validate_sections().unwrap();

    let sections: Vec<_> = pe.sections().collect();
    assert_eq!(sections.len(), 4);
    assert_eq!(sections[0].name_bytes(), b".text");
    assert_eq!(sections[1].name_bytes(), b".rdata");
    assert_eq!(sections[2].name_bytes(), b".data");
    assert_eq!(sections[3].name_bytes(), b".reloc");
    assert!(sections[1].size_of_raw_data > 64 * 1024);

    let mut mapped = vec![0u8; pe.size_of_image() as usize];
    map_image(&pe, &mut mapped).unwrap();
    // Full 96 KiB pattern in .rdata, across 24 pages.
    let blob_offset = sections[1].virtual_address as usize;
    for index in 0usize..(96 * 1024) {
        let expected = ((index.wrapping_mul(31)) ^ (index >> 8)) as u8;
        assert_eq!(
            mapped[blob_offset + index],
            expected,
            "blob byte {index:#x}"
        );
    }
    // Zero-filled tail between .rdata file data and the next section.
    let rdata_end = sections[1].virtual_address as usize + sections[1].size_of_raw_data as usize;
    let data_start = sections[2].virtual_address as usize;
    assert!(rdata_end < data_start);
    assert!(mapped[rdata_end..data_start].iter().all(|byte| *byte == 0));
    // Writable initialized .data page.
    assert_eq!(&mapped[data_start..data_start + 0x1000], &[0x5A; 0x1000]);

    // The fixture contains one real DIR64 relocation for BLOB_PTR in .rdata.
    let relocations: Vec<_> = pe
        .relocations()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(relocations.len(), 1);
    assert_eq!(relocations[0].kind, rustos_pe_loader::RelocKind::Dir64);
    let reloc_rva = relocations[0].rva as usize;
    assert_eq!(reloc_rva, 0x1a000);
    let preferred_blob = 0x0000_0001_4000_2000u64;
    assert_eq!(
        u64::from_le_bytes(mapped[reloc_rva..reloc_rva + 8].try_into().unwrap()),
        preferred_blob
    );

    // Relocated mapping with a nonzero delta fixes the absolute pointer while
    // leaving position-independent blob/data bytes intact.
    let mut relocated = vec![0u8; pe.size_of_image() as usize];
    map_image_with_relocations(&pe, &mut relocated, 0x2000_0000).unwrap();
    assert_eq!(
        u64::from_le_bytes(relocated[reloc_rva..reloc_rva + 8].try_into().unwrap()),
        preferred_blob.wrapping_add(0x2000_0000)
    );
    // The relocated pointer still points at BLOB in the mapped image.
    let relocated_blob = u64::from_le_bytes(
        relocated[reloc_rva..reloc_rva + 8].try_into().unwrap(),
    );
    assert_eq!(
        relocated_blob,
        (0x2000_0000u64).wrapping_add(preferred_blob)
    );
    assert_eq!(&relocated[blob_offset..blob_offset + 4096], &mapped[blob_offset..blob_offset + 4096]);
    assert_eq!(&relocated[data_start..data_start + 4096], &mapped[data_start..data_start + 4096]);

    let imports: Vec<_> = pe.imports().collect::<Result<_, _>>().unwrap();
    let names: Vec<_> = imports.iter().filter_map(|import| import.name).collect();
    assert_eq!(names.len(), 3);
    for expected in [&b"GetStdHandle"[..], b"WriteFile", b"ExitProcess"] {
        assert!(names.contains(&expected), "missing import {expected:?}");
    }
    assert!(imports.iter().all(|import| import.dll_name == b"kernel32.dll"));

    let mut too_small = vec![0u8; 0x1b000];
    assert_eq!(map_image(&pe, &mut too_small), Err(PeError::BufferTooSmall));
}

#[test]
fn all_real_fixtures_pass_strict_section_validation() {
    for (name, bytes) in [
        ("demo", DEMO),
        ("clock", CLOCK),
        ("handles", HANDLES),
        ("native", NATIVE),
        ("large", LARGE),
        ("exports", EXPORTS),
    ] {
        let pe = PeFile::parse(bytes).unwrap_or_else(|e| panic!("{name}: parse: {e}"));
        pe.validate_sections()
            .unwrap_or_else(|e| panic!("{name}: validate: {e}"));
        let image_size = pe.size_of_image() as usize;
        let mut mapped = vec![0u8; image_size];
        map_image(&pe, &mut mapped).unwrap_or_else(|e| panic!("{name}: map: {e}"));
        assert_eq!(&mapped[..2], b"MZ");
    }
}

#[test]
fn real_exports_fixture_parses_named_entries_and_ordinals() {
    let pe = PeFile::parse(EXPORTS).unwrap();
    pe.validate_sections().unwrap();
    let directory = pe
        .export_directory()
        .unwrap()
        .expect("linker-generated export directory");
    // rust-lld derives the export directory name from the output file.
    assert_eq!(directory.dll_name, b"exports.exe");
    assert_eq!(directory.ordinal_base, 1);
    assert!(directory.number_of_functions >= 1);
    assert!(directory.number_of_names >= 2);

    let exports: Vec<_> = pe
        .exports()
        .unwrap()
        .expect("named exports")
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(exports.len(), 2);
    let function = exports
        .iter()
        .find(|entry| entry.name == b"rustos_exported_fn")
        .expect("function export");
    assert_eq!(function.ordinal, 1);
    assert!(function.rva > 0);
    let data = exports
        .iter()
        .find(|entry| entry.name == b"RUSTOS_EXPORTED_DATA")
        .expect("data export");
    assert_eq!(data.ordinal, 7);
    assert!(data.rva > 0);

    // Both exports resolve through the mapped image, proving the RVAs point
    // at actual section data rather than a synthetic offset.
    let mut mapped = vec![0u8; pe.size_of_image() as usize];
    map_image(&pe, &mut mapped).unwrap();
    assert!(function.rva < pe.size_of_image());
    assert!(data.rva < pe.size_of_image());
    assert_eq!(
        u32::from_le_bytes(mapped[data.rva as usize..data.rva as usize + 4].try_into().unwrap()),
        0x1234_5678
    );
}

#[test]
fn invalid_sections_and_alignment_are_rejected() {
    let pe = PeFile::parse(DEMO).unwrap();
    pe.validate_sections().unwrap();
    let sec = section_table_offset(DEMO);
    let opt = optional_offset(DEMO);

    // Pairwise virtual overlap: move .rdata onto .text's RVA.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 40 + 12, 0x1000);
    let pe = PeFile::parse(&bytes).unwrap();
    assert_eq!(pe.validate_sections(), Err(PeError::OverlappingSections));
    let mut mapped = vec![0u8; pe.size_of_image() as usize];
    assert_eq!(map_image(&pe, &mut mapped), Err(PeError::OverlappingSections));

    // Section outside SizeOfImage.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 40 + 12, 0x5000);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::SectionOutOfImage)
    );

    // Raw payload extends past EOF.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 20, 0x1000);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::SectionDataOutOfBounds)
    );

    // Unaligned raw pointer and unaligned raw size.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 20, 0x401);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::InvalidSection)
    );
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 16, 0x201);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::InvalidSection)
    );

    // Raw data overlapping the headers.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 20, 0);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::InvalidSection)
    );

    // Unaligned section RVA.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, sec + 12, 0x1001);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::InvalidSection)
    );

    // Invalid file alignment (zero / non-power-of-two).
    for bad in [0u32, 3, 0x2001] {
        let mut bytes = DEMO.to_vec();
        put_u32(&mut bytes, opt + 36, bad);
        assert_eq!(
            PeFile::parse(&bytes).unwrap().validate_sections(),
            Err(PeError::InvalidAlignment),
            "file alignment {bad:#x}"
        );
    }
    // Section alignment smaller than file alignment / non-power-of-two.
    for bad in [0u32, 0x100, 0x3000] {
        let mut bytes = DEMO.to_vec();
        put_u32(&mut bytes, opt + 32, bad);
        assert_eq!(
            PeFile::parse(&bytes).unwrap().validate_sections(),
            Err(PeError::InvalidAlignment),
            "section alignment {bad:#x}"
        );
    }

    // SizeOfImage not aligned to SectionAlignment.
    let mut bytes = DEMO.to_vec();
    put_u32(&mut bytes, opt + 56, 0x4100);
    assert_eq!(
        PeFile::parse(&bytes).unwrap().validate_sections(),
        Err(PeError::InvalidSection)
    );

    // Headers larger than the image or not file-aligned.
    for bad in [0u32, 0x500, 0x8000] {
        let mut bytes = DEMO.to_vec();
        put_u32(&mut bytes, opt + 60, bad);
        assert_eq!(
            PeFile::parse(&bytes).unwrap().validate_sections(),
            Err(PeError::InvalidSection),
            "headers size {bad:#x}"
        );
    }
}

#[test]
fn excessive_section_count_is_rejected_by_validation() {
    // The large fixture has plenty of bytes after the section table, so the
    // parser can represent 97 section records and validation rejects the
    // count before walking them.
    let mut bytes = LARGE.to_vec();
    let e_lfanew = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    put_u16(&mut bytes, e_lfanew + 6, 97);
    let pe = PeFile::parse(&bytes).unwrap();
    assert_eq!(pe.validate_sections(), Err(PeError::InvalidSection));
}
