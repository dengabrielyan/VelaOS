//! Minimal JPEG/MJPEG frame inspector used to validate captured frames.
//!
//! It does not decode pixels: it walks the marker stream, verifies SOI/EOI,
//! finds the SOF header and returns the frame dimensions. That is enough to
//! reject truncated, mixed or mis-sized UVC MJPEG payloads before preview.

use crate::state::CaptureError;

/// Facts extracted from a JPEG bitstream.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct JpegInfo {
    /// Width in pixels from the SOF segment.
    pub width: u16,
    /// Height in pixels from the SOF segment.
    pub height: u16,
    /// Number of colour components (1 grey, 3 YCbCr).
    pub components: u8,
    /// True for SOF2/SOF6/SOF10/SOF14 (progressive) frames.
    pub progressive: bool,
    /// Total length of the inspected slice.
    pub bytes: usize,
}

fn be16(data: &[u8], at: usize) -> u16 {
    ((data[at] as u16) << 8) | data[at + 1] as u16
}

fn is_sof(marker: u8) -> bool {
    matches!(
        marker,
        0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
    )
}

fn is_progressive_sof(marker: u8) -> bool {
    matches!(marker, 0xC2 | 0xC6 | 0xCA | 0xCE)
}

/// Inspect a complete JPEG bitstream (SOI .. EOI).
pub fn inspect_jpeg(data: &[u8]) -> Result<JpegInfo, CaptureError> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err(CaptureError::InvalidData);
    }
    let mut pos = 2usize;
    let mut width = 0u16;
    let mut height = 0u16;
    let mut components = 0u8;
    let mut progressive = false;
    let mut seen_sof = false;
    let mut seen_eoi = false;

    'markers: while pos < data.len() {
        if data[pos] != 0xFF {
            return Err(CaptureError::InvalidData);
        }
        // Any number of 0xFF fill bytes may precede a marker.
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            return Err(CaptureError::Truncated);
        }
        let marker = data[pos];
        pos += 1;
        match marker {
            0xD9 => {
                seen_eoi = true;
                break;
            }
            0x00 | 0xD8 => return Err(CaptureError::InvalidData),
            0x01 | 0xD0..=0xD7 => continue,
            0xDA => {
                // SOS: fixed header followed by entropy-coded data.
                if pos + 2 > data.len() {
                    return Err(CaptureError::Truncated);
                }
                let seg_len = be16(data, pos) as usize;
                if seg_len < 6 {
                    return Err(CaptureError::InvalidData);
                }
                if pos + seg_len > data.len() {
                    return Err(CaptureError::Truncated);
                }
                pos += seg_len;
                // Scan entropy-coded bytes for the next real marker. 0xFF00
                // is a stuffed byte and 0xFFD0..D7 are restart markers.
                loop {
                    let Some(rel) = data[pos..].iter().position(|&b| b == 0xFF) else {
                        return Err(CaptureError::Truncated);
                    };
                    let mut p = pos + rel;
                    while p < data.len() && data[p] == 0xFF {
                        p += 1;
                    }
                    if p >= data.len() {
                        return Err(CaptureError::Truncated);
                    }
                    let next = data[p];
                    if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                        pos = p + 1;
                        continue;
                    }
                    if next == 0xD9 {
                        seen_eoi = true;
                        break 'markers;
                    }
                    // A real marker starts here; let the outer loop parse it
                    // (this covers progressive JPEGs with several scans).
                    pos = p - 1;
                    continue 'markers;
                }
            }
            m if is_sof(m) => {
                if pos + 2 > data.len() {
                    return Err(CaptureError::Truncated);
                }
                let seg_len = be16(data, pos) as usize;
                if seg_len < 8 || pos + seg_len > data.len() {
                    return Err(if seg_len < 8 {
                        CaptureError::InvalidData
                    } else {
                        CaptureError::Truncated
                    });
                }
                let h = be16(data, pos + 3);
                let w = be16(data, pos + 5);
                if w == 0 || h == 0 {
                    return Err(CaptureError::InvalidData);
                }
                width = w;
                height = h;
                components = data[pos + 7];
                progressive = is_progressive_sof(m);
                seen_sof = true;
                pos += seg_len;
            }
            _ => {
                // Every other marker carries a length-prefixed segment.
                if pos + 2 > data.len() {
                    return Err(CaptureError::Truncated);
                }
                let seg_len = be16(data, pos) as usize;
                if seg_len < 2 {
                    return Err(CaptureError::InvalidData);
                }
                if pos + seg_len > data.len() {
                    return Err(CaptureError::Truncated);
                }
                pos += seg_len;
            }
        }
    }

    if !seen_eoi {
        return Err(CaptureError::Truncated);
    }
    if !seen_sof {
        return Err(CaptureError::InvalidData);
    }
    Ok(JpegInfo {
        width,
        height,
        components,
        progressive,
        bytes: data.len(),
    })
}

