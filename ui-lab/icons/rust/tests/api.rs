//! Public-API smoke tests for the host-buildable `no_std` crate.

use rustos_icons::{
    blend_channel, blend_rgb, draw_icon, draw_icon_sized, Icon, DATA_BYTES, GLYPH_BYTES,
    GLYPH_COUNT, GLYPHS, SIZE,
};

#[test]
fn exports_cover_the_full_set() {
    assert_eq!(SIZE, 24);
    assert_eq!(GLYPH_COUNT, 29);
    assert_eq!(GLYPH_BYTES, 576);
    assert_eq!(DATA_BYTES, 16_704);
    assert_eq!(GLYPHS.len(), 29);
    assert_eq!(Icon::ALL.len(), 29);
    assert_eq!(Icon::from_name("launcher"), Some(Icon::Launcher));
    assert_eq!(Icon::from_name("folder"), Some(Icon::Files));
    assert_eq!(Icon::from_name("screen"), Some(Icon::Display));
    assert_eq!(Icon::from_name("chip"), Some(Icon::Cpu));
    assert_eq!(Icon::from_name("none"), None);
}

#[test]
fn drawing_and_blending_work_through_the_public_api() {
    let mut native = Vec::new();
    draw_icon(Icon::Check, 10, 20, |x, y, a| native.push((x, y, a)));
    assert!(!native.is_empty());
    assert!(native.iter().all(|&(x, y, a)| a > 0 && (10..34).contains(&x) && (20..44).contains(&y)));

    let mut scaled = 0usize;
    draw_icon_sized(Icon::Home, -4, 7, 16, |x, y, a| {
        assert!(a > 0);
        assert!((-4..12).contains(&x));
        assert!((7..23).contains(&y));
        scaled += 1;
    });
    assert!(scaled > 0);
    assert_eq!(blend_channel(255, 0, 128), 128);
    assert_eq!(blend_rgb([255, 0, 0], [0, 0, 255], 255), [255, 0, 0]);
}

#[test]
fn bounds_are_safe_for_all_glyphs() {
    for icon in Icon::ALL {
        assert_eq!(icon.alpha(24, 0), 0);
        assert_eq!(icon.alpha(usize::MAX, usize::MAX), 0);
        assert_eq!(icon.alpha_at(-1, -1), 0);
        assert!(icon.has_ink());
    }
}
