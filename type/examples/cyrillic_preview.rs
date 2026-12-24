//! Render the Cyrillic / mixed-text contact sheet through the real Rust
//! blitter and write a raw RGBA8888 frame.
//!
//! Usage: `cargo run --release --example cyrillic_preview -- out.rgba`
//! Convert with `tools/raw_to_png.py out.rgba 1024 768 artifacts/cyrillic_preview.png`.

use std::env;
use std::fs::File;
use std::io::Write;

use rustos_type::*;

const W: i32 = 1024;
const H: i32 = 768;

const BG_TOP: Rgb = Rgb::from_hex(0x09111F);
const BG_BOTTOM: Rgb = Rgb::from_hex(0x171B32);
const HEADER_BG: Rgb = Rgb::from_hex(0x0A1325);
const HEADER_LINE: Rgb = Rgb::from_hex(0x2A3A5A);
const CARD_BG: Rgb = Rgb::from_hex(0x121B2D);
const CARD_BORDER: Rgb = Rgb::from_hex(0x2C3A56);
const CARD_TITLE: Rgb = Rgb::from_hex(0x17243B);
const SHADOW: Rgb = Rgb::from_hex(0x050811);
const DIVIDER: Rgb = Rgb::from_hex(0x24324D);
const TEXT: Rgb = Rgb::from_hex(0xF0F4FA);
const TEXT_SOFT: Rgb = Rgb::from_hex(0xC6D1E4);
const DIM: Rgb = Rgb::from_hex(0x8D9BB7);
const FAINT: Rgb = Rgb::from_hex(0x667593);
const ACCENT: Rgb = Rgb::from_hex(0xE5672D);
const ACCENT_PALE: Rgb = Rgb::from_hex(0xFFD7C2);
const BLUE: Rgb = Rgb::from_hex(0x79C7FF);
const GREEN: Rgb = Rgb::from_hex(0x72E3A6);
const YELLOW: Rgb = Rgb::from_hex(0xFFD166);
const VIOLET: Rgb = Rgb::from_hex(0xC3A6FF);

fn card(c: &mut RgbaCanvas<'_>, x: i32, y: i32, w: i32, h: i32) {
    c.fill_rect(x + 3, y + 4, w, h, SHADOW);
    c.fill_rect(x, y, w, h, CARD_BORDER);
    c.fill_rect(x + 1, y + 1, w - 2, h - 2, CARD_BG);
    c.fill_rect(x + 1, y + 1, w - 2, 30, CARD_TITLE);
    c.fill_rect(x + 1, y + 31, w - 2, 1, CARD_BORDER);
}

fn draw_text_at(
    c: &mut RgbaCanvas<'_>,
    face: &Face,
    x: i32,
    y: i32,
    text: &str,
    color: Rgb,
) -> i32 {
    draw_text(c, face, x, y, text, color, 255)
}

fn right_text(c: &mut RgbaCanvas<'_>, face: &Face, right: i32, y: i32, text: &str, color: Rgb) {
    let x = right - measure_text(face, text);
    draw_text(c, face, x, y, text, color, 255);
}

fn title(c: &mut RgbaCanvas<'_>, card_x: i32, card_y: i32, text: &str, accent: Rgb) {
    c.fill_rect(card_x + 12, card_y + 10, 3, 13, accent);
    draw_text_at(c, &SANS_SEMIBOLD_12, card_x + 21, card_y + 7, text, TEXT);
}

fn draw_background(c: &mut RgbaCanvas<'_>) {
    for y in 0..H {
        let t = ((y * 255) / (H - 1)) as u8;
        let color = blend_over(BG_TOP, BG_BOTTOM, t);
        c.fill_rect(0, y, W, 1, color);
    }
    c.fill_rect(0, 0, W, 78, HEADER_BG);
    c.fill_rect(0, 0, W, 2, ACCENT);
    c.fill_rect(0, 78, W, 1, HEADER_LINE);
}

