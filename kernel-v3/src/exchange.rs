// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel adapter for persistent RustOS exchange storage and host imports.
//!
//! Three dedicated modern virtio-blk devices may coexist:
//! * `RUSTHOME` (legacy 8 MiB desktop image, owned by `home.rs`);
//! * `RUSTXFER` (32 MiB persistent exchange tree, opened here);
//! * `RUSHARE1` (read-only selected host files, opened here).
//!
//! Device claims in `rustos-data-disk` prevent probes from resetting disks
//! already owned by another subsystem. All file I/O goes through the
//! allocator-free `rustos-exchange` store.

use core::cell::RefCell;
use core::fmt::Write as _;

use rustos_console::serial_println;
use rustos_data_disk::{probe_tagged, Dma, RawDisk};
use rustos_exchange::share::{import_share, ImportReport};
use rustos_exchange::{
    BlockDevice, Entry, Error, Store, DOWNLOADS, EXCHANGE_SECTORS, MAX_NAME_BYTES, ROOT,
    SECTOR_SIZE, SHARED,
};
use rustos_gui::exchange::{ExchangeAction, ExchangeRoot, ExchangeUi};
use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, PageFlags, PAGE_SIZE};
use rustos_virtio_input::{Error as VirtioError, MmioMapper};

const EXCHANGE_MAGIC: [u8; 8] = *b"RUSTXFER";
const SHARE_MAGIC: [u8; 8] = *b"RUSHARE1";
const MIN_SHARE_SECTORS: u64 = 2;
const MAX_SHARE_SECTORS: u64 = 262_144; // 128 MiB

static mut EXCHANGE_DMA: Dma = Dma::new();
static mut SHARE_DMA: Dma = Dma::new();

struct Bars<'a, 'b>(RefCell<&'a mut AddressSpace<&'b mut FrameAllocator<'static>>>);

impl MmioMapper for Bars<'_, '_> {
    unsafe fn map_mmio(&self, phys: u64, length: u32) -> Result<*mut u8, VirtioError> {
        if phys == 0 || length == 0 || length > 1024 * 1024 {
            return Err(VirtioError::MmioMapping);
        }
        let start = phys & !(PAGE_SIZE - 1);
        let end = phys
            .checked_add(u64::from(length) + PAGE_SIZE - 1)
            .ok_or(VirtioError::MmioMapping)?
            & !(PAGE_SIZE - 1);
        let mut space = self.0.borrow_mut();
        let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
        let changed = space
            .remap_identity_range(start, end - start, flags)
            .map_err(|_| VirtioError::MmioMapping)?;
        if changed {
            // SAFETY: the boot identity map covers this code and stack; the
            // exchange BAR is mapped during probe before AP poll jobs run,
            // and a CR3 reload drops any stale WB/huge translation.
            unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
        }
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            if space.translate(page) != Some(page) {
                return Err(VirtioError::MmioMapping);
            }
        }
        Ok(phys as *mut u8)
    }
}

struct ExchangeBlock {
    raw: RawDisk,
    requests: u64,
}

impl BlockDevice for ExchangeBlock {
    fn capacity_sectors(&self) -> u64 {
        self.raw.capacity()
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error> {
        self.requests = self.requests.saturating_add(1);
        self.raw.read(lba, out).map_err(|error| {
            serial_println!("[exchange] RUSTXFER read lba={} request={} failed: {}", lba, self.requests, error);
            Error::Device
        })
    }

    fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), Error> {
        self.requests = self.requests.saturating_add(1);
        self.raw.write(lba, data).map_err(|error| {
            serial_println!("[exchange] RUSTXFER write lba={} request={} failed: {}", lba, self.requests, error);
            Error::Device
        })
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.raw.flush().map_err(|error| {
            serial_println!("[exchange] RUSTXFER flush failed: {}", error);
            Error::Device
        })
    }
}

struct ShareBlock {
    raw: RawDisk,
    requests: u64,
}

