use rustos_elf_user::{
    load_elf64, ElfError, ElfLoadOptions, LoadedElf, PhysicalMemory, ELF_HEADER_SIZE, ELF_MAGIC,
    ELF_PHDR_SIZE, EM_X86_64, ET_DYN, ET_EXEC, MAX_STACK_PAGES, PF_R, PF_W, PF_X, PT_DYNAMIC,
    PT_GNU_STACK, PT_INTERP, PT_LOAD, PT_TLS,
};
use rustos_memory_core::paging::{FrameProvider, PagingError, PAGE_SIZE};
use rustos_process_vm::{NoTlbFlush, ProcessVm, Prot, VmError, VmKind, VmState, USER_SPACE_LIMIT};

const PAGE: usize = PAGE_SIZE as usize;
const STACK_ADDRESS: u64 = 0x6000_0000;

#[repr(align(4096))]
struct Page([u8; PAGE]);

struct TestPool {
    pages: Vec<Box<Page>>,
    frames: Vec<u64>,
    allocated: Vec<bool>,
    live: usize,
}

impl TestPool {
    fn new(capacity: usize) -> Self {
        let mut pages = Vec::with_capacity(capacity);
        let mut frames = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            let mut page = Box::new(Page([0u8; PAGE]));
            frames.push(page.0.as_mut_ptr() as u64);
            pages.push(page);
        }
        Self {
            pages,
            frames,
            allocated: vec![false; capacity],
            live: 0,
        }
    }

    fn live(&self) -> usize {
        self.live
    }
}

impl FrameProvider for TestPool {
    fn alloc_frame(&mut self) -> Option<u64> {
        let index = self.allocated.iter().position(|used| !used)?;
        let ptr = self.pages[index].0.as_mut_ptr();
        // SAFETY: this page is exclusively allocated to the caller and is
        // large enough for a 4 KiB page-table/data frame.
        unsafe {
            core::ptr::write_bytes(ptr, 0, PAGE);
        }
        self.allocated[index] = true;
        self.live += 1;
        Some(ptr as u64)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let Some(index) = self.frames.iter().position(|candidate| *candidate == frame) else {
            return Err(PagingError::OutOfRange);
        };
        if !self.allocated[index] {
            return Err(PagingError::DoubleFree);
        }
        self.allocated[index] = false;
        self.live -= 1;
        Ok(())
    }
}

struct HostMemory;

impl PhysicalMemory for HostMemory {
    fn write_phys(&mut self, phys: u64, data: &[u8]) -> Result<(), ElfError> {
        if phys == 0 {
            return Err(ElfError::MemoryWrite(phys));
        }
        // SAFETY: tests pass physical addresses returned by the frame pool's
        // real 4 KiB `Page` allocations, and the loader supplies a slice
        // wholly within one translated page.
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), phys as *mut u8, data.len());
        }
        Ok(())
    }
}

struct FailingMemory;

impl PhysicalMemory for FailingMemory {
    fn write_phys(&mut self, phys: u64, _data: &[u8]) -> Result<(), ElfError> {
        Err(ElfError::MemoryWrite(phys))
    }
}

fn read_user(vm: &ProcessVm<TestPool>, virt: u64, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut pos = 0usize;
    while pos < len {
        let address = virt + pos as u64;
        let page = address & !(PAGE_SIZE - 1);
        let in_page = (address - page) as usize;
        let chunk = (len - pos).min(PAGE - in_page);
        let phys = vm
            .translate(address)
            .expect("test reads a mapped user address");
        // SAFETY: `translate` returned the physical address of a live frame
        // owned by the test pool; `chunk` stays inside that 4 KiB page.
        let bytes = unsafe { core::slice::from_raw_parts(phys as *const u8, chunk) };
        out.extend_from_slice(bytes);
        pos += chunk;
    }
    out
}

#[derive(Clone)]
struct SegmentSpec {
    vaddr: u64,
    memsz: u64,
    data: Vec<u8>,
    flags: u32,
    align: u64,
}

impl SegmentSpec {
    fn new(vaddr: u64, flags: u32, data: &[u8]) -> Self {
        Self {
            vaddr,
            memsz: data.len() as u64,
            data: data.to_vec(),
            flags,
            align: PAGE_SIZE,
        }
    }

