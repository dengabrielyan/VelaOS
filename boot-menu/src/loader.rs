//! Read the payload from the boot volume and chain-load it with the UEFI
//! `LoadImage` / `StartImage` boot services.

use core::ffi::c_void;
use core::ptr;

use crate::serial;
use crate::uefi::{
    BootServices, Char16, DEVICE_PATH_END, DEVICE_PATH_END_ENTIRE, DEVICE_PATH_MEDIA,
    DEVICE_PATH_PROTOCOL_GUID, EFI_ALLOCATE_ANY_PAGES, EFI_FALSE, EFI_FILE_MODE_READ,
    EFI_LOAD_ERROR, EFI_LOADER_DATA, EfiHandle, EfiPhysicalAddress, EfiStatus, FileProtocol,
    LOADED_IMAGE_PROTOCOL_GUID, LoadedImageProtocol, MEDIA_FILEPATH,
    SIMPLE_FILE_SYSTEM_PROTOCOL_GUID, SimpleFileSystemProtocol, is_error, to_utf16,
};

/// Upper bound for the payload image. `rustos-boot.efi` is far smaller; the
/// cap only protects the allocation from a runaway file.
const MAX_IMAGE_SIZE: usize = 16 * 1024 * 1024;
const PAGE_SIZE: usize = 4096;

pub struct LoadError {
    /// Short description of the failing step, shown to the user.
    pub stage: &'static str,
    pub status: EfiStatus,
}

impl LoadError {
    const fn new(stage: &'static str, status: EfiStatus) -> Self {
        Self { stage, status }
    }
}