impl BlockDevice for ShareBlock {
    fn capacity_sectors(&self) -> u64 {
        self.raw.capacity()
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error> {
        self.requests = self.requests.saturating_add(1);
        self.raw.read(lba, out).map_err(|error| {
            serial_println!("[exchange] RUSHARE read lba={} request={} failed: {}", lba, self.requests, error);
            Error::Device
        })
    }

    fn write_sector(&mut self, _lba: u64, _data: &[u8; SECTOR_SIZE]) -> Result<(), Error> {
        Err(Error::Device)
    }

    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

/// Compact snapshot for status UI / serial diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct ExchangeStatus {
    pub persistent: bool,
    pub share_present: bool,
    pub generation: u32,
    pub objects: u16,
    pub free_entries: u16,
    pub free_clusters: u16,
    pub imported_files: u32,
    pub imported_dirs: u32,
    pub skipped_files: u32,
    pub imported_bytes: u64,
    pub last_error: Option<Error>,
}

/// Mounted exchange service. Keep one instance in the GUI/kernel state.
pub struct ExchangeService {
    disk: Option<ExchangeBlock>,
    store: Store,
    share: Option<ShareBlock>,
    report: ImportReport,
    last_error: Option<Error>,
}

impl ExchangeService {
    /// Probe dedicated exchange/share disks and import the selected host pack.
    ///
    /// Failure to find or validate either optional disk is non-fatal: the
    /// desktop keeps running, and the status reports `persistent = false`.
    pub fn mount(
        space: &mut AddressSpace<&mut FrameAllocator<'static>>,
    ) -> Self {
        let mut service = Self {
            disk: None,
            store: Store::new(),
            share: None,
            report: ImportReport::default(),
            last_error: None,
        };

        // SAFETY: unique static DMA workspaces, identity mapped like the
        // kernel image and never shared with another adapter.
        let exchange_dma = unsafe { &mut *core::ptr::addr_of_mut!(EXCHANGE_DMA) };
        let exchange_raw = match probe_tagged(
            &Bars(RefCell::new(space)),
            exchange_dma,
            EXCHANGE_MAGIC,
            EXCHANGE_SECTORS,
            EXCHANGE_SECTORS,
        ) {
            Ok(Some(raw)) => Some(raw),
            Ok(None) => None,
            Err(error) => {
                serial_println!("[exchange] RUSTXFER probe failed: {}", error);
                service.last_error = Some(Error::Device);
                None
            }
        };

        if let Some(raw) = exchange_raw {
            let mut block = ExchangeBlock { raw, requests: 0 };
            match service.store.mount(&mut block) {
                Ok(state) => {
                    serial_println!(
                        "[exchange] mounted RUSTXFER generation={} fresh={}",
                        service.store.generation(),
                        matches!(state, rustos_exchange::MountState::Fresh)
                    );
                    if matches!(state, rustos_exchange::MountState::Fresh)
                        && service.store.commit(&mut block).is_err()
                    {
                        serial_println!("[exchange] initial metadata commit failed");
                        service.last_error = Some(Error::Device);
                    } else {
                        service.disk = Some(block);
                    }
                }
                Err(error) => {
                    serial_println!("[exchange] mount refused: {}", error);
                    service.last_error = Some(error);
                    // Do not keep a writable handle to corrupt/uninitialised
                    // metadata: avoids accidental reformatting.
                }
            }
        } else {
            serial_println!("[exchange] no persistent RUSTXFER disk; exchange disabled");
        }

        if service.disk.is_some() {
            // SAFETY: second unique static DMA workspace.
            let share_dma = unsafe { &mut *core::ptr::addr_of_mut!(SHARE_DMA) };
            match probe_tagged(
                &Bars(RefCell::new(space)),
                share_dma,
                SHARE_MAGIC,
                MIN_SHARE_SECTORS,
                MAX_SHARE_SECTORS,
            ) {
                Ok(Some(raw)) => {
                    service.share = Some(ShareBlock { raw, requests: 0 });
                    serial_println!("[exchange] selected host share pack detected");
                    // Auto-import only into an empty Shared tree.  Once files
                    // are persisted, re-reading and hashing the whole share
                    // pack on every boot blocked the GUI for seconds and
                    // needlessly re-exercised the large block path.  The
                    // explicit "Import host" action remains available for a
                    // refresh.
                    if service.store.object_count() <= 3 {
                        if let Err(error) = service.import_selected() {
                            serial_println!("[exchange] import failed: {}", error);
                            service.last_error = Some(error);
                        }
                    } else {
                        serial_println!("[exchange] existing Shared retained; use Import host to refresh");
                    }
                }
                Ok(None) => {
                    serial_println!("[exchange] no RUSHARE1 host share pack");
                }
                Err(error) => {
                    serial_println!("[exchange] share probe failed: {}", error);
                    service.last_error = Some(Error::Device);
                }
            }
        }
        service.log_shared();
        let status = service.status();
        serial_println!(
            "[exchange] ready persistent={} share={} generation={} objects={} free_bytes={}",
            status.persistent,
            status.share_present,
            status.generation,
            status.objects,
            status.free_clusters as u64 * rustos_exchange::CLUSTER_SIZE as u64
        );
        service
    }

