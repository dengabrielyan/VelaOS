#![no_std]
#![no_main]

extern "win64" {
    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;
}

#[no_mangle]
pub extern "win64" fn rustos_ordinal_entry() -> u32 {
    // Never executed: the loader must reject the ordinal import first.
    let value = unsafe { get_last_error() };
    core::hint::black_box(value);
    0
}