/// Validate a frame against the negotiated dimensions.
pub fn validate_frame(
    data: &[u8],
    expected_width: u16,
    expected_height: u16,
) -> Result<JpegInfo, CaptureError> {
    let info = inspect_jpeg(data)?;
    if info.width != expected_width || info.height != expected_height {
        return Err(CaptureError::InvalidData);
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_A: &[u8] = include_bytes!("../testdata/frame_64x48.jpg");
    const FRAME_B: &[u8] = include_bytes!("../testdata/frame_64x48_b.jpg");

    #[test]
    fn recorded_fixtures_are_real_64x48_jpegs() {
        let a = inspect_jpeg(FRAME_A).unwrap();
        assert_eq!((a.width, a.height), (64, 48));
        assert_eq!(a.components, 3);
        assert!(!a.progressive);
        assert_eq!(a.bytes, FRAME_A.len());
        let b = inspect_jpeg(FRAME_B).unwrap();
        assert_eq!((b.width, b.height), (64, 48));
        assert_ne!(FRAME_A, FRAME_B);
        assert!(validate_frame(FRAME_A, 64, 48).is_ok());
    }

    #[test]
    fn wrong_dimensions_and_truncation_are_rejected() {
        assert_eq!(
            validate_frame(FRAME_A, 320, 240).unwrap_err(),
            CaptureError::InvalidData
        );
        assert_eq!(
            inspect_jpeg(&FRAME_A[..FRAME_A.len() - 2]).unwrap_err(),
            CaptureError::Truncated
        );
        assert_eq!(
            inspect_jpeg(&FRAME_A[..10]).unwrap_err(),
            CaptureError::Truncated
        );
        assert_eq!(inspect_jpeg(b"not a jpeg").unwrap_err(), CaptureError::InvalidData);
    }

    #[test]
    fn corrupt_length_and_missing_sof_are_rejected() {
        let mut no_sof = FRAME_A.to_vec();
        // Turn the first SOF0 marker into an APP marker so no SOF exists.
        for i in 2..no_sof.len() - 1 {
            if no_sof[i] == 0xFF && no_sof[i + 1] == 0xC0 {
                no_sof[i + 1] = 0xE5;
                break;
            }
        }
        assert_eq!(inspect_jpeg(&no_sof).unwrap_err(), CaptureError::InvalidData);

        let mut bad_len = FRAME_A.to_vec();
        // The first segment after SOI is APP0; make its length 1.
        bad_len[4] = 0;
        bad_len[5] = 1;
        assert_eq!(inspect_jpeg(&bad_len).unwrap_err(), CaptureError::InvalidData);

        // Frame with no EOI at all.
        assert_eq!(
            inspect_jpeg(&FRAME_A[..FRAME_A.len() - 2]).unwrap_err(),
            CaptureError::Truncated
        );
    }

    #[test]
    fn stuffed_bytes_and_restart_markers_are_skipped() {
        // Hand-built minimal JPEG: SOI, SOF0 (64x48, 3 comp), SOS with a
        // scan containing 0xFF00 stuffing and an RST0 marker, then EOI.
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 17, 8, 0, 48, 0, 64, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        jpeg.extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0, 0, 63, 0]);
        jpeg.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56, 0xFF, 0xD9]);
        let info = inspect_jpeg(&jpeg).unwrap();
        assert_eq!((info.width, info.height, info.components), (64, 48, 3));
        assert_eq!(info.bytes, jpeg.len());
    }
}