    /// Current status snapshot.
    pub fn status(&self) -> ExchangeStatus {
        ExchangeStatus {
            persistent: self.disk.is_some(),
            share_present: self.share.is_some(),
            generation: self.store.generation(),
            objects: self.store.object_count() as u16,
            free_entries: self.store.free_entries() as u16,
            free_clusters: self.store.free_clusters() as u16,
            imported_files: self.report.imported_files,
            imported_dirs: self.report.imported_dirs,
            skipped_files: self.report.skipped_files,
            imported_bytes: self.report.imported_bytes,
            last_error: self.last_error,
        }
    }

    /// Whether persistent exchange storage is mounted.
    pub fn persistent(&self) -> bool {
        self.disk.is_some()
    }

    /// Read-only view of the mounted tree (for Files / diagnostics).
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Entry metadata.
    pub fn entry(&self, id: u16) -> Option<Entry<'_>> {
        self.store.entry(id)
    }

    /// Direct children of a directory.
    pub fn children(&self, parent: u16) -> impl Iterator<Item = Entry<'_>> {
        self.store.children(parent)
    }

    /// Exact child lookup.
    pub fn lookup(&self, parent: u16, name: &str) -> Option<u16> {
        self.store.lookup(parent, name)
    }

    /// Resolve `Downloads/...`, `Shared/...` or `Exchange/...` paths.
    pub fn resolve_path(&self, path: &str) -> Option<u16> {
        let mut parts = path
            .split(['/', '\\'])
            .filter(|component| !component.is_empty());
        let first = parts.next()?;
        let mut current = if first.eq_ignore_ascii_case("Downloads") {
            DOWNLOADS
        } else if first.eq_ignore_ascii_case("Shared") {
            SHARED
        } else if first.eq_ignore_ascii_case("Exchange") {
            ROOT
        } else {
            return None;
        };
        for component in parts {
            current = self.store.lookup(current, component)?;
        }
        Some(current)
    }

    /// Read part of a file without a size limit tied to the old 48 KiB Home.
    pub fn read_at(
        &mut self,
        id: u16,
        offset: u32,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        let disk = self.disk.as_mut().ok_or(Error::Device)?;
        self.store.read_at(disk, id, offset, out)
    }

    /// Read a complete file into a caller-supplied buffer.
    ///
    /// Allocate the buffer from the file's `Entry::size`; buffers smaller
    /// than the file return [`Error::BufferTooSmall`]. This is the PE-loader
    /// handoff path and has no 48 KiB or 64 KiB fixed cap.
    pub fn read_file_into(&mut self, id: u16, out: &mut [u8]) -> Result<usize, Error> {
        let entry = self.store.entry(id).ok_or(Error::NotFound)?;
        if entry.dir {
            return Err(Error::IsDirectory);
        }
        let size = entry.size as usize;
        if out.len() < size {
            return Err(Error::BufferTooSmall);
        }
        self.read_at(id, 0, &mut out[..size])
    }

    /// Resolve a PE/file path in Exchange: explicit `Downloads/...` or
    /// `Shared/...`, otherwise a bare filename searched in Downloads then
    /// Shared. Returns `None` when Exchange has no such file so callers can
    /// fall back to the FAT32 volume.
    pub fn program_id(&self, path: &str) -> Option<u16> {
        if let Some(id) = self.resolve_path(path) {
            return Some(id);
        }
        if path.contains(['/', '\\']) {
            return None;
        }
        self.lookup(DOWNLOADS, path)
            .or_else(|| self.lookup(SHARED, path))
    }

    /// Size of a file in Exchange, or `None` when the path belongs to another
    /// filesystem.
    pub fn program_size(&self, path: &str) -> Result<Option<u32>, Error> {
        let Some(id) = self.program_id(path) else {
            return Ok(None);
        };
        let entry = self.store.entry(id).ok_or(Error::NotFound)?;
        if entry.dir {
            return Err(Error::IsDirectory);
        }
        Ok(Some(entry.size))
    }

    /// Load a complete file from Exchange into a caller-sized buffer.
    ///
    /// Returns `Ok(None)` if the path does not exist in Exchange (allowing a
    /// FAT32 fallback), `Ok(Some(bytes))` on success, or `BufferTooSmall` if
    /// `out.len() < file size`.
    pub fn read_program(
        &mut self,
        path: &str,
        out: &mut [u8],
    ) -> Result<Option<usize>, Error> {
        let Some(id) = self.program_id(path) else {
            return Ok(None);
        };
        self.read_file_into(id, out).map(Some)
    }

    /// Populate the Exchange window with the children of `root` and its status.
    pub fn show_root(&mut self, ui: &mut ExchangeUi, root: ExchangeRoot) {
        self.show_directory(ui, root, root.id());
    }

    /// Populate the Exchange window with an arbitrary directory inside `root`.
    pub fn show_directory(&mut self, ui: &mut ExchangeUi, root: ExchangeRoot, directory: u16) {
        let valid = self
            .store
            .entry(directory)
            .is_some_and(|entry| entry.dir);
        let directory = if valid { directory } else { root.id() };
        let mut path = PathText::new();
        self.write_path(directory, &mut path);
        ui.clear_entries();
        for entry in self.store.children(directory) {
            if !ui.push_entry(entry.id, entry.parent, entry.name, entry.size, entry.dir) {
                break;
            }
        }
        ui.finish_entries(rustos_gui::exchange::MAX_ROWS);
        ui.set_location(root, directory, path.as_str());
        let mut message = PathText::new();
        if let Some(error) = self.last_error {
            let _ = write!(message, "{}", error);
        } else if self.report.imported_files != 0 || self.report.skipped_files != 0 {
            let _ = write!(
                message,
                "import {} / skip {}",
                self.report.imported_files, self.report.skipped_files
            );
        } else if self.share.is_some() {
            message.push("host pack ready");
        } else {
            message.push("no host pack");
        }
        ui.set_status(
            self.disk.is_some(),
            self.share.is_some(),
            self.store.free_clusters() as u64 * rustos_exchange::CLUSTER_SIZE as u64,
            message.as_str(),
        );
        serial_println!(
            "[exchange] view root={} dir={} items={} path={}",
            root.label(),
            directory,
            ui.len(),
            path.as_str()
        );
    }

    /// Show Downloads and optionally select a named file (browser Open in Files).
    pub fn show_downloads(&mut self, ui: &mut ExchangeUi, select: Option<&str>) -> bool {
        self.show_root(ui, ExchangeRoot::Downloads);
        let Some(name) = select else {
            return false;
        };
        for index in 0..ui.len() {
            if ui.entry(index).is_some_and(|entry| entry.name() == name) {
                return ui.select(index, rustos_gui::exchange::MAX_ROWS);
            }
        }
        false
    }

    /// Consume UI actions; returns an explicitly activated file id, if any.
    ///
    /// Directory activation, navigation, switching roots and importing are
    /// handled immediately. The caller decides what explicit activation of a
    /// file means (viewer or PE run); nothing is executed here.
    pub fn handle_ui_actions(&mut self, ui: &mut ExchangeUi) -> Option<u16> {
        let mut activated_file = None;
        while let Some(action) = ui.take_action() {
            match action {
                ExchangeAction::Refresh => {
                    let root = ui.root();
                    let directory = ui.directory();
                    self.show_directory(ui, root, directory);
                }
                ExchangeAction::SwitchRoot(root) => self.show_root(ui, root),
                ExchangeAction::Up(directory) => {
                    if directory == DOWNLOADS || directory == SHARED || directory == ROOT {
                        continue;
                    }
                    let parent = self
                        .store
                        .entry(directory)
                        .map(|entry| entry.parent)
                        .unwrap_or(ROOT);
                    if parent != ROOT {
                        let root = ui.root();
                        self.show_directory(ui, root, parent);
                    }
                }
                ExchangeAction::ImportShared => match self.import_selected() {
                    Ok(_) => {
                        self.log_shared();
                        self.show_root(ui, ExchangeRoot::Shared);
                    }
                    Err(error) => {
                        self.last_error = Some(error);
                        let root = ui.root();
                        let directory = ui.directory();
                        self.show_directory(ui, root, directory);
                    }
                },
                ExchangeAction::Activate(id) => {
                    let Some(entry) = self.store.entry(id) else {
                        continue;
                    };
                    if entry.dir {
                        let root = ui.root();
                        self.show_directory(ui, root, id);
                    } else {
                        activated_file = Some(id);
                    }
                }
            }
        }
        activated_file
    }

    /// Create a directory and commit immediately.
    pub fn mkdir(&mut self, parent: u16, name: &str) -> Result<u16, Error> {
        self.require_disk()?;
        let id = self.store.mkdir(parent, name)?;
        self.commit_or_rollback()?;
        Ok(id)
    }

    /// Create an empty visible file and commit immediately.
    pub fn create_file(&mut self, parent: u16, name: &str) -> Result<u16, Error> {
        self.require_disk()?;
        let id = self.store.create_file(parent, name)?;
        self.commit_or_rollback()?;
        Ok(id)
    }

    /// Rename an object and commit immediately.
    pub fn rename(&mut self, id: u16, name: &str) -> Result<(), Error> {
        self.require_disk()?;
        self.store.rename(id, name)?;
        self.commit_or_rollback()
    }

    /// Remove a file or empty folder and commit immediately.
    pub fn remove(&mut self, id: u16) -> Result<(), Error> {
        self.require_disk()?;
        self.store.remove(id)?;
        self.commit_or_rollback()
    }

    /// Truncate a file and commit immediately.
    pub fn truncate_file(&mut self, id: u16) -> Result<(), Error> {
        self.require_disk()?;
        self.store.truncate_file(id)?;
        self.commit_or_rollback()
    }

    /// Retry importing the selected host share pack into `Shared`.
    pub fn import_selected(&mut self) -> Result<ImportReport, Error> {
        let disk = self.disk.as_mut().ok_or(Error::Device)?;
        let share = self.share.as_mut().ok_or(Error::NotFound)?;
        let report = import_share(&mut self.store, disk, share)?;
        self.report = report;
        self.last_error = None;
        serial_println!(
            "[exchange] import imported_files={} imported_dirs={} skipped_files={} imported_bytes={}",
            report.imported_files,
            report.imported_dirs,
            report.skipped_files,
            report.imported_bytes
        );
        Ok(report)
    }

    /// Begin a staged browser download in `Downloads`.
    ///
    /// `preferred_name` is reduced to a safe single filename; conflicts get
    /// deterministic `name (1).ext` suffixes. The returned id is not visible
    /// in Files until [`Self::download_finish`].
    pub fn download_begin(&mut self, preferred_name: &str) -> Result<u16, Error> {
        self.require_disk()?;
        let name = choose_download_name(&self.store, preferred_name)?;
        let id = self.store.stage_file(name.as_str())?;
        serial_println!("[exchange] download begin id={} name={}", id, name.as_str());
        Ok(id)
    }

    /// Append one response-body chunk (web-client delivers chunks <= 8 KiB).
    pub fn download_write(&mut self, id: u16, bytes: &[u8]) -> Result<(), Error> {
        self.require_disk()?;
        if !self.store.is_staged(id) {
            return Err(Error::NotFound);
        }
        let disk = self.disk.as_mut().ok_or(Error::Device)?;
        self.store.append(disk, id, bytes)
    }

    /// Publish a fully downloaded file into `Downloads` and commit metadata.
    pub fn download_finish(&mut self, id: u16) -> Result<u16, Error> {
        self.require_disk()?;
        if !self.store.is_staged(id) {
            return Err(Error::NotFound);
        }
        let entry = self.store.entry(id).ok_or(Error::NotFound)?;
        let size = entry.size;
        let mut name = NameBuf::new();
        name.copy_str(entry.name);
        self.store.publish_file(id, DOWNLOADS)?;
        self.commit_or_rollback()?;
        serial_println!(
            "[exchange] download saved path=Downloads/{} bytes={} id={}",
            name.as_str(),
            size,
            id
        );
        Ok(id)
    }

    /// Cancel a staged download and release its clusters without committing.
    pub fn download_abort(&mut self, id: u16) {
        if !self.store.is_staged(id) {
            return;
        }
        if self.store.discard_staged(id).is_ok() {
            serial_println!("[exchange] download aborted id={}", id);
        }
    }

    fn require_disk(&self) -> Result<(), Error> {
        if self.disk.is_some() {
            Ok(())
        } else {
            Err(Error::Device)
        }
    }

    fn commit_or_rollback(&mut self) -> Result<(), Error> {
        let disk = self.disk.as_mut().ok_or(Error::Device)?;
        match self.store.commit(disk) {
            Ok(()) => {
                self.last_error = None;
                Ok(())
            }
            Err(error) => {
                let _ = self.store.mount(disk);
                self.last_error = Some(error);
                Err(error)
            }
        }
    }

    /// Format a full exchange path such as `Downloads/name.exe` or
    /// `Shared/folder/file.txt`.
    pub fn format_path(&self, id: u16, out: &mut dyn core::fmt::Write) -> core::fmt::Result {
        let mut chain = [0u16; rustos_exchange::MAX_OBJECTS];
        let mut count = 0usize;
        let mut cursor = id;
        while cursor != ROOT && count < chain.len() {
            chain[count] = cursor;
            count += 1;
            let Some(entry) = self.store.entry(cursor) else {
                break;
            };
            cursor = entry.parent;
        }
        for (position, &entry_id) in chain[..count].iter().rev().enumerate() {
            if position != 0 {
                out.write_char('/')?;
            }
            if let Some(entry) = self.store.entry(entry_id) {
                out.write_str(entry.name)?;
            }
        }
        Ok(())
    }

    fn is_under(&self, id: u16, ancestor: u16) -> bool {
        let mut cursor = id;
        let mut steps = 0usize;
        while cursor != ROOT && steps < rustos_exchange::MAX_OBJECTS {
            if cursor == ancestor {
                return true;
            }
            let Some(entry) = self.store.entry(cursor) else {
                return false;
            };
            cursor = entry.parent;
            steps += 1;
        }
        false
    }

    fn log_shared(&self) {
        for id in 1..rustos_exchange::MAX_OBJECTS as u16 {
            let Some(entry) = self.store.entry(id) else {
                continue;
            };
            if !self.is_under(id, SHARED) {
                continue;
            }
            serial_println!(
                "[exchange] shared id={} parent={} name={} dir={} bytes={}",
                id,
                entry.parent,
                entry.name,
                entry.dir,
                entry.size
            );
        }
    }

    fn write_path(&self, directory: u16, out: &mut PathText) {
        if directory == ROOT {
            out.push("Exchange");
            return;
        }
        let mut chain = [0u16; rustos_exchange::MAX_OBJECTS];
        let mut count = 0usize;
        let mut cursor = directory;
        while cursor != ROOT && count < chain.len() {
            chain[count] = cursor;
            count += 1;
            let Some(entry) = self.store.entry(cursor) else {
                break;
            };
            cursor = entry.parent;
        }
        for (position, &id) in chain[..count].iter().rev().enumerate() {
            let Some(entry) = self.store.entry(id) else {
                continue;
            };
            if position != 0 {
                out.push(" / ");
            }
            out.push(entry.name);
        }
    }
}

