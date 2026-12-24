//! Tide. Fixed point centre sampling, restricted to the dirty rectangle.
use rustos_console::{surface::Surface, text::Color, Rect};
pub const WIDTH: usize = 1600;
pub const HEIGHT: usize = 900;
static PIXELS: &[u8; WIDTH * HEIGHT * 3] = include_bytes!("../art/tide.rgb");

fn sample(x: usize, step: usize, max: usize) -> (usize, usize, u32) {
    let u = (x * step + step / 2).saturating_sub(32768);
    let a = (u >> 16).min(max - 1);
    (a, (a + 1).min(max - 1), ((u >> 8) & 255) as u32)
}

pub fn draw_clip(surface: &mut Surface, clip: Rect) {
    let (w, h) = (surface.width(), surface.height());
    let r = clip.intersect(&Rect::new(0, 0, w, h));
    if r.is_empty() {
        return;
    }
    let step = ((WIDTH << 16) / w).min((HEIGHT << 16) / h).max(1);
    // Favour the lighthouse when the side edges need cropping.
    let left = ((WIDTH << 16) / step - w) * 3 / 4;
    let top = ((HEIGHT << 16) / step - h) / 2;
    for y in r.y..r.bottom() {
        let (a, b, fy) = sample(y + top, step, HEIGHT);
        // The vertical sample is constant for the whole scanline and the two
        // source rows dominate the cost.  Keeping them outside the inner loop
        // removes a large amount of redundant bilinear arithmetic when the
        // software compositor restores the wallpaper after the launcher.
        let row_a = &PIXELS[a * WIDTH * 3..(a + 1) * WIDTH * 3];
        let row_b = &PIXELS[b * WIDTH * 3..(b + 1) * WIDTH * 3];
        for x in r.x..r.right() {
            let (l, r, fx) = sample(x + left, step, WIDTH);
            let li = l * 3;
            let ri = r * 3;
            let mut rgb = [0u8; 3];
            for c in 0..3 {
                let ta = row_a[li + c] as u32 * (256 - fx)
                    + row_a[ri + c] as u32 * fx;
                let tb = row_b[li + c] as u32 * (256 - fx)
                    + row_b[ri + c] as u32 * fx;
                rgb[c] = ((ta * (256 - fy) + tb * fy + 32768) >> 16) as u8;
            }
            surface.put_pixel(x, y, Color::new(rgb[0], rgb[1], rgb[2]));
        }
    }
}

/// Wallpaper variants offered by the workspace settings. `Dusk` is an
/// original flat dark gradient (no external asset); `Tide` keeps the existing
/// lighthouse artwork.
pub fn draw_style(surface: &mut Surface, clip: Rect, choice: crate::system::WallpaperChoice) {
    use crate::system::WallpaperChoice;
    match choice {
        WallpaperChoice::Tide => draw_clip(surface, clip),
        WallpaperChoice::Dusk => draw_dusk_clip(surface, clip),
    }
}

fn draw_dusk_clip(surface: &mut Surface, clip: Rect) {
    let (w, h) = (surface.width(), surface.height());
    let r = clip.intersect(&Rect::new(0, 0, w, h));
    if r.is_empty() {
        return;
    }
    let span = h.saturating_sub(1).max(1) as u32;
    for y in r.y..r.bottom() {
        let t = ((y as u32) * 255 / span).min(255);
        let top = (24u32, 35u32, 51u32);
        let bottom = (11u32, 17u32, 24u32);
        let mix = |a: u32, b: u32| ((a * (255 - t) + b * t) / 255) as u8;
        let color = Color::new(mix(top.0, bottom.0), mix(top.1, bottom.1), mix(top.2, bottom.2));
        surface.fill_rect(Rect::new(r.x, y, r.w, 1), color);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn last_pixel_is_clamped_at_native_and_scaled_edges() {
        for (w, h) in [(1920, 1080), (3840, 2160), (800, 600), (1366, 768)] {
            let mut memory = std::vec![0u8;w*h*4];
            let mut s = unsafe {
                Surface::new(
                    &mut memory,
                    w,
                    h,
                    w * 4,
                    rustos_console::gop::PixelLayout::Bgrx32,
                )
            };
            draw_clip(&mut s, Rect::new(w - 4, 0, 4, h));
            assert_ne!(s.read_word(w - 1, h - 1), 0);
        }
    }
}
