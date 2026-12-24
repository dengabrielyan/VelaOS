#![no_std]
#![no_main]

extern "win64" {
    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;
    #[link_name = "CreateProcessW"]
    fn create_process_w() -> i32;
    #[link_name = "LoadLibraryExW"]
    fn load_library_ex_w() -> usize;
    #[link_name = "RegOpenKeyExW"]
    fn reg_open_key_ex_w() -> i32;
}

#[no_mangle]
pub extern "win64" fn rustos_missing_imports_entry() -> u32 {
    // Never run in tests; the loader must reject the image before entry.
    unsafe {
        core::hint::black_box(get_last_error());
        core::hint::black_box(create_process_w());
        core::hint::black_box(load_library_ex_w());
        core::hint::black_box(reg_open_key_ex_w());
    }
    0
}
