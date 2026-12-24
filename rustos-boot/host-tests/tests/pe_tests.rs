//! Host-side tests for `src/pe.rs` (the same file is compiled into the UEFI
//! application): it must accept the real demo.exe and never panic on
//! truncated or corrupted input.

#[path = "../../src/pe.rs"]
mod pe;

use pe::{DIR_BASERELOC, DIR_IMPORT, PeImage};

static DEMO: &[u8] = include_bytes!("../../../fixtures/demo.exe");

#[test]
fn parses_the_real_demo_exe() {
    let image = PeImage::parse(DEMO).expect("demo.exe must parse");
    assert_eq!(image.image_base, 0x1_4000_0000);
    assert_eq!(image.entry_rva, 0x1000);
    assert_eq!(image.size_of_image, 0x4000);
    assert_eq!(image.size_of_headers, 0x400);
    assert_eq!(image.section_alignment, 0x1000);
    assert_eq!(image.file_alignment, 0x200);
    assert_eq!(image.subsystem, 3);
    assert_eq!(image.dll_characteristics, 0x8160);
    assert_eq!(image.sections().len(), 3);
    assert_eq!(image.sections()[0].name_str(), ".text");
    assert_eq!(image.sections()[0].copy_len(), 0x44);
    assert_eq!(image.sections()[1].name_str(), ".rdata");
    assert_eq!(image.sections()[2].name_str(), ".pdata");
    assert_eq!(image.dir(DIR_IMPORT).rva, 0x2088);
    assert_eq!(image.dir(DIR_BASERELOC).rva, 0);
}

#[test]
fn walks_the_import_table() {
    let image = PeImage::parse(DEMO).unwrap();
    let mut names = std::vec::Vec::new();
    for descriptor in image.import_descriptors() {
        let descriptor = descriptor.unwrap();
        assert_eq!(image.read_cstr(descriptor.dll_name_rva).unwrap(), "kernel32.dll");
        let thunk_rva = if descriptor.original_first_thunk != 0 {
            descriptor.original_first_thunk
        } else {
            descriptor.first_thunk
        };
        for thunk in image.thunks(thunk_rva) {
            let thunk = thunk.unwrap();
            assert_eq!(thunk & (1 << 63), 0, "demo has no ordinal imports");
            names.push(std::string::String::from(
                image.import_name((thunk & 0x7fff_ffff) as u32).unwrap(),
            ));
        }
    }
    assert_eq!(names, ["ExitProcess", "GetStdHandle", "WriteFile"]);
}

#[test]
fn truncated_input_never_panics() {
    for len in 0..DEMO.len() {
        let _ = PeImage::parse(&DEMO[..len]);
    }
}

#[test]
fn corrupted_input_never_panics() {
    let mut data = std::vec::Vec::from(DEMO);
    for offset in 0..data.len() {
        let original = data[offset];
        for value in [0x00u8, 0xff, original ^ 0x55] {
            data[offset] = value;
            // The result may be Ok (a mutation can stay valid) or Err; the
            // point is that the parser must not panic.
            let _ = PeImage::parse(&data);
        }
        data[offset] = original;
    }
}

// ---------------------------------------------------------------------------
// Synthetic PE with a relocation directory
// ---------------------------------------------------------------------------

fn put_u16(data: &mut [u8], offset: usize, value: u16) {
    data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(data: &mut [u8], offset: usize, value: u64) {
    data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// One executable section at RVA 0x1000 backed by file offset 0x200, plus
/// whatever relocation payload the test asks for.
fn synthetic_pe(relocation_payload: &[u8]) -> std::vec::Vec<u8> {
    const OPTIONAL: usize = 0x40 + 24;
    const SECTION_TABLE: usize = OPTIONAL + 240;
    const RAW: usize = 0x200;

    let mut data = std::vec![0u8; RAW + 0x200];
    data[0..2].copy_from_slice(b"MZ");
    put_u32(&mut data, 0x3c, 0x40);

    data[0x40..0x44].copy_from_slice(b"PE\0\0");
    put_u16(&mut data, 0x44, 0x8664); // Machine
    put_u16(&mut data, 0x46, 1); // NumberOfSections
    put_u16(&mut data, 0x54, 240); // SizeOfOptionalHeader

    put_u16(&mut data, OPTIONAL, 0x20b); // PE32+
    put_u32(&mut data, OPTIONAL + 16, 0x1000); // AddressOfEntryPoint
    put_u64(&mut data, OPTIONAL + 24, 0x1400_0000); // ImageBase
    put_u32(&mut data, OPTIONAL + 32, 0x1000); // SectionAlignment
    put_u32(&mut data, OPTIONAL + 36, 0x200); // FileAlignment
    put_u32(&mut data, OPTIONAL + 56, 0x2000); // SizeOfImage
    put_u32(&mut data, OPTIONAL + 60, 0x200); // SizeOfHeaders
    put_u16(&mut data, OPTIONAL + 68, 3); // Subsystem
    put_u32(&mut data, OPTIONAL + 108, 16); // NumberOfRvaAndSizes
    put_u32(&mut data, OPTIONAL + 112 + 5 * 8, 0x1000); // BaseReloc RVA
    put_u32(&mut data, OPTIONAL + 112 + 5 * 8 + 4, relocation_payload.len() as u32);

    data[SECTION_TABLE..SECTION_TABLE + 8].copy_from_slice(b".text\0\0\0");
    put_u32(&mut data, SECTION_TABLE + 8, 0x200); // VirtualSize
    put_u32(&mut data, SECTION_TABLE + 12, 0x1000); // VirtualAddress
    put_u32(&mut data, SECTION_TABLE + 16, 0x200); // SizeOfRawData
    put_u32(&mut data, SECTION_TABLE + 20, RAW as u32); // PointerToRawData
    put_u32(&mut data, SECTION_TABLE + 36, 0x6000_0020); // code | execute | read

    data[RAW..RAW + relocation_payload.len()].copy_from_slice(relocation_payload);
    data
}

#[test]
fn iterates_dir64_relocations() {
    // page 0x1000, block size 12, DIR64 @ 0x10, then ABSOLUTE padding.
    let mut payload = std::vec![0u8; 12];
    put_u32(&mut payload, 0, 0x1000);
    put_u32(&mut payload, 4, 12);
    put_u16(&mut payload, 8, 0xA010);
    put_u16(&mut payload, 10, 0x0000);
    let data = synthetic_pe(&payload);
    let image = PeImage::parse(&data).unwrap();
    let entries: std::vec::Vec<_> = image.relocations().map(|entry| entry.unwrap()).collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, 10);
    assert_eq!(entries[0].rva, 0x1010);
}

#[test]
fn rejects_a_broken_relocation_block() {
    // Odd block size: the parser must return an error, not loop or panic.
    let mut payload = std::vec![0u8; 8];
    put_u32(&mut payload, 0, 0x1000);
    put_u32(&mut payload, 4, 7);
    assert!(PeImage::parse(&synthetic_pe(&payload)).is_err());
}