/// Load `path` from the volume the boot manager was started from and start it.
///
/// The image is first read into memory through the Simple File System protocol
/// and handed to `LoadImage` with a NULL device path. If the firmware rejects
/// that, a file device path is derived from our own `LoadedImage.FilePath` and
/// `LoadImage` opens the file itself.
///
/// # Safety
/// `boot` must be the live boot services table and `image_handle` this image.
pub unsafe fn load_and_start(
    boot: &BootServices,
    image_handle: EfiHandle,
    path: &str,
) -> Result<(), LoadError> {
    // SAFETY: the caller guarantees that `boot` is the live boot services
    // table and `image_handle` is this image. Every other pointer used below
    // is returned by those services or by the firmware.
    unsafe {
        // 1. Our own loaded-image protocol -> DeviceHandle of the boot volume.
        let mut loaded_image: *mut LoadedImageProtocol = ptr::null_mut();
        let status = (boot.handle_protocol)(
            image_handle,
            &LOADED_IMAGE_PROTOCOL_GUID,
            &mut loaded_image as *mut *mut LoadedImageProtocol as *mut *mut c_void,
        );
        if is_error(status) {
            return Err(LoadError::new("HandleProtocol(LoadedImage)", status));
        }
        if loaded_image.is_null() {
            return Err(LoadError::new(
                "HandleProtocol(LoadedImage)",
                EFI_LOAD_ERROR,
            ));
        }

        // 2. Simple File System protocol on the volume that holds this image.
        let mut sfs: *mut SimpleFileSystemProtocol = ptr::null_mut();
        let status = (boot.handle_protocol)(
            (*loaded_image).device_handle,
            &SIMPLE_FILE_SYSTEM_PROTOCOL_GUID,
            &mut sfs as *mut *mut SimpleFileSystemProtocol as *mut *mut c_void,
        );
        if is_error(status) {
            return Err(LoadError::new("HandleProtocol(SimpleFileSystem)", status));
        }
        if sfs.is_null() {
            return Err(LoadError::new(
                "HandleProtocol(SimpleFileSystem)",
                EFI_LOAD_ERROR,
            ));
        }

        // 3. Volume root.
        let mut root: *mut FileProtocol = ptr::null_mut();
        let status = ((*sfs).open_volume)(sfs, &mut root);
        if is_error(status) {
            return Err(LoadError::new("OpenVolume", status));
        }
        if root.is_null() {
            return Err(LoadError::new("OpenVolume", EFI_LOAD_ERROR));
        }

        // 4. Open the payload file read-only.
        let path_utf16 = match to_utf16::<128>(path) {
            Some(path) => path,
            None => return Err(LoadError::new("OpenFile(path too long)", EFI_LOAD_ERROR)),
        };
        let mut file: *mut FileProtocol = ptr::null_mut();
        let status = ((*root).open)(root, &mut file, path_utf16.as_ptr(), EFI_FILE_MODE_READ, 0);
        if is_error(status) {
            return Err(LoadError::new("OpenFile", status));
        }
        if file.is_null() {
            return Err(LoadError::new("OpenFile", EFI_LOAD_ERROR));
        }

        // 5. Page-aligned buffer for the whole image.
        let pages = MAX_IMAGE_SIZE / PAGE_SIZE;
        let mut image_address: EfiPhysicalAddress = 0;
        let status = (boot.allocate_pages)(
            EFI_ALLOCATE_ANY_PAGES,
            EFI_LOADER_DATA,
            pages,
            &mut image_address,
        );
        if is_error(status) || image_address == 0 {
            let _ = ((*file).close)(file);
            return Err(LoadError::new("AllocatePages", status));
        }
        let image_buffer = image_address as *mut u8;

        // 6. Read until Read reports zero bytes (EOF).
        let mut total = 0usize;
        loop {
            if total >= MAX_IMAGE_SIZE {
                let _ = ((*file).close)(file);
                let _ = (boot.free_pages)(image_address, pages);
                return Err(LoadError::new("Read (image too large)", EFI_LOAD_ERROR));
            }
            let mut chunk = MAX_IMAGE_SIZE - total;
            let status = ((*file).read)(file, &mut chunk, image_buffer.add(total) as *mut c_void);
            if is_error(status) {
                let _ = ((*file).close)(file);
                let _ = (boot.free_pages)(image_address, pages);
                return Err(LoadError::new("Read", status));
            }
            if chunk == 0 {
                break;
            }
            total += chunk;
        }
        let _ = ((*file).close)(file);
        if total == 0 {
            let _ = (boot.free_pages)(image_address, pages);
            return Err(LoadError::new("Read (empty file)", EFI_LOAD_ERROR));
        }

        // 7. LoadImage from the memory buffer with a NULL device path.
        let mut child: EfiHandle = ptr::null_mut();
        let mut status = (boot.load_image)(
            EFI_FALSE,
            image_handle,
            ptr::null_mut(),
            image_buffer as *mut c_void,
            total,
            &mut child,
        );

        let mut fallback_path: *mut c_void = ptr::null_mut();
        if is_error(status) {
            serial::write_str(
                "rustos-bootmenu: LoadImage(memory buffer) failed; trying file device path\n",
            );
            match build_file_device_path(boot, loaded_image, path) {
                Some(device_path) => {
                    fallback_path = device_path as *mut c_void;
                    status = (boot.load_image)(
                        EFI_FALSE,
                        image_handle,
                        fallback_path,
                        ptr::null_mut(),
                        0,
                        &mut child,
                    );
                    if is_error(status) {
                        let _ = (boot.free_pages)(image_address, pages);
                        let _ = (boot.free_pool)(fallback_path);
                        return Err(LoadError::new("LoadImage(device path)", status));
                    }
                    serial::write_str("rustos-bootmenu: payload loaded via file device path\n");
                }
                None => {
                    let _ = (boot.free_pages)(image_address, pages);
                    return Err(LoadError::new(
                        "LoadImage(buffer) (no device path fallback)",
                        status,
                    ));
                }
            }
        } else {
            serial::write_str("rustos-bootmenu: payload loaded via memory buffer\n");
        }

        if child.is_null() {
            let _ = (boot.free_pages)(image_address, pages);
            if !fallback_path.is_null() {
                let _ = (boot.free_pool)(fallback_path);
            }
            return Err(LoadError::new(
                "LoadImage (null child handle)",
                EFI_LOAD_ERROR,
            ));
        }

        // 8. StartImage. ExitData is owned by us and must go back to FreePool.
        let mut exit_data_size = 0usize;
        let mut exit_data: *mut Char16 = ptr::null_mut();
        let start_status = (boot.start_image)(child, &mut exit_data_size, &mut exit_data);

        // StartImage returned, so neither the source image nor the fallback device
        // path is referenced any more.
        let _ = (boot.free_pages)(image_address, pages);
        if !fallback_path.is_null() {
            let _ = (boot.free_pool)(fallback_path);
        }
        if !exit_data.is_null() {
            let _ = (boot.free_pool)(exit_data as *mut c_void);
        }

        if is_error(start_status) {
            return Err(LoadError::new("StartImage", start_status));
        }
        Ok(())
    }
}