fn draw_header(c: &mut RgbaCanvas<'_>) {
    c.fill_rect(22, 20, 36, 36, ACCENT);
    let rw = measure_text(&SANS_SEMIBOLD_20, "Р");
    draw_text_at(
        c,
        &SANS_SEMIBOLD_20,
        22 + (36 - rw) / 2,
        22,
        "Р",
        Rgb::from_hex(0x1D0E06),
    );
    draw_text_at(
        c,
        &SANS_SEMIBOLD_20,
        72,
        14,
        "RustOS · Русская типографика",
        TEXT,
    );
    draw_text_at(
        c,
        &SANS_12,
        72,
        44,
        "IBM Plex Sans 12/14/16/20 · IBM Plex Mono 12/13 · Regular + SemiBold · настоящие глифы",
        DIM,
    );
    right_text(c, &MONO_13, 1000, 22, "1024 × 768 · 4-bit alpha", TEXT_SOFT);
    right_text(c, &SANS_12, 1000, 48, "no_std · без выделений · целочисленный блендинг", DIM);
}

fn draw_alphabet_card(c: &mut RgbaCanvas<'_>) {
    let (x, y, w, h) = (24, 94, 620, 312);
    card(c, x, y, w, h);
    title(c, x, y, "Русский алфавит · А–Я, а–я, Ёё", ACCENT);

    let x0 = x + 16;
    draw_text_at(
        c,
        &SANS_SEMIBOLD_20,
        x0,
        y + 46,
        "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ",
        TEXT,
    );
    draw_text_at(
        c,
        &SANS_20,
        x0,
        y + 78,
        "абвгдеёжзийклмнопрстуфхцчшщъыьэюя",
        ACCENT_PALE,
    );
    c.fill_rect(x0, y + 112, w - 32, 1, DIVIDER);

    draw_text_at(
        c,
        &SANS_16,
        x0,
        y + 128,
        "Съешь же ещё этих мягких французских булок,",
        TEXT_SOFT,
    );
    draw_text_at(c, &SANS_16, x0, y + 154, "да выпей чаю.", TEXT_SOFT);
    draw_text_at(
        c,
        &SANS_14,
        x0,
        y + 188,
        "В чащах юга жил бы цитрус? Да, но фальшивый экземпляр!",
        TEXT_SOFT,
    );
    draw_text_at(
        c,
        &SANS_SEMIBOLD_14,
        x0,
        y + 216,
        "Ёжик и Ёлка: №42 · «Отчёт» · 1 250 ₽",
        BLUE,
    );
    draw_text_at(
        c,
        &SANS_12,
        x0,
        y + 248,
        "Печать: Aа Бб Вв Гг Дд Ее Ёё Жж Зз Ии Йй Кк Лл Мм Нн Оо Пп Рр Сс Тт",
        DIM,
    );
    draw_text_at(
        c,
        &SANS_12,
        x0,
        y + 270,
        "Уу Фф Хх Цц Чч Шш Щщ Ъъ Ыы Ьь Ээ Юю Яя · 66 букв в каждом начертании",
        DIM,
    );
}

fn draw_mixed_card(c: &mut RgbaCanvas<'_>) {
    let (x, y, w, h) = (24, 420, 620, 324);
    card(c, x, y, w, h);
    title(c, x, y, "Смешанный текст · UI · имена FAT32", GREEN);

    let x0 = x + 16;
    draw_text_at(
        c,
        &SANS_SEMIBOLD_16,
        x0,
        y + 46,
        "RustOS — Файл «Отчёт №1» 2026.txt",
        TEXT,
    );
    draw_text_at(
        c,
        &SANS_14,
        x0,
        y + 76,
        "Папка «Документы» · ДАННЫЕ · ёжик_и_Ёлка.ру",
        TEXT_SOFT,
    );
    draw_text_at(
        c,
        &SANS_SEMIBOLD_12,
        x0,
        y + 106,
        "Цена: 1 250 ₽ · Версия 0.1 · Готово ✓ · №42",
        YELLOW,
    );
    draw_text_at(
        c,
        &SANS_12,
        x0,
        y + 132,
        "The quick brown fox — Быстрая коричневая лиса: съешь ещё этих булок.",
        DIM,
    );
    c.fill_rect(x0, y + 158, w - 32, 1, DIVIDER);
    draw_text_at(
        c,
        &MONO_12,
        x0,
        y + 174,
        "C:\\Users\\Иван\\Отчёт_№42.txt",
        BLUE,
    );
    draw_text_at(
        c,
        &MONO_13,
        x0,
        y + 198,
        "dir ДАННЫЕ  ≡  file.txt  ║  OK",
        GREEN,
    );
    draw_text_at(
        c,
        &MONO_12,
        x0,
        y + 228,
        "readme.txt  1024 B  ·  Ёлка.png  2048 B  ·  №1.txt",
        DIM,
    );
    // Unknown non-Russian Cyrillic falls back to '?' on purpose.
    draw_text_at(
        c,
        &SANS_12,
        x0,
        y + 258,
        "Fallback: Ї, Є, Ґ, 😀 → ?   |   Управляющие символы пропускаются",
        FAINT,
    );
    draw_text_at(
        c,
        &SANS_SEMIBOLD_12,
        x0,
        y + 284,
        "Символы UI: ·°×–—•…←↑→↓✓❯",
        TEXT_SOFT,
    );
}