struct PathText {
    bytes: [u8; 256],
    len: usize,
}

impl PathText {
    const fn new() -> Self {
        Self {
            bytes: [0; 256],
            len: 0,
        }
    }

    fn push(&mut self, text: &str) {
        for ch in text.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if self.len + bytes.len() > self.bytes.len() {
                break;
            }
            self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl core::fmt::Write for PathText {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for ch in text.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if self.len + bytes.len() > self.bytes.len() {
                return Err(core::fmt::Error);
            }
            self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct NameBuf {
    bytes: [u8; MAX_NAME_BYTES],
    len: usize,
}

impl NameBuf {
    const fn new() -> Self {
        Self {
            bytes: [0; MAX_NAME_BYTES],
            len: 0,
        }
    }

    fn copy_str(&mut self, text: &str) {
        self.len = 0;
        for ch in text.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if self.len + bytes.len() > MAX_NAME_BYTES {
                break;
            }
            self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) -> bool {
        if self.len + bytes.len() > MAX_NAME_BYTES {
            return false;
        }
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        true
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

fn choose_download_name(store: &Store, preferred: &str) -> Result<NameBuf, Error> {
    let leaf = preferred
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(preferred)
        .trim_matches('\0');
    let mut base = NameBuf::new();
    for ch in leaf.chars() {
        if ch == '\0' {
            continue;
        }
        let mut enc = [0u8; 4];
        let bytes = ch.encode_utf8(&mut enc).as_bytes();
        if !base.push_bytes(bytes) {
            break;
        }
    }
    if base.len == 0 || base.as_str() == "." || base.as_str() == ".." {
        base.copy_str("download.bin");
    }
    let base_text = base.as_str();
    if store.lookup(DOWNLOADS, base_text).is_none() && !store.staged_name_exists(base_text) {
        return Ok(base);
    }

    let (stem, extension) = match base_text.rfind('.') {
        Some(dot) if dot != 0 => (&base_text[..dot], &base_text[dot..]),
        _ => (base_text, ""),
    };
    for index in 1..=9999u32 {
        let mut candidate = NameBuf::new();
        let mut suffix = NameBuf::new();
        suffix.push_bytes(b" (");
        let mut digits = [0u8; 10];
        let mut value = index;
        let mut count = 0usize;
        loop {
            digits[count] = b'0' + (value % 10) as u8;
            count += 1;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        while count > 0 {
            count -= 1;
            suffix.push_bytes(&digits[count..count + 1]);
        }
        suffix.push_bytes(b")");
        let suffix_text = suffix.as_str();

        if stem.len() + suffix.len + extension.len() <= MAX_NAME_BYTES {
            let _ = candidate.push_bytes(stem.as_bytes());
            let _ = candidate.push_bytes(suffix_text.as_bytes());
            let _ = candidate.push_bytes(extension.as_bytes());
        } else {
            // Truncate on a UTF-8 boundary, preserving the suffix.
            let room = MAX_NAME_BYTES - suffix.len;
            let mut end = room.min(base.len);
            while end > 0 && !base_text.is_char_boundary(end) {
                end -= 1;
            }
            let _ = candidate.push_bytes(&base.bytes[..end]);
            let _ = candidate.push_bytes(suffix_text.as_bytes());
        }
        let text = candidate.as_str();
        if store.lookup(DOWNLOADS, text).is_none() && !store.staged_name_exists(text) {
            return Ok(candidate);
        }
    }
    Err(Error::NameConflict)
}