/// Build a device path for `target` by appending a file-path node to the
/// device path of the volume handle.
///
/// OVMF reports only `File(\EFI\BOOT\BOOTX64.EFI)` in `LoadedImage.FilePath`,
/// so the volume's own device path (controller + partition) is the reliable
/// prefix.
///
/// # Safety
/// `boot` must be live and `loaded_image` a valid loaded-image interface.
unsafe fn build_file_device_path(
    boot: &BootServices,
    loaded_image: *mut LoadedImageProtocol,
    target: &str,
) -> Option<*mut u8> {
    // SAFETY: the caller guarantees `boot` is live and `loaded_image` is a
    // valid EFI_LOADED_IMAGE_PROTOCOL returned by HandleProtocol.
    unsafe {
        // The volume handle carries the full device path (controller +
        // partition). LoadedImage.FilePath may hold only a File(...) node.
        let mut volume_path: *mut c_void = ptr::null_mut();
        let status = (boot.handle_protocol)(
            (*loaded_image).device_handle,
            &DEVICE_PATH_PROTOCOL_GUID,
            &mut volume_path,
        );
        if is_error(status) || volume_path.is_null() {
            return None;
        }
        let source = volume_path as *const u8;

        // Prefix: every node of the volume path except the End node.
        let mut prefix_len = 0usize;
        loop {
            let node = source.add(prefix_len);
            let device_type = ptr::read(node);
            let length = u16::from_le(ptr::read_unaligned(node.add(2) as *const u16)) as usize;
            if length < 4 {
                return None;
            }
            if device_type == DEVICE_PATH_END {
                break;
            }
            prefix_len += length;
        }

        let target_chars = target.bytes().count();
        let file_node_len = 4 + (target_chars + 1) * 2;
        if file_node_len > u16::MAX as usize {
            return None;
        }
        let total_len = prefix_len + file_node_len + 4;

        let mut buffer: *mut c_void = ptr::null_mut();
        let status = (boot.allocate_pool)(EFI_LOADER_DATA, total_len, &mut buffer);
        if is_error(status) || buffer.is_null() {
            return None;
        }

        let dst = buffer as *mut u8;
        ptr::copy_nonoverlapping(source, dst, prefix_len);

        let mut cursor = dst.add(prefix_len);
        *cursor = DEVICE_PATH_MEDIA;
        cursor = cursor.add(1);
        *cursor = MEDIA_FILEPATH;
        cursor = cursor.add(1);
        ptr::write_unaligned(cursor as *mut u16, file_node_len as u16);
        cursor = cursor.add(2);
        for byte in target.bytes() {
            ptr::write_unaligned(cursor as *mut u16, byte as u16);
            cursor = cursor.add(2);
        }
        ptr::write_unaligned(cursor as *mut u16, 0u16);
        cursor = cursor.add(2);

        // End of entire device path.
        *cursor = DEVICE_PATH_END;
        cursor = cursor.add(1);
        *cursor = DEVICE_PATH_END_ENTIRE;
        cursor = cursor.add(1);
        ptr::write_unaligned(cursor as *mut u16, 4u16);

        Some(dst)
    }
}