    fn memsz(mut self, memsz: u64) -> Self {
        self.memsz = memsz;
        self
    }

    fn align(mut self, align: u64) -> Self {
        self.align = align;
        self
    }
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut buffer = [0u8; 8];
    buffer.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(buffer)
}

fn build_elf(file_type: u16, entry: u64, segments: &[SegmentSpec]) -> Vec<u8> {
    let ph_end = ELF_HEADER_SIZE + segments.len() * ELF_PHDR_SIZE;
    let mut offsets = Vec::with_capacity(segments.len());
    let mut cursor = ((ph_end + PAGE - 1) / PAGE * PAGE) as u64;
    for segment in segments {
        let low = segment.vaddr & (PAGE_SIZE - 1);
        let remainder = cursor & (PAGE_SIZE - 1);
        if remainder <= low {
            cursor += low - remainder;
        } else {
            cursor += PAGE_SIZE - remainder + low;
        }
        offsets.push(cursor);
        cursor += segment.data.len() as u64;
    }
    let total = (cursor as usize).max(ph_end);
    let mut bytes = vec![0u8; total];

    bytes[0..4].copy_from_slice(&ELF_MAGIC);
    bytes[4] = 2; // ELFCLASS64
    bytes[5] = 1; // ELFDATA2LSB
    bytes[6] = 1; // EV_CURRENT
    put_u16(&mut bytes, 16, file_type);
    put_u16(&mut bytes, 18, EM_X86_64);
    put_u32(&mut bytes, 20, 1);
    put_u64(&mut bytes, 24, entry);
    put_u64(&mut bytes, 32, ELF_HEADER_SIZE as u64);
    put_u16(&mut bytes, 52, ELF_HEADER_SIZE as u16);
    put_u16(&mut bytes, 54, ELF_PHDR_SIZE as u16);
    put_u16(&mut bytes, 56, segments.len() as u16);
    put_u16(&mut bytes, 58, ELF_PHDR_SIZE as u16);

    for (index, segment) in segments.iter().enumerate() {
        let header = ELF_HEADER_SIZE + index * ELF_PHDR_SIZE;
        put_u32(&mut bytes, header, PT_LOAD);
        put_u32(&mut bytes, header + 4, segment.flags);
        put_u64(&mut bytes, header + 8, offsets[index]);
        put_u64(&mut bytes, header + 16, segment.vaddr);
        put_u64(&mut bytes, header + 24, 0);
        put_u64(&mut bytes, header + 32, segment.data.len() as u64);
        put_u64(&mut bytes, header + 40, segment.memsz);
        put_u64(&mut bytes, header + 48, segment.align);
        let data_start = offsets[index] as usize;
        let data_end = data_start + segment.data.len();
        bytes[data_start..data_end].copy_from_slice(&segment.data);
    }
    bytes
}

fn simple_elf() -> Vec<u8> {
    build_elf(
        ET_EXEC,
        0x4000_0004,
        &[SegmentSpec::new(
            0x4000_0000,
            PF_R | PF_X,
            &[0x90, 0x90, 0x90, 0x90, 0xc3],
        )],
    )
}

fn valid_options() -> ElfLoadOptions {
    ElfLoadOptions {
        load_bias: 0,
        stack_pages: 2,
        stack_address: Some(STACK_ADDRESS),
    }
}

fn new_vm() -> ProcessVm<TestPool> {
    ProcessVm::<TestPool>::new(TestPool::new(128)).expect("fresh VM")
}

