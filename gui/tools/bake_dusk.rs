//! Original "Blue Hour" wallpaper. Bake once on the host with
//! rustc -O tools/bake_dusk.rs -o /tmp/dusk && /tmp/dusk >src/dusk.rle
//! Each scanline stores the right edge and RGB of its horizontal runs.
//! No floating point or random sampling is needed in the guest.
use std::io::{self, Write};
const W: usize = 1920;
const H: usize = 1080;
const LX: i32 = 1210;
const LY: i32 = 399;
const SEA: usize = 659;
type Image = Vec<Vec<u32>>;
struct Noise(u32);
impl Noise {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
    fn int(&mut self, max: i32) -> i32 {
        (self.unit() * max as f32) as i32
    }
}
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let mut c = 0;
    for s in [0, 8, 16] {
        let x = ((a >> s) & 255) as f32;
        let y = ((b >> s) & 255) as f32;
        c |= ((x + (y - x) * t.clamp(0., 1.)).round() as u32) << s;
    }
    c
}
fn gradient(y: usize, stops: &[(usize, u32)]) -> u32 {
    for pair in stops.windows(2) {
        let [(a, c), (b, d)] = pair else {
            unreachable!()
        };
        if y <= *b {
            return mix(*c, *d, (y - a) as f32 / (b - a) as f32);
        }
    }
    stops.last().unwrap().1
}
fn span(row: &mut [u32], x: i32, right: i32, c: u32, opacity: f32) {
    for px in &mut row[x.clamp(0, W as i32) as usize..right.clamp(0, W as i32) as usize] {
        *px = mix(*px, c, opacity);
    }
}
fn sky(img: &mut Image, rng: &mut Noise) {
    for (y, row) in img.iter_mut().enumerate().take(SEA) {
        row.fill(gradient(
            y,
            &[
                (0, 0x1a2954),
                (136, 0x3f558e),
                (281, 0x977caa),
                (391, 0xf1a1a3),
                (502, 0xffc697),
                (610, 0xffdcaa),
                (SEA, 0xffc697),
            ],
        ));
    }
    for _ in 0..290 {
        let x = rng.int(W as i32 - 2) + 1;
        let y = rng.int(280) + 1;
        let light = (0.16 + rng.unit() * 0.8) * (1. - y as f32 / 300.);
        span(&mut img[y as usize], x, x + 1, 0xfffafa, light);
        if light > 0.64 {
            span(&mut img[y as usize], x - 1, x + 2, 0xfffafa, 0.27);
            for dy in [-1, 1] {
                span(&mut img[(y + dy) as usize], x, x + 1, 0xfffafa, 0.25);
            }
        }
    }
    for (y, row) in img.iter_mut().enumerate().take(SEA) {
        let d = y as i32 - LY;
        for (radius, a) in [
            (278, 0.04),
            (202, 0.057),
            (142, 0.08),
            (109, 0.16),
            (87, 0.98),
        ] {
            if d.abs() < radius {
                let w = ((radius * radius - d * d) as f32).sqrt();
                let i = w as i32;
                span(row, LX - i, LX + i, 0xfff4cc, a);
                span(row, LX - i - 1, LX - i, 0xfff4cc, w.fract() * a);
                span(row, LX + i, LX + i + 1, 0xfff4cc, w.fract() * a);
            }
        }
    }
    for (x, y, w) in [
        (159, 305, 405),
        (698, 416, 382),
        (1553, 351, 255),
        (1099, 458, 160),
        (1696, 249, 360),
        (332, 224, 128),
    ] {
        for _ in 0..21 {
            let a = x + rng.int(w) - w / 2;
            let r = rng.int(w / 3) + 8;
            let h = rng.int(13);
            let alpha = rng.unit() * 0.13;
            for dy in 0..=rng.int(3) {
                span(
                    &mut img[(y + h + dy) as usize],
                    a - r,
                    a + r,
                    0xffdecb,
                    alpha,
                );
            }
        }
    }
}
fn lake(img: &mut Image, rng: &mut Noise) {
    for (y, row) in img.iter_mut().enumerate().skip(SEA) {
        row.fill(gradient(
            y,
            &[
                (SEA, 0xffbc99),
                (751, 0xcc87a3),
                (870, 0x5e5b9b),
                (H, 0x1a346a),
            ],
        ));
        let d = (y - SEA) as i32;
        let half = 14 + rng.int(65 + d / 4);
        let x = LX + rng.int(40) - 20;
        span(row, x - half * 2, x + half * 2, 0xffceb0, 0.15);
        let opacity = 0.79 - d as f32 / 560.;
        span(row, x - half, x + half, 0xffedac, opacity * rng.unit());
        for _ in 0..8 {
            let k = LX + rng.int(740) - 370;
            let w = rng.int(55) + 2;
            span(
                row,
                k,
                k + w,
                if (k - LX).abs() < half * 2 {
                    0xffe3a4
                } else {
                    0x392a66
                },
                rng.unit() * 0.19,
            );
        }
    }
}
fn ridge(
    img: &mut Image,
    rng: &mut Noise,
    anchors: &[i32],
    base: i32,
    top: u32,
    bottom: u32,
    amplitude: f32,
    trees: i32,
) {
    let mut heights = vec![0f32; W];
    for (x, h) in heights.iter_mut().enumerate() {
        let t = (x * (anchors.len() - 1)) as f32 / W as f32;
        let i = t as usize;
        *h = anchors[i] as f32 + (anchors[i + 1] - anchors[i]) as f32 * t.fract();
    }
    for step in [61, 32, 16, 8, 4, 2, 1] {
        let mut last = 0.;
        for section in heights.chunks_mut(step) {
            let next = (rng.unit() - 0.5) * amplitude * (step as f32).powf(0.72);
            for (i, h) in section.iter_mut().enumerate() {
                *h += last + (next - last) * (i as f32 / step as f32);
            }
            last = next;
        }
    }
    let high = *anchors.iter().min().unwrap() - trees;
    let color = |y: i32| mix(top, bottom, (y - high) as f32 / (base - high) as f32);
    for (x, h) in heights.iter().enumerate() {
        for y in (*h as i32)..base {
            img[y as usize][x] = color(y);
        }
    }
    if trees <= 0 {
        return;
    }
    let mut x = 0;
    while x < W as i32 {
        let foot = heights[x as usize] as i32;
        let size = trees / 6 + (rng.unit().powi(3) * trees as f32) as i32;
        if foot < base - 5 {
            for y in 0..size {
                let half = y as f32 * 0.125;
                let yy = foot - size + y + 2;
                let k = if y * 10 < size * 9 {
                    half * (0.45 + rng.unit() * 0.8)
                } else {
                    half * 0.12
                };
                let w = k as i32;
                span(&mut img[yy as usize], x - w, x + w + 1, color(yy), 1.);
            }
        }
        x += 1 + rng.int((trees / 9).max(2));
    }
}
fn main() {
    let mut img = vec![vec![0; W]; H];
    let mut r = Noise(14353);
    sky(&mut img, &mut r);
    lake(&mut img, &mut r);
    ridge(
        &mut img,
        &mut r,
        &[
            379, 439, 404, 473, 496, 442, 506, 555, 522, 591, 558, 484, 423, 339, 395, 308, 332,
        ],
        SEA as i32,
        0x925f94,
        0xffba9c,
        2.1,
        0,
    );
    ridge(
        &mut img,
        &mut r,
        &[
            301, 365, 343, 465, 424, 496, 539, 566, 583, 643, 610, 590, 534, 510, 477, 440, 391,
        ],
        SEA as i32,
        0x4d528c,
        0xd5879a,
        2.3,
        0,
    );
    ridge(
        &mut img,
        &mut r,
        &[
            392, 436, 455, 516, 559, 555, 614, 624, 640, 681, 709, 651, 615, 577, 542, 480, 456,
        ],
        691,
        0x3a497b,
        0x9a729a,
        1.6,
        9,
    );
    ridge(
        &mut img,
        &mut r,
        &[
            494, 508, 569, 583, 621, 638, 689, 706, 745, 777, 784, 707, 681, 646, 613, 575, 539,
        ],
        735,
        0x263c6d,
        0x62588b,
        1.35,
        15,
    );
    ridge(
        &mut img,
        &mut r,
        &[
            550, 568, 630, 666, 694, 732, 736, 761, 793, 846, 823, 832, 795, 736, 675, 657, 624,
        ],
        792,
        0x112752,
        0x384775,
        1.3,
        35,
    );
    ridge(
        &mut img,
        &mut r,
        &[
            672, 700, 738, 790, 807, 836, 856, 875, 940, 933, 913, 921, 891, 835, 806, 771, 733,
        ],
        869,
        0x0d1e45,
        0x20315d,
        1.3,
        60,
    );
    ridge(
        &mut img,
        &mut r,
        &[
            773, 792, 850, 889, 936, 961, 982, 1016, 1070, 1112, 1122, 1080, 1033, 971, 915, 889,
            835,
        ],
        H as i32,
        0x081632,
        0x101e43,
        1.5,
        136,
    );
    let mut rows = Vec::new();
    let mut runs = Vec::new();
    for row in img {
        rows.extend_from_slice(&(runs.len() as u32).to_le_bytes());
        for (x, &color) in row.iter().enumerate() {
            if row.get(x + 1) != Some(&color) {
                runs.extend_from_slice(&(x as u16 + 1).to_le_bytes());
                runs.extend_from_slice(&color.to_be_bytes()[1..]);
            }
        }
    }
    rows.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    let mut out = io::stdout().lock();
    out.write_all(&rows).unwrap();
    out.write_all(&runs).unwrap();
}
