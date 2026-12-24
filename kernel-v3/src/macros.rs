//! Kernel output macros.
//!
//! Every formatted kernel/shell message goes through the console sink. Before
//! the sink exists (early UEFI stub) the sink module falls back to COM1.

macro_rules! kprintln {
    () => {
        $crate::sink::_print(core::format_args!("\n"))
    };
    ($($arg:tt)*) => {{
        $crate::sink::_print(core::format_args!($($arg)*));
        $crate::sink::_print(core::format_args!("\n"));
    }};
}