#[test]
fn loads_static_exec_segments_bss_and_stack_guard() {
    let bytes = build_elf(
        ET_EXEC,
        0x4000_0010,
        &[
            SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90u8; 32]).memsz(0x3000),
            SegmentSpec::new(0x4040_0000, PF_R | PF_W, &[0x11, 0x22, 0x33, 0x44]).memsz(0x2000),
        ],
    );
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;
    let loaded = load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options())
        .expect("valid ELF loads");

    assert_eq!(loaded.entry, 0x4000_0010);
    assert_eq!(loaded.load_bias, 0);
    assert_eq!(loaded.load_segments, 2);
    assert_eq!(loaded.image_start, 0x4000_0000);
    assert_eq!(loaded.image_end, 0x4040_2000);
    assert_eq!(loaded.pml4_phys, vm.pml4_phys());

    assert_eq!(read_user(&vm, 0x4000_0000, 32), vec![0x90u8; 32]);
    assert!(read_user(&vm, 0x4000_0020, 0x80)
        .iter()
        .all(|byte| *byte == 0));
    assert_eq!(
        read_user(&vm, 0x4040_0000, 4),
        vec![0x11u8, 0x22, 0x33, 0x44]
    );
    assert!(read_user(&vm, 0x4040_0004, 0x80)
        .iter()
        .all(|byte| *byte == 0));

    let rx = vm.find_vma(0x4000_0000).expect("RX VMA");
    assert_eq!(rx.state, VmState::Committed);
    assert_eq!(rx.prot, Prot::READ_EXECUTE);
    assert_eq!(rx.end(), 0x4000_3000);
    assert!(vm.find_vma(0x4000_3000).is_none());
    let rw = vm.find_vma(0x4040_0000).expect("RW VMA");
    assert_eq!(rw.state, VmState::Committed);
    assert_eq!(rw.prot, Prot::READ_WRITE);
    assert_eq!(rw.end(), 0x4040_2000);

    assert_eq!(loaded.stack.guard.start, STACK_ADDRESS);
    assert_eq!(loaded.stack.guard.len, PAGE_SIZE);
    assert_eq!(loaded.stack.usable.start, STACK_ADDRESS + PAGE_SIZE);
    assert_eq!(loaded.stack.usable.len, 2 * PAGE_SIZE);
    assert_eq!(loaded.stack_top, STACK_ADDRESS + 3 * PAGE_SIZE);
    assert!(vm.translate(loaded.stack.guard.start).is_none());
    assert_eq!(
        vm.find_vma(loaded.stack.guard.start)
            .expect("guard VMA")
            .state,
        VmState::Guard
    );
    assert!(vm.translate(loaded.stack_top - 1).is_some());
    assert_eq!(
        vm.find_vma(loaded.stack_top - 1).expect("stack VMA").prot,
        Prot::READ_WRITE
    );

    assert!(vm.frames().live() > 0);
    vm.destroy(&mut tlb).expect("teardown succeeds");
}

#[test]
fn shared_page_with_same_protection_is_merged_and_both_payloads_written() {
    let bytes = build_elf(
        ET_EXEC,
        0x5000_0100,
        &[
            SegmentSpec::new(0x5000_0100, PF_R | PF_X, &[0xaa; 16]),
            SegmentSpec::new(0x5000_0200, PF_R | PF_X, &[0xbb; 16]),
        ],
    );
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;
    let loaded = load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options())
        .expect("shared page with same protection loads");
    assert_eq!(loaded.image_start, 0x5000_0000);
    assert_eq!(loaded.image_end, 0x5000_1000);
    assert_eq!(loaded.load_segments, 2);
    assert_eq!(read_user(&vm, 0x5000_0100, 16), vec![0xaau8; 16]);
    assert_eq!(read_user(&vm, 0x5000_0200, 16), vec![0xbbu8; 16]);
    let first = vm.translate(0x5000_0100).unwrap();
    let second = vm.translate(0x5000_0200).unwrap();
    assert_eq!(
        first & !(PAGE_SIZE - 1),
        second & !(PAGE_SIZE - 1),
        "both segments must share one physical page"
    );
    assert_eq!(vm.find_vma(0x5000_0000).unwrap().prot, Prot::READ_EXECUTE);
    vm.destroy(&mut tlb).expect("teardown succeeds");
}

#[test]
fn adjacent_pages_with_different_protections_stay_separate() {
    let bytes = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[
            SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90; 16]).memsz(PAGE_SIZE),
            SegmentSpec::new(0x4000_1000, PF_R | PF_W, &[0x42; 16]).memsz(PAGE_SIZE),
        ],
    );
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;
    let loaded = load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options())
        .expect("adjacent RX/RW pages load");
    assert_eq!(loaded.image_start, 0x4000_0000);
    assert_eq!(loaded.image_end, 0x4000_2000);
    assert_eq!(
        vm.find_vma(0x4000_0000).expect("RX VMA").prot,
        Prot::READ_EXECUTE
    );
    assert_eq!(
        vm.find_vma(0x4000_1000).expect("RW VMA").prot,
        Prot::READ_WRITE
    );
    assert_eq!(read_user(&vm, 0x4000_1000, 16), vec![0x42u8; 16]);
    vm.destroy(&mut tlb).expect("teardown succeeds");
}