fn draw_mono_card(c: &mut RgbaCanvas<'_>) {
    let (x, y, w, h) = (668, 94, 332, 312);
    card(c, x, y, w, h);
    title(c, x, y, "IBM Plex Mono 12 / 13", VIOLET);

    let x0 = x + 16;
    draw_text_at(c, &MONO_13, x0, y + 46, "Ёжик_и_Ёлка.ру", TEXT);
    draw_text_at(c, &MONO_13, x0, y + 68, "Отчёт №42.txt", TEXT);
    draw_text_at(c, &MONO_13, x0, y + 90, "ДАННЫЕ", TEXT);
    draw_text_at(c, &MONO_12, x0, y + 120, "Папка «Документы»", ACCENT_PALE);
    draw_text_at(c, &MONO_12, x0, y + 140, "100 ₽ · 1024 × 768", BLUE);
    draw_text_at(c, &MONO_12, x0, y + 160, "Аа Бб Вв Гг Дд Ее Ёё", GREEN);

    // Box drawing tiles exactly inside the 8x18 cell of MONO_13.
    let bx = x0;
    let by = y + 188;
    draw_text_at(c, &MONO_13, bx, by, "┌──────────────┐", DIM);
    draw_text_at(c, &MONO_13, bx, by + 18, "│ Русский текст│", TEXT);
    draw_text_at(c, &MONO_13, bx, by + 36, "├──────────────┤", DIM);
    draw_text_at(c, &MONO_13, bx, by + 54, "│ Ёлка ─ Файл  │", TEXT_SOFT);
    draw_text_at(c, &MONO_13, bx, by + 72, "│ Отчёт №42 ✓  │", TEXT_SOFT);
    draw_text_at(c, &MONO_13, bx, by + 90, "└──────────────┘", DIM);
}

fn draw_facts_card(c: &mut RgbaCanvas<'_>) {
    let (x, y, w, h) = (668, 420, 332, 324);
    card(c, x, y, w, h);
    title(c, x, y, "Контракт и объём таблиц", YELLOW);

    let x0 = x + 16;
    draw_text_at(c, &MONO_12, x0, y + 46, "faces          12", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 64, "glyphs         2224", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 82, "bitmap 4-bit   81547 B", TEXT);
    draw_text_at(c, &MONO_12, x0, y + 100, "metrics        17792 B", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 118, "symbol maps     4336 B", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 136, "embedded      104635 B", GREEN);
    draw_text_at(c, &MONO_12, x0, y + 154, "dedup saved     8705 B", GREEN);
    c.fill_rect(x0, y + 176, w - 32, 1, DIVIDER);

    draw_text_at(c, &MONO_12, x0, y + 190, "glyphs[0].advance (space):", DIM);
    draw_text_at(c, &MONO_12, x0, y + 208, "SANS_12   3    SANS_14   3", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 226, "SANS_16   4    SANS_20   5", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 244, "MONO_12   7    MONO_13   8", TEXT_SOFT);
    draw_text_at(c, &MONO_12, x0, y + 262, "ASCII/UI: byte-identical", ACCENT_PALE);

    draw_text_at(
        c,
        &SANS_12,
        x0,
        y + 288,
        "Аа Бб Вв — 12 px Regular",
        TEXT_SOFT,
    );
}

fn main() {
    let out_path = env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: cyrillic_preview <out.rgba>");
        std::process::exit(2);
    });

    let mut buf = vec![0u8; (W * H * 4) as usize];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut buf, W, H);
        draw_background(&mut canvas);
        draw_header(&mut canvas);
        draw_alphabet_card(&mut canvas);
        draw_mixed_card(&mut canvas);
        draw_mono_card(&mut canvas);
        draw_facts_card(&mut canvas);
    }

    let mut file = File::create(&out_path).expect("create raw output");
    file.write_all(&buf).expect("write raw RGBA");
    println!("wrote {out_path} ({W}x{H}, {} raw bytes)", buf.len());
}
