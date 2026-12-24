//! Host tests against the real `fixtures/demo.exe` PE32+ image.

use rustos_pe_loader::{map_image, DataDirectory, Import, PeError, PeFile, RelocKind};

const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");

fn parse(data: &[u8]) -> PeFile<'_> {
    PeFile::parse(data).expect("fixture must parse")
}

fn import_names<'a>(imports: &[Import<'a>]) -> Vec<&'a [u8]> {
    imports.iter().filter_map(|import| import.name).collect()
}

#[test]
fn headers_match_the_fixture() {
    let pe = parse(DEMO);

    assert!(pe.is_pe32_plus());
    assert_eq!(pe.machine(), 0x8664);
    assert_eq!(pe.image_base(), 0x1_4000_0000);
    assert_eq!(pe.entry_point_rva(), 0x1000);
    assert_eq!(pe.subsystem(), 3);
    assert_eq!(pe.section_alignment(), 0x1000);
    assert_eq!(pe.file_alignment(), 0x200);
    assert_eq!(pe.size_of_headers(), 0x400);
    assert_eq!(pe.number_of_data_directories(), 16);

    // The task text mentioned 0x3000, but the actual fixture has three
    // sections at RVAs 0x1000/0x2000/0x3000 and declares SizeOfImage 0x4000.
    // Assert the real header value rather than a value the fixture does not
    // contain.
    assert_eq!(pe.size_of_image(), 0x4000);
    assert!(pe.size_of_image() >= 0x3000);

    assert_eq!(
        pe.data_directory(1),
        Some(DataDirectory {
            virtual_address: 0x2088,
            size: 0x28,
        })
    );
    assert_eq!(
        pe.data_directory(12),
        Some(DataDirectory {
            virtual_address: 0x20d0,
            size: 0x20,
        })
    );
    assert_eq!(pe.data_directory(16), None);
}

#[test]
fn sections_and_rva_translation() {
    let pe = parse(DEMO);
    let sections: Vec<_> = pe.sections().collect();
    assert_eq!(sections.len(), 3);
    assert_eq!(sections[0].name_bytes(), b".text");
    assert_eq!(sections[1].name_bytes(), b".rdata");
    assert_eq!(sections[2].name_bytes(), b".pdata");
    assert_eq!(sections[0].name_str(), Some(".text"));
    assert_eq!(sections[0].virtual_address, 0x1000);
    assert_eq!(sections[1].virtual_address, 0x2000);
    assert!(sections[1].contains_rva(0x2088));
    assert!(!sections[1].contains_rva(0x3000));

    assert_eq!(pe.rva_to_file_offset(0), Ok(0));
    assert_eq!(pe.rva_to_file_offset(0x1000), Ok(0x400));
    assert_eq!(pe.rva_to_file_offset(0x2088), Ok(0x688));
    assert_eq!(pe.rva_to_file_offset(0x20d0), Ok(0x6d0));
    assert_eq!(pe.rva_to_file_offset(0x3000), Ok(0x800));
    assert_eq!(pe.rva_to_file_offset(0x5000), Err(PeError::RvaNotMapped));
}

#[test]
fn imports_from_kernel32() {
    let pe = parse(DEMO);
    let imports: Vec<Import<'_>> = pe
        .imports()
        .collect::<Result<Vec<_>, PeError>>()
        .expect("imports must parse");

    assert_eq!(imports.len(), 3);
    for import in &imports {
        assert_eq!(import.dll_name, b"kernel32.dll");
        assert!(import.ordinal.is_none());
        assert_eq!(import.hint, Some(0));
    }

    let names = import_names(&imports);
    for expected in [&b"ExitProcess"[..], b"GetStdHandle", b"WriteFile"] {
        assert!(names.contains(&expected), "missing import {expected:?}");
    }
    assert_eq!(
        imports
            .iter()
            .map(|import| import.iat_rva)
            .collect::<Vec<_>>(),
        [0x20d0, 0x20d8, 0x20e0]
    );
}

#[test]
fn original_first_thunk_zero_falls_back_to_first_thunk() {
    let mut bytes = DEMO.to_vec();
    let descriptor_offset = {
        let pe = parse(&bytes);
        pe.rva_to_file_offset(0x2088).unwrap() as usize
    };
    // OriginalFirstThunk is the first field of IMAGE_IMPORT_DESCRIPTOR.
    bytes[descriptor_offset..descriptor_offset + 4].fill(0);

    let pe = parse(&bytes);
    let imports: Vec<Import<'_>> = pe
        .imports()
        .collect::<Result<Vec<_>, PeError>>()
        .expect("fallback to FirstThunk must work");
    let names = import_names(&imports);
    assert_eq!(names.len(), 3);
    for expected in [&b"ExitProcess"[..], b"GetStdHandle", b"WriteFile"] {
        assert!(names.contains(&expected));
    }
}