#[test]
fn shared_page_with_conflicting_protections_is_rejected_without_mapping() {
    let bytes = build_elf(
        ET_EXEC,
        0x5000_0100,
        &[
            SegmentSpec::new(0x5000_0100, PF_R | PF_X, &[0x11; 16]),
            SegmentSpec::new(0x5000_0200, PF_R | PF_W, &[0x22; 16]),
        ],
    );
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::PageProtectionConflict)
    );
    assert_eq!(vm.vma_count(), 0);
}

#[test]
fn entry_must_be_file_backed_and_executable() {
    let mut bytes = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[
            SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90; 8]).memsz(0x2000),
            SegmentSpec::new(0x4020_0000, PF_R | PF_W, &[0x11; 8]),
        ],
    );
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;
    // Entry inside the executable segment's file bytes would be valid, but
    // our helper points at the segment start. Move it into the BSS tail.
    put_u64(&mut bytes, 24, 0x4000_0008);
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::EntryNotExecutable)
    );
    // Entry in a writable segment is not executable.
    put_u64(&mut bytes, 24, 0x4020_0000);
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::EntryNotExecutable)
    );
    // Entry outside all segments is rejected.
    put_u64(&mut bytes, 24, 0x5000_0000);
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::EntryNotExecutable)
    );
    assert_eq!(vm.vma_count(), 0);
}

#[test]
fn rejects_overlap_wx_invalid_flags_and_segment_geometry() {
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;

    let overlap = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[
            SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90; 16]),
            SegmentSpec::new(0x4000_0008, PF_R | PF_X, &[0xcc; 16]),
        ],
    );
    assert_eq!(
        load_elf64(&overlap, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::OverlappingSegments)
    );

    let wx = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[SegmentSpec::new(
            0x4000_0000,
            PF_R | PF_W | PF_X,
            &[0x90; 16],
        )],
    );
    assert_eq!(
        load_elf64(&wx, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::WxSegment(0))
    );

    let invalid_flags = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[SegmentSpec::new(0x4000_0000, PF_R | 0x10, &[0x90; 16])],
    );
    assert_eq!(
        load_elf64(
            &invalid_flags,
            &mut vm,
            &mut memory,
            &mut tlb,
            valid_options()
        ),
        Err(ElfError::InvalidSegmentFlags(0))
    );

    let mut misaligned = simple_elf();
    let original_offset = get_u64(&misaligned, ELF_HEADER_SIZE + 8);
    put_u64(&mut misaligned, ELF_HEADER_SIZE + 8, original_offset + 1);
    assert_eq!(
        load_elf64(&misaligned, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::MisalignedSegment(0))
    );

    let bad_align = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90; 16]).align(3)],
    );
    assert_eq!(
        load_elf64(&bad_align, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::InvalidSegmentAlign(0))
    );

    let filesz_over_memsz = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90; 16]).memsz(8)],
    );
    assert_eq!(
        load_elf64(
            &filesz_over_memsz,
            &mut vm,
            &mut memory,
            &mut tlb,
            valid_options()
        ),
        Err(ElfError::InvalidSegment(0))
    );

    let mut outside_file = simple_elf();
    put_u64(&mut outside_file, ELF_HEADER_SIZE + 8, 0x10_0000);
    assert_eq!(
        load_elf64(
            &outside_file,
            &mut vm,
            &mut memory,
            &mut tlb,
            valid_options()
        ),
        Err(ElfError::SegmentOutOfFile(0))
    );

    let outside_user = build_elf(
        ET_EXEC,
        USER_SPACE_LIMIT - PAGE_SIZE + 4,
        &[
            SegmentSpec::new(USER_SPACE_LIMIT - PAGE_SIZE, PF_R | PF_X, &[0x90; 16])
                .memsz(2 * PAGE_SIZE),
        ],
    );
    assert_eq!(
        load_elf64(
            &outside_user,
            &mut vm,
            &mut memory,
            &mut tlb,
            valid_options()
        ),
        Err(ElfError::SegmentOutsideUserSpace(0))
    );

    let empty = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[]).memsz(0)],
    );
    assert_eq!(
        load_elf64(&empty, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::NoLoadableSegments)
    );
    assert_eq!(vm.vma_count(), 0);
}

