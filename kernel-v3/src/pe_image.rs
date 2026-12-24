// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Host-testable PE image policy for the kernel-v3 loader.
//!
//! `pe_host.rs` owns the privileged ring-3 setup (private PML4, guard, TSS,
//! IDT and TLB); this module owns the pure decisions around it:
//!
//! * hard limits for the file buffer, mapped image and dynamic user stack;
//! * strict section validation via `rustos-pe-loader`;
//! * computing a non-overlapping user layout (`PeRunConfig`) with a guard page
//!   below the stack and all regions inside the process's PML4 slot;
//! * deriving stack pages from the PE optional header instead of using a single
//!   fixed 16-page stack.
//!
//! The module does not allocate memory, touch page tables or execute code. It
//! is compiled into the host-testable library half of kernel-v3 and reused by
//! `pe_host.rs` in the UEFI binary.

use core::fmt;

use rustos_pe_kernel::{PeKernelError, PeRunConfig};
use rustos_pe_loader::{PeError, PeFile};

/// Base address of every ring-3 PE image.
pub const IMAGE_BASE: u64 = 0x0000_7FFF_0000_0000;

/// 4 KiB page size used by the process VM.
pub const PAGE_SIZE: u64 = 4096;

/// Exclusive end of the low canonical user half.
pub const USER_SPACE_LIMIT: u64 = 0x0000_8000_0000_0000;

/// Minimum usable user stack (16 pages = 64 KiB), preserving the old size.
pub const MIN_STACK_PAGES: u64 = 16;

/// Maximum usable user stack (128 pages = 512 KiB).
pub const MAX_STACK_PAGES: u64 = 128;

/// Maximum mapped PE image (256 pages = 1 MiB).
pub const MAX_IMAGE_PAGES: u64 = 256;

/// Maximum accepted `.exe` file size (1 MiB).
///
/// The practical heap limit is reported separately if allocation fails; this
/// bound prevents absurd integer sizes from reaching the heap allocator.
pub const MAX_PROGRAM_BYTES: usize = 1024 * 1024;

/// Maximum user pages needed by any accepted layout
/// (`MAX_IMAGE_PAGES + thunk + MAX_STACK_PAGES`).
pub const MAX_LAYOUT_USER_PAGES: u64 = MAX_IMAGE_PAGES + 1 + MAX_STACK_PAGES;

/// PML4 slot used by the process image, thunk and stack.
pub const PROCESS_SLOT: usize = (IMAGE_BASE >> 39) as usize;

/// Why an image cannot be laid out or loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// The PE parser/validator rejected the file.
    Pe(PeError),
    /// Empty input file.
    EmptyImage,
    /// File size exceeds [`MAX_PROGRAM_BYTES`].
    FileTooLarge { size: u64, max: usize },
    /// Zero or non-page-sized `SizeOfImage`.
    InvalidImageSize,
    /// Mapped image needs more than [`MAX_IMAGE_PAGES`] pages.
    ImageTooLarge { pages: u64, max: u64 },
    /// Address arithmetic overflowed.
    AddressOverflow,
    /// Layout leaves the low canonical half or the dedicated PML4 slot.
    OutsideProcessSlot,
    /// `PeRunConfig::validate` rejected the computed layout (for example the
    /// pe-kernel user-page or region capacity).
    Config(PeKernelError),
}

impl From<PeError> for ImageError {
    fn from(error: PeError) -> Self {
        Self::Pe(error)
    }
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pe(error) => write!(f, "PE error: {error}"),
            Self::EmptyImage => f.write_str("empty PE image file"),
            Self::FileTooLarge { size, max } => {
                write!(f, "PE file is {size} bytes, maximum is {max}")
            }
            Self::InvalidImageSize => f.write_str("invalid or non-page-sized PE image size"),
            Self::ImageTooLarge { pages, max } => {
                write!(f, "PE image needs {pages} pages, maximum is {max}")
            }
            Self::AddressOverflow => f.write_str("PE image layout address overflow"),
            Self::OutsideProcessSlot => {
                f.write_str("PE image layout leaves the process address slot")
            }
            Self::Config(error) => write!(f, "PE layout rejected: {error}"),
        }
    }
}

