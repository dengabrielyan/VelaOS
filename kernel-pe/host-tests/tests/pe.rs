//! Host tests for the kernel's PE-hosting additions.
//!
//! The kernel modules are included from the kernel source directly, so the
//! tests run exactly the code that ships in the UEFI binary. The demo
//! assumptions are cross-checked against the real `fixtures/demo.exe` with
//! the same pe-loader the kernel uses.

#![allow(dead_code)]

#[path = "../../src/uefi.rs"]
mod uefi;
#[path = "../../src/memmap.rs"]
mod memmap;
#[path = "../../src/frame.rs"]
mod frame;
#[path = "../../src/heap.rs"]
mod heap;
#[path = "../../src/peimage.rs"]
mod peimage;

use rustos_pe_loader::PeFile;

const DEMO: &[u8] = include_bytes!("../../../fixtures/demo.exe");

#[test]
fn demo_image_geometry_matches_the_kernel_allocator_math() {
    let pe = PeFile::parse(DEMO).expect("demo.exe must parse");
    assert!(pe.is_pe32_plus());
    assert_eq!(pe.machine(), 0x8664);
    assert_eq!(pe.entry_point_rva(), 0x1000);
    assert_eq!(pe.size_of_image(), 0x4000);
    // The kernel asks the frame allocator for exactly this many frames.
    assert_eq!(
        peimage::image_frame_count(pe.size_of_image() as usize, 4096),
        Some(4)
    );
}

#[test]
fn demo_imports_are_exactly_the_kernel32_surface() {
    let pe = PeFile::parse(DEMO).expect("demo.exe must parse");
    let mut names = std::vec::Vec::new();
    for import in pe.imports() {
        let import = import.expect("demo import table must be well formed");
        assert!(import.dll_name.eq_ignore_ascii_case(b"kernel32.dll"));
        names.push(std::str::from_utf8(import.name.expect("named import")).unwrap());
    }
    names.sort_unstable();
    assert_eq!(names, ["ExitProcess", "GetStdHandle", "WriteFile"]);
}

#[test]
fn demo_has_no_relocations_so_the_loader_must_accept_position_independence() {
    let pe = PeFile::parse(DEMO).expect("demo.exe must parse");
    // Data directory 5 is the base relocation table; kexec's no-relocation
    // path is what this demo exercises.
    let reloc = pe.data_directory(5);
    assert!(reloc.map(|d| d.virtual_address == 0 && d.size == 0).unwrap_or(true));
}