#[test]
fn rejects_malformed_headers_and_unsupported_program_headers() {
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;

    assert_eq!(
        load_elf64(&[0u8; 12], &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::TooSmall)
    );

    let cases: [(fn(&mut Vec<u8>), ElfError); 13] = [
        (|b| b[0] = 0, ElfError::BadMagic),
        (|b| b[4] = 1, ElfError::BadClass),
        (|b| b[5] = 2, ElfError::BadDataEncoding),
        (|b| b[6] = 0, ElfError::BadIdentVersion),
        (|b| put_u16(b, 18, 183), ElfError::UnsupportedMachine(183)),
        (|b| put_u16(b, 16, 1), ElfError::UnsupportedType(1)),
        (|b| put_u32(b, 20, 2), ElfError::InvalidHeader),
        (|b| put_u16(b, 52, 63), ElfError::InvalidHeader),
        (|b| put_u16(b, 54, 55), ElfError::InvalidHeader),
        (|b| put_u16(b, 56, 0), ElfError::NoProgramHeaders),
        (
            |b| {
                let len = b.len() as u64;
                put_u64(b, 32, len);
            },
            ElfError::ProgramHeaderTableOutOfBounds,
        ),
        (
            |b| put_u32(b, ELF_HEADER_SIZE, PT_INTERP),
            ElfError::UnsupportedInterpreter,
        ),
        (
            |b| put_u32(b, ELF_HEADER_SIZE, PT_DYNAMIC),
            ElfError::UnsupportedDynamic,
        ),
    ];
    for (mutate, expected) in cases {
        let mut bytes = simple_elf();
        mutate(&mut bytes);
        assert_eq!(
            load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid_options()),
            Err(expected)
        );
    }

    let mut tls = simple_elf();
    put_u32(&mut tls, ELF_HEADER_SIZE, PT_TLS);
    assert_eq!(
        load_elf64(&tls, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::UnsupportedTls)
    );

    let mut exec_stack = simple_elf();
    put_u32(&mut exec_stack, ELF_HEADER_SIZE, PT_GNU_STACK);
    put_u32(&mut exec_stack, ELF_HEADER_SIZE + 4, PF_R | PF_X);
    assert_eq!(
        load_elf64(&exec_stack, &mut vm, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::ExecutableStackRequested)
    );
    assert_eq!(vm.vma_count(), 0);
}

#[test]
fn et_dyn_requires_explicit_aligned_bias_and_maps_biased_image() {
    let bytes = build_elf(
        ET_DYN,
        0x4,
        &[SegmentSpec::new(0, PF_R | PF_X, &[0x55; 16]).memsz(0x100)],
    );
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;

    let missing_bias = ElfLoadOptions {
        load_bias: 0,
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, missing_bias),
        Err(ElfError::MissingLoadBias)
    );
    let unaligned_bias = ElfLoadOptions {
        load_bias: 0x4000_0123,
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, unaligned_bias),
        Err(ElfError::InvalidLoadBias)
    );
    assert_eq!(vm.vma_count(), 0);

    let exec_with_bias = build_elf(
        ET_EXEC,
        0x4000_0000,
        &[SegmentSpec::new(0x4000_0000, PF_R | PF_X, &[0x90; 16])],
    );
    let biased_exec = ElfLoadOptions {
        load_bias: 0x1000_0000,
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&exec_with_bias, &mut vm, &mut memory, &mut tlb, biased_exec),
        Err(ElfError::InvalidLoadBias)
    );

    let valid = ElfLoadOptions {
        load_bias: 0x4000_0000,
        ..valid_options()
    };
    let loaded = load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, valid)
        .expect("ET_DYN with explicit bias loads");
    assert_eq!(loaded.entry, 0x4000_0004);
    assert_eq!(loaded.load_bias, 0x4000_0000);
    assert_eq!(loaded.image_start, 0x4000_0000);
    assert_eq!(loaded.image_end, 0x4000_1000);
    assert_eq!(read_user(&vm, 0x4000_0000, 16), vec![0x55u8; 16]);
    assert!(read_user(&vm, 0x4000_0010, 0x40)
        .iter()
        .all(|byte| *byte == 0));
    vm.destroy(&mut tlb).expect("teardown succeeds");
}