/// Computed user-space layout for one PE run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLayout {
    /// Base of the mapped image.
    pub image_base: u64,
    /// Number of 4 KiB pages occupied by `SizeOfImage`.
    pub image_pages: u64,
    /// Single RX thunk page immediately after the image.
    pub thunk_base: u64,
    /// Unmapped stack guard page immediately after the thunk page.
    pub stack_guard: u64,
    /// First usable stack page (immediately above the guard).
    pub stack_bottom: u64,
    /// Usable stack pages.
    pub stack_pages: u64,
    /// Exclusive top of the usable stack.
    pub stack_top: u64,
}

impl ImageLayout {
    /// Convert to the `rustos-pe-kernel` configuration.
    pub const fn config(&self) -> PeRunConfig {
        PeRunConfig {
            image_base: self.image_base,
            image_max_pages: self.image_pages,
            thunk_base: self.thunk_base,
            stack_bottom: self.stack_bottom,
            stack_pages: self.stack_pages,
        }
    }

    /// PML4 slot containing the image, thunk and stack.
    pub const fn process_slot(&self) -> usize {
        (self.image_base >> 39) as usize
    }

    /// Total user pages mapped by the service (image + thunk + stack).
    pub const fn total_user_pages(&self) -> u64 {
        self.image_pages + 1 + self.stack_pages
    }

    /// Validate address ordering, canonical bounds and the pe-kernel capacity.
    pub fn validate(&self) -> Result<(), ImageError> {
        if self.image_base != IMAGE_BASE
            || self.image_base % PAGE_SIZE != 0
            || self.image_pages == 0
            || self.image_pages > MAX_IMAGE_PAGES
            || self.stack_pages < MIN_STACK_PAGES
            || self.stack_pages > MAX_STACK_PAGES
        {
            return Err(ImageError::InvalidImageSize);
        }
        let image_end = self
            .image_base
            .checked_add(
                self.image_pages
                    .checked_mul(PAGE_SIZE)
                    .ok_or(ImageError::AddressOverflow)?,
            )
            .ok_or(ImageError::AddressOverflow)?;
        if self.thunk_base != image_end
            || self.stack_guard
                != self
                    .thunk_base
                    .checked_add(PAGE_SIZE)
                    .ok_or(ImageError::AddressOverflow)?
            || self.stack_bottom
                != self
                    .stack_guard
                    .checked_add(PAGE_SIZE)
                    .ok_or(ImageError::AddressOverflow)?
            || self.stack_top
                != self
                    .stack_bottom
                    .checked_add(
                        self.stack_pages
                            .checked_mul(PAGE_SIZE)
                            .ok_or(ImageError::AddressOverflow)?,
                    )
                    .ok_or(ImageError::AddressOverflow)?
        {
            return Err(ImageError::OutsideProcessSlot);
        }
        if self.stack_top > USER_SPACE_LIMIT
            || (self.image_base >> 39) != PROCESS_SLOT as u64
            || ((self.stack_top - 1) >> 39) != PROCESS_SLOT as u64
        {
            return Err(ImageError::OutsideProcessSlot);
        }
        self.config()
            .validate()
            .map_err(ImageError::Config)?;
        Ok(())
    }
}