#[test]
fn malformed_import_tables_return_errors() {
    // Import directory RVA lives at optional_header + 112 + 1 * 8 = 0x108
    // for this fixture (e_lfanew = 0x78, optional header at 0x90).
    let mut bytes = DEMO.to_vec();
    bytes[0x108..0x10c].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
    let pe = parse(&bytes);
    let mut imports = pe.imports();
    assert!(imports.next().expect("one error item").is_err());
    assert!(imports.next().is_none(), "iterator stops after an error");

    // A broken OriginalFirstThunk must not loop or panic.
    let mut bytes = DEMO.to_vec();
    let descriptor_offset = {
        let pe = parse(&bytes);
        pe.rva_to_file_offset(0x2088).unwrap() as usize
    };
    bytes[descriptor_offset..descriptor_offset + 4].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
    let pe = parse(&bytes);
    let mut imports = pe.imports();
    assert!(imports.next().expect("one error item").is_err());
    assert!(imports.next().is_none());

    // A descriptor without a DLL name is malformed.
    let mut bytes = DEMO.to_vec();
    bytes[descriptor_offset + 12..descriptor_offset + 16].fill(0);
    let pe = parse(&bytes);
    let mut imports = pe.imports();
    assert!(imports.next().expect("one error item").is_err());
    assert!(imports.next().is_none());
}

#[test]
fn every_truncated_prefix_is_handled_without_panicking() {
    for len in 0..=DEMO.len() {
        let prefix = &DEMO[..len];
        match PeFile::parse(prefix) {
            Ok(pe) => {
                let _ = pe.machine();
                let _ = pe.image_base();
                let _ = pe.size_of_image();
                let _ = pe.entry_point_rva();
                let _ = pe.subsystem();
                let _ = pe.is_pe32_plus();
                let _ = pe.size_of_headers();
                let _ = pe.section_alignment();
                let _ = pe.file_alignment();
                let _ = pe.data_directory(0);
                let _ = pe.data_directory(5);
                let _ = pe.rva_to_file_offset(0x1000);
                for section in pe.sections() {
                    let _ = section.name_bytes();
                    let _ = section.contains_rva(0x1000);
                }
                for import in pe.imports().take(64) {
                    let _ = import;
                }
                for relocation in pe.relocations().take(64) {
                    let _ = relocation;
                }
                let _ = pe.export_directory();
                let mut image = vec![0u8; pe.size_of_image() as usize];
                let _ = map_image(&pe, &mut image);
            }
            Err(_) => {}
        }
    }
}

#[test]
fn corrupted_headers_return_typed_errors() {
    assert_eq!(PeFile::parse(&DEMO[..63]).unwrap_err(), PeError::TooShort);

    let mut bytes = DEMO.to_vec();
    bytes[0] = b'X';
    assert_eq!(PeFile::parse(&bytes).unwrap_err(), PeError::BadDosMagic);

    let mut bytes = DEMO.to_vec();
    bytes[0x78] = b'X';
    assert_eq!(PeFile::parse(&bytes).unwrap_err(), PeError::BadPeSignature);

    let mut bytes = DEMO.to_vec();
    bytes[0x3c..0x40].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    assert_eq!(PeFile::parse(&bytes).unwrap_err(), PeError::InvalidPeOffset);

    let mut bytes = DEMO.to_vec();
    // NumberOfSections in the COFF header.
    bytes[0x7e..0x80].copy_from_slice(&0xffffu16.to_le_bytes());
    assert_eq!(
        PeFile::parse(&bytes).unwrap_err(),
        PeError::TruncatedSectionTable
    );

    let mut bytes = DEMO.to_vec();
    // SizeOfOptionalHeader in the COFF header.
    bytes[0x8c..0x8e].copy_from_slice(&0xffffu16.to_le_bytes());
    assert_eq!(
        PeFile::parse(&bytes).unwrap_err(),
        PeError::TruncatedOptionalHeader
    );

    let mut bytes = DEMO.to_vec();
    bytes[0x90..0x92].fill(0);
    assert_eq!(
        PeFile::parse(&bytes).unwrap_err(),
        PeError::UnsupportedOptionalHeaderMagic
    );
}

#[test]
fn relocation_directory_absent_yields_nothing() {
    let pe = parse(DEMO);
    assert_eq!(pe.data_directory(5).unwrap().virtual_address, 0);
    assert_eq!(pe.relocations().count(), 0);
}

#[test]
fn relocation_kind_round_trips() {
    for raw in 0u8..16 {
        let kind = RelocKind::from_raw(raw);
        assert_eq!(kind.raw(), raw);
    }
    assert_eq!(RelocKind::from_raw(10), RelocKind::Dir64);
    assert_eq!(RelocKind::from_raw(3), RelocKind::HighLow);
    assert_eq!(RelocKind::from_raw(9), RelocKind::Unknown(9));
}