#[test]
fn invalid_stack_options_fail_before_any_mapping() {
    let bytes = simple_elf();
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;

    let zero = ElfLoadOptions {
        stack_pages: 0,
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, zero),
        Err(ElfError::InvalidStackParameters)
    );
    let too_many = ElfLoadOptions {
        stack_pages: MAX_STACK_PAGES + 1,
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, too_many),
        Err(ElfError::InvalidStackParameters)
    );
    let unaligned = ElfLoadOptions {
        stack_address: Some(STACK_ADDRESS + 1),
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, unaligned),
        Err(ElfError::InvalidStackParameters)
    );
    let outside = ElfLoadOptions {
        stack_pages: 2,
        stack_address: Some(USER_SPACE_LIMIT - PAGE_SIZE),
        ..valid_options()
    };
    assert_eq!(
        load_elf64(&bytes, &mut vm, &mut memory, &mut tlb, outside),
        Err(ElfError::StackOutsideUserSpace)
    );
    assert_eq!(vm.vma_count(), 0);

    let top_image = build_elf(
        ET_EXEC,
        USER_SPACE_LIMIT - 2 * PAGE_SIZE + 4,
        &[
            SegmentSpec::new(USER_SPACE_LIMIT - 2 * PAGE_SIZE, PF_R | PF_X, &[0x90; 16])
                .memsz(2 * PAGE_SIZE),
        ],
    );
    let default_stack = ElfLoadOptions::new();
    assert_eq!(
        load_elf64(&top_image, &mut vm, &mut memory, &mut tlb, default_stack),
        Err(ElfError::Vm(VmError::Overlap))
    );
    assert_eq!(vm.vma_count(), 0);
}

#[test]
fn memory_write_failures_and_existing_vm_overlaps_propagate() {
    let bytes = simple_elf();
    let mut vm = new_vm();
    let mut tlb = NoTlbFlush;
    let mut failing = FailingMemory;
    match load_elf64(&bytes, &mut vm, &mut failing, &mut tlb, valid_options()) {
        Err(ElfError::MemoryWrite(_)) => {}
        (other) => panic!("expected MemoryWrite, got {other:?}"),
    }
    // The supplied VM is caller-owned after a mid-load failure.
    assert!(vm.vma_count() > 0);

    let mut vm2 = new_vm();
    let mut memory = HostMemory;
    vm2.reserve(0x4000_0000, PAGE_SIZE, VmKind::Private)
        .expect("pre-existing reservation");
    assert_eq!(
        load_elf64(&bytes, &mut vm2, &mut memory, &mut tlb, valid_options()),
        Err(ElfError::Vm(VmError::Overlap))
    );
    assert_eq!(vm2.vma_count(), 1);
    let _ = vm2.destroy(&mut tlb);
    let _ = vm.destroy(&mut tlb);
}

#[test]
fn default_options_choose_page_aligned_stack_below_user_limit() {
    let bytes = simple_elf();
    let mut vm = new_vm();
    let mut memory = HostMemory;
    let mut tlb = NoTlbFlush;
    let loaded: LoadedElf = load_elf64(
        &bytes,
        &mut vm,
        &mut memory,
        &mut tlb,
        ElfLoadOptions::new(),
    )
    .expect("default stack location loads");
    assert_eq!(loaded.stack.guard.len, PAGE_SIZE);
    assert_eq!(loaded.stack.usable.len, 64 * PAGE_SIZE);
    assert_eq!(loaded.stack_top, USER_SPACE_LIMIT);
    assert!(vm.translate(loaded.stack.guard.start).is_none());
    assert!(vm.translate(loaded.stack_top - 1).is_some());
    vm.destroy(&mut tlb).expect("teardown succeeds");
}