/// Compute stack pages from the PE optional header.
///
/// Uses the larger of `SizeOfStackReserve` and `SizeOfStackCommit`, rounded up
/// to 4 KiB and clamped to `[MIN_STACK_PAGES, MAX_STACK_PAGES]`. A header with
/// both fields zero gets the minimum legacy stack.
pub fn stack_pages_for_pe(pe: &PeFile<'_>) -> u64 {
    let optional = pe.optional_header();
    let reserve_pages = optional.size_of_stack_reserve.div_ceil(PAGE_SIZE);
    let commit_pages = optional.size_of_stack_commit.div_ceil(PAGE_SIZE);
    let requested = reserve_pages.max(commit_pages);
    if requested == 0 {
        MIN_STACK_PAGES
    } else {
        requested.clamp(MIN_STACK_PAGES, MAX_STACK_PAGES)
    }
}

/// Compute the complete non-overlapping layout for a parsed PE.
pub fn layout_for_pe(pe: &PeFile<'_>) -> Result<ImageLayout, ImageError> {
    pe.validate_sections()?;
    let image_size = u64::from(pe.size_of_image());
    if image_size == 0 || image_size % PAGE_SIZE != 0 {
        return Err(ImageError::InvalidImageSize);
    }
    let image_pages = image_size / PAGE_SIZE;
    if image_pages == 0 {
        return Err(ImageError::InvalidImageSize);
    }
    if image_pages > MAX_IMAGE_PAGES {
        return Err(ImageError::ImageTooLarge {
            pages: image_pages,
            max: MAX_IMAGE_PAGES,
        });
    }
    let image_bytes = image_pages
        .checked_mul(PAGE_SIZE)
        .ok_or(ImageError::AddressOverflow)?;
    let thunk_base = IMAGE_BASE
        .checked_add(image_bytes)
        .ok_or(ImageError::AddressOverflow)?;
    let stack_guard = thunk_base
        .checked_add(PAGE_SIZE)
        .ok_or(ImageError::AddressOverflow)?;
    let stack_bottom = stack_guard
        .checked_add(PAGE_SIZE)
        .ok_or(ImageError::AddressOverflow)?;
    let stack_pages = stack_pages_for_pe(pe);
    let stack_top = stack_bottom
        .checked_add(
            stack_pages
                .checked_mul(PAGE_SIZE)
                .ok_or(ImageError::AddressOverflow)?,
        )
        .ok_or(ImageError::AddressOverflow)?;
    let layout = ImageLayout {
        image_base: IMAGE_BASE,
        image_pages,
        thunk_base,
        stack_guard,
        stack_bottom,
        stack_pages,
        stack_top,
    };
    layout.validate()?;
    Ok(layout)
}

/// Parse `image` and compute its layout.
pub fn layout_for_image(image: &[u8]) -> Result<ImageLayout, ImageError> {
    let pe = PeFile::parse(image)?;
    layout_for_pe(&pe)
}

