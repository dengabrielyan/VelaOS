//! Mapping a PE image into a caller-provided buffer.

use crate::error::PeError;
use crate::pe::PeFile;
use crate::relocs::RelocKind;

/// Copy headers and sections into `destination` without relocating.
///
/// `destination` must be at least [`PeFile::size_of_image`] bytes; the image
/// area is zero-filled first, headers are copied, then every section's file
/// data is copied to its RVA. Bytes beyond the file-backed part of a section
/// stay zero, matching loader `.bss` behaviour.
pub fn map_image(pe: &PeFile<'_>, destination: &mut [u8]) -> Result<(), PeError> {
    map_image_inner(pe, destination, None)
}

/// Copy headers and sections into `destination`, then apply base relocations.
///
/// `delta` is `actual_load_base - image_base`. Only `DIR64` and `HIGHLOW`
/// relocations are applied; `ABSOLUTE` entries are skipped and any other kind
/// returns [`PeError::UnsupportedRelocation`]. The additions wrap on overflow,
/// exactly like the Windows loader.
///
/// `destination` must be at least [`PeFile::size_of_image`] bytes.
pub fn map_image_with_relocations(
    pe: &PeFile<'_>,
    destination: &mut [u8],
    delta: i64,
) -> Result<(), PeError> {
    map_image_inner(pe, destination, Some(delta))
}

fn map_image_inner(
    pe: &PeFile<'_>,
    destination: &mut [u8],
    delta: Option<i64>,
) -> Result<(), PeError> {
    pe.validate_sections()?;
    let image_size = usize::try_from(pe.size_of_image()).map_err(|_| PeError::IntegerOverflow)?;
    if destination.len() < image_size {
        return Err(PeError::BufferTooSmall);
    }
    let image = &mut destination[..image_size];
    image.fill(0);

    let data = pe.data();
    let headers_len = core::cmp::min(pe.size_of_headers() as usize, data.len());
    let headers_len = core::cmp::min(headers_len, image_size);
    let source = data
        .get(..headers_len)
        .ok_or(PeError::SectionDataOutOfBounds)?;
    let target = image
        .get_mut(..headers_len)
        .ok_or(PeError::BufferTooSmall)?;
    target.copy_from_slice(source);

    for section in pe.sections() {
        let raw_size = section.size_of_raw_data as usize;
        if raw_size == 0 {
            continue;
        }
        let raw_start = section.pointer_to_raw_data as usize;
        let raw_end = raw_start
            .checked_add(raw_size)
            .ok_or(PeError::IntegerOverflow)?;
        let raw = data
            .get(raw_start..raw_end)
            .ok_or(PeError::SectionDataOutOfBounds)?;

        let virtual_size = section.virtual_size as usize;
        let copy_len = if virtual_size == 0 {
            raw_size
        } else {
            core::cmp::min(virtual_size, raw_size)
        };
        if copy_len == 0 {
            continue;
        }

        let target_start = section.virtual_address as usize;
        let target_end = target_start
            .checked_add(copy_len)
            .ok_or(PeError::IntegerOverflow)?;
        if target_end > image_size {
            return Err(PeError::SectionOutOfImage);
        }
        let target = image
            .get_mut(target_start..target_end)
            .ok_or(PeError::BufferTooSmall)?;
        target.copy_from_slice(&raw[..copy_len]);
    }

    if let Some(delta) = delta {
        if delta != 0 {
            apply_relocations(pe, image, delta)?;
        }
    }
    Ok(())
}

fn apply_relocations(pe: &PeFile<'_>, image: &mut [u8], delta: i64) -> Result<(), PeError> {
    for relocation in pe.relocations() {
        let relocation = relocation?;
        match relocation.kind {
            RelocKind::Absolute => {}
            RelocKind::HighLow => patch_u32(image, relocation.rva, delta)?,
            RelocKind::Dir64 => patch_u64(image, relocation.rva, delta)?,
            _ => return Err(PeError::UnsupportedRelocation),
        }
    }
    Ok(())
}

fn field_mut(image: &mut [u8], rva: u32, size: usize) -> Result<&mut [u8], PeError> {
    let start = usize::try_from(rva).map_err(|_| PeError::IntegerOverflow)?;
    let end = start.checked_add(size).ok_or(PeError::IntegerOverflow)?;
    image
        .get_mut(start..end)
        .ok_or(PeError::InvalidRelocationTarget)
}

fn patch_u32(image: &mut [u8], rva: u32, delta: i64) -> Result<(), PeError> {
    let field = field_mut(image, rva, 4)?;
    let value = u32::from_le_bytes([field[0], field[1], field[2], field[3]]);
    let patched = value.wrapping_add(delta as u32);
    field.copy_from_slice(&patched.to_le_bytes());
    Ok(())
}

fn patch_u64(image: &mut [u8], rva: u32, delta: i64) -> Result<(), PeError> {
    let field = field_mut(image, rva, 8)?;
    let value = u64::from_le_bytes([
        field[0], field[1], field[2], field[3], field[4], field[5], field[6], field[7],
    ]);
    let patched = value.wrapping_add(delta as u64);
    field.copy_from_slice(&patched.to_le_bytes());
    Ok(())
}
