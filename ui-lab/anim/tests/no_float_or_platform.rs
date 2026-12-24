const LIBRARY_SOURCES: &[(&str, &str)] = &[
    ("src/lib.rs", include_str!("../src/lib.rs")),
    ("src/time.rs", include_str!("../src/time.rs")),
    ("src/fixed.rs", include_str!("../src/fixed.rs")),
    ("src/easing.rs", include_str!("../src/easing.rs")),
    ("src/tween.rs", include_str!("../src/tween.rs")),
    ("src/timeline.rs", include_str!("../src/timeline.rs")),
    ("src/smoothing.rs", include_str!("../src/smoothing.rs")),
];

#[test]
fn library_sources_contain_no_floating_point_types_or_host_allocators() {
    let bad_float = ["f", "32"].concat();
    let bad_double = ["f", "64"].concat();
    let bad_std = ["s", "td::"].concat();
    let bad_alloc = ["a", "lloc::"].concat();

    for (path, source) in LIBRARY_SOURCES {
        assert!(
            !source.contains(&bad_float),
            "{path} contains the single-precision type name"
        );
        assert!(
            !source.contains(&bad_double),
            "{path} contains the double-precision type name"
        );
        assert!(!source.contains(&bad_std), "{path} references host std");
        assert!(!source.contains(&bad_alloc), "{path} references alloc");
    }
}

#[test]
fn crate_root_keeps_no_std_and_forbids_unsafe() {
    let root = include_str!("../src/lib.rs");
    assert!(root.contains("#![no_std]"));
    assert!(root.contains("#![forbid(unsafe_code)]"));
}