/// Validate and convert a file size reported by the file source.
pub fn checked_program_size(size: u64) -> Result<usize, ImageError> {
    if size == 0 {
        return Err(ImageError::EmptyImage);
    }
    if size > MAX_PROGRAM_BYTES as u64 {
        return Err(ImageError::FileTooLarge {
            size,
            max: MAX_PROGRAM_BYTES,
        });
    }
    usize::try_from(size).map_err(|_| ImageError::FileTooLarge {
        size,
        max: MAX_PROGRAM_BYTES,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustos_pe_kernel::{
        prepare_image, ConsoleSink, PeKernelError, PeKernelHost, Ring3Setup, SyscallEntry,
        UserAccess, UserPageFlags,
    };

    #[repr(C, align(4096))]
    struct TestFrame([u8; 4096]);

    struct TestHost {
        frames: Vec<Box<TestFrame>>,
        mappings: Vec<(u64, u64, UserPageFlags)>,
        ranges: Vec<(u64, u64, UserAccess)>,
    }

    impl TestHost {
        fn new() -> Self {
            Self {
                frames: Vec::new(),
                mappings: Vec::new(),
                ranges: Vec::new(),
            }
        }
    }

    impl PeKernelHost for TestHost {
        fn alloc_user_frame(&mut self) -> Result<u64, PeKernelError> {
            let frame = Box::new(TestFrame([0u8; 4096]));
            let address = frame.0.as_ptr() as u64;
            self.frames.push(frame);
            Ok(address)
        }

        fn map_user_page(
            &mut self,
            va: u64,
            pa: u64,
            flags: UserPageFlags,
        ) -> Result<(), PeKernelError> {
            if va & 0xfff != 0 || pa & 0xfff != 0 {
                return Err(PeKernelError::MapFailed(va));
            }
            if self.mappings.iter().any(|(mapped, _, _)| *mapped == va) {
                return Err(PeKernelError::MapFailed(va));
            }
            self.mappings.push((va, pa, flags));
            Ok(())
        }

        fn translate_user(&self, va: u64) -> Option<u64> {
            let page = va & !0xfff;
            self.mappings
                .iter()
                .find(|(mapped, _, _)| *mapped == page)
                .map(|(_, pa, _)| pa + (va - page))
        }

        fn register_user_range(
            &mut self,
            range: rustos_pe_kernel::UserRange,
            access: UserAccess,
        ) -> Result<(), PeKernelError> {
            self.ranges.push((range.start(), range.end(), access));
            Ok(())
        }

        fn console_sink(&self) -> ConsoleSink {
            fn discard(_: &[u8]) {}
            discard
        }

        fn install_syscall_gate(&mut self, _entry: SyscallEntry) -> Result<(), PeKernelError> {
            Err(PeKernelError::NotSupported)
        }

        fn prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError> {
            Err(PeKernelError::NotSupported)
        }

        fn process_exited(&mut self, _code: u32) {}
    }

    const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");
    const CLOCK: &[u8] = include_bytes!("../../fixtures/clock/clock.exe");
    const HANDLES: &[u8] = include_bytes!("../../fixtures/handles/handles.exe");
    const NATIVE: &[u8] = include_bytes!("../../fixtures/win64/native.exe");
    const LARGE: &[u8] = include_bytes!("../../pe-loader/tests/fixtures/large.exe");

    fn put_u32(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(data: &mut [u8], offset: usize, value: u64) {
        data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn optional_offset(data: &[u8]) -> usize {
        let e_lfanew = u32::from_le_bytes(data[0x3c..0x40].try_into().unwrap()) as usize;
        e_lfanew + 4 + 20
    }

    #[test]
    fn layouts_for_all_real_fixtures_are_valid_and_dynamic() {
        for (name, image, expected_pages, expected_stack) in [
            ("demo", DEMO, 4u64, MAX_STACK_PAGES),
            ("clock", CLOCK, 3, MAX_STACK_PAGES),
            ("handles", HANDLES, 3, MAX_STACK_PAGES),
            ("native", NATIVE, 4, MAX_STACK_PAGES),
            ("large", LARGE, 29, MAX_STACK_PAGES),
        ] {
            let pe = PeFile::parse(image).unwrap_or_else(|e| panic!("{name}: {e}"));
            let layout = layout_for_pe(&pe).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(layout.image_pages, expected_pages, "{name}");
            assert_eq!(layout.stack_pages, expected_stack, "{name}");
            assert_eq!(layout.thunk_base, IMAGE_BASE + expected_pages * PAGE_SIZE);
            assert_eq!(layout.stack_guard, layout.thunk_base + PAGE_SIZE);
            assert_eq!(layout.stack_bottom, layout.stack_guard + PAGE_SIZE);
            assert_eq!(
                layout.stack_top,
                layout.stack_bottom + expected_stack * PAGE_SIZE
            );
            assert_eq!(layout.process_slot(), PROCESS_SLOT);
            assert_eq!(layout.total_user_pages(), expected_pages + 1 + expected_stack);
            layout.validate().unwrap();
            let config = layout.config();
            assert_eq!(config.image_max_pages, expected_pages);
            assert_eq!(config.stack_pages, expected_stack);
            assert_eq!(config.validate(), Ok(()));
        }
        // The old fixed limits would have rejected both the large image and
        // the dynamically sized stack.
        let large = layout_for_image(LARGE).unwrap();
        assert!(large.image_pages > 16);
        assert!(large.stack_pages > 16);
    }

    #[test]
    fn stack_size_comes_from_optional_header_and_is_bounded() {
        let opt = optional_offset(DEMO);
        // PE32+ stack reserve at +72, commit at +80.
        for (reserve, commit, expected) in [
            (0u64, 0u64, MIN_STACK_PAGES),
            (0x4000, 0, MIN_STACK_PAGES),        // 4 pages -> minimum 16
            (0x2_0000, 0x1000, 32),              // 128 KiB reserve -> 32
            (0, 0x4_0000, 64),                   // commit alone -> 64
            (0x10_0000, 0x1000, MAX_STACK_PAGES), // 1 MiB clamped to 128
            (u64::MAX, 0x1000, MAX_STACK_PAGES), // clamped, no overflow panic
        ] {
            let mut bytes = DEMO.to_vec();
            put_u64(&mut bytes, opt + 72, reserve);
            put_u64(&mut bytes, opt + 80, commit);
            let pe = PeFile::parse(&bytes).unwrap();
            let layout = layout_for_pe(&pe).unwrap();
            assert_eq!(
                layout.stack_pages, expected,
                "reserve={reserve:#x} commit={commit:#x}"
            );
            layout.validate().unwrap();
        }
    }

    #[test]
    fn over_limit_and_malformed_images_are_rejected_cleanly() {
        assert_eq!(layout_for_image(&[]), Err(ImageError::Pe(PeError::TooShort)));
        let mut too_large_image = DEMO.to_vec();
        let opt = optional_offset(&too_large_image);
        put_u32(&mut too_large_image, opt + 56, (MAX_IMAGE_PAGES as u32 + 1) * 4096);
        assert_eq!(
            layout_for_image(&too_large_image),
            Err(ImageError::ImageTooLarge {
                pages: MAX_IMAGE_PAGES + 1,
                max: MAX_IMAGE_PAGES
            })
        );
        // Non-page-sized SizeOfImage.
        let mut bad_size = DEMO.to_vec();
        let opt = optional_offset(&bad_size);
        put_u32(&mut bad_size, opt + 56, 0x4100);
        assert_eq!(
            layout_for_image(&bad_size),
            Err(ImageError::Pe(PeError::InvalidSection))
        );
        // Section validation failures are surfaced before any layout/page work.
        let mut overlap = DEMO.to_vec();
        let e_lfanew = u32::from_le_bytes(overlap[0x3c..0x40].try_into().unwrap()) as usize;
        let opt_size =
            u16::from_le_bytes(overlap[e_lfanew + 4 + 16..e_lfanew + 4 + 18].try_into().unwrap())
                as usize;
        let sections = e_lfanew + 4 + 20 + opt_size;
        put_u32(&mut overlap, sections + 40 + 12, 0x1000);
        assert_eq!(
            layout_for_image(&overlap),
            Err(ImageError::Pe(PeError::OverlappingSections))
        );
    }

    #[test]
    fn program_file_size_bounds() {
        assert_eq!(checked_program_size(0), Err(ImageError::EmptyImage));
        assert_eq!(checked_program_size(1), Ok(1));
        assert_eq!(
            checked_program_size(LARGE.len() as u64),
            Ok(LARGE.len())
        );
        assert_eq!(
            checked_program_size(MAX_PROGRAM_BYTES as u64),
            Ok(MAX_PROGRAM_BYTES)
        );
        assert_eq!(
            checked_program_size(MAX_PROGRAM_BYTES as u64 + 1),
            Err(ImageError::FileTooLarge {
                size: MAX_PROGRAM_BYTES as u64 + 1,
                max: MAX_PROGRAM_BYTES
            })
        );
    }

    #[test]
    fn layout_constants_leave_room_for_pe_kernel_capacity() {
        assert_eq!(PROCESS_SLOT, (0x7fff_0000_0000u64 >> 39) as usize);
        assert_eq!(PROCESS_SLOT, 255);
        assert_eq!(
            MAX_LAYOUT_USER_PAGES,
            MAX_IMAGE_PAGES + 1 + MAX_STACK_PAGES
        );
        let worst = layout_for_pe(&PeFile::parse(LARGE).unwrap()).unwrap();
        assert!(worst.total_user_pages() <= MAX_LAYOUT_USER_PAGES);
        assert!(worst.stack_top < USER_SPACE_LIMIT);
    }

    #[test]
    fn real_large_pe_maps_relocates_and_preserves_wx_through_pe_kernel() {
        let pe = PeFile::parse(LARGE).unwrap();
        let layout = layout_for_pe(&pe).unwrap();
        let mut host = TestHost::new();
        let prepared = prepare_image(&mut host, LARGE, &layout.config()).unwrap();

        assert_eq!(prepared.info.entry, IMAGE_BASE + u64::from(pe.entry_point_rva()));
        assert_eq!(prepared.info.image_size, pe.size_of_image());
        assert_eq!(prepared.info.mapped_size, layout.image_pages * PAGE_SIZE);
        assert!(prepared.info.relocations_applied);
        assert_eq!(
            prepared.pages.len(),
            layout.total_user_pages() as usize,
            "image + thunk + stack pages"
        );
        // Real DIR64 relocation: BLOB_PTR at RVA 0x1a000 now points at the
        // BLOB at mapped base + RVA 0x2000.
        assert_eq!(
            prepared
                .pages
                .read_u64(layout.image_base + 0x1a000)
                .unwrap(),
            layout.image_base + 0x2000
        );
        let mut byte = [0u8; 1];
        prepared
            .pages
            .read(layout.image_base + 0x2000 + 96 * 1024 - 1, &mut byte)
            .unwrap();
        let index = 96 * 1024 - 1;
        assert_eq!(byte[0], ((index * 31) ^ (index >> 8)) as u8);
        // writable .data page is mapped and zero-initialized outside its raw
        // pattern? It is initialized with 0x5A by map_image/copy_image.
        let mut scratch = [0u8; 4];
        prepared
            .pages
            .read(layout.image_base + 0x1b000, &mut scratch)
            .unwrap();
        assert_eq!(scratch, [0x5A; 4]);

        // Every mapped page obeys W^X and the isolated slot; stack is RW NX,
        // thunk is RX, image .data is RW NX.
        assert!(!host.mappings.is_empty());
        for &(va, _pa, flags) in &host.mappings {
            assert!(!(flags.writable && flags.executable), "W^X at {va:#x}");
            assert_eq!(((va >> 39) & 0x1ff) as usize, PROCESS_SLOT);
        }
        let page_flags = |va: u64| {
            host.mappings
                .iter()
                .find(|(mapped, _, _)| *mapped == va)
                .unwrap()
                .2
        };
        assert_eq!(
            page_flags(layout.image_base + 0x1b000),
            UserPageFlags::READ_WRITE
        );
        assert_eq!(page_flags(layout.thunk_base), UserPageFlags::READ_EXECUTE);
        assert_eq!(page_flags(layout.stack_bottom), UserPageFlags::READ_WRITE);
        assert_eq!(
            page_flags(layout.stack_top - PAGE_SIZE),
            UserPageFlags::READ_WRITE
        );
        // The guard page is not mapped by the service (pe_host leaves it
        // reserved in ProcessVm and checks it before entering ring 3).
        assert!(host
            .mappings
            .iter()
            .all(|(mapped, _, _)| *mapped != layout.stack_guard));
    }
}
