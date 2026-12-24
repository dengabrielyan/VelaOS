//! Authoritative catalog of extended imports implemented by this crate.
//!
//! The order of [`ApiFunction`] and [`API_SPECS`] is part of the ABI: the
//! generic thunk slot for an id is derived from `ApiFunction as u16`.

/// One implemented extended Win32/CRT import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ApiFunction {
    GetCommandLineA,
    GetCommandLineW,
    GetEnvironmentStringsA,
    GetEnvironmentStringsW,
    FreeEnvironmentStringsA,
    FreeEnvironmentStringsW,
    GetEnvironmentVariableA,
    GetEnvironmentVariableW,
    GetCurrentDirectoryA,
    GetCurrentDirectoryW,
    GetModuleFileNameA,
    GetModuleFileNameW,
    GetModuleHandleA,
    GetModuleHandleW,
    LoadLibraryA,
    LoadLibraryW,
    FreeLibrary,
    GetProcAddress,
    GetStartupInfoA,
    GetStartupInfoW,
    GetCurrentProcess,
    GetCurrentProcessId,
    GetCurrentThread,
    GetCurrentThreadId,
    GetSystemInfo,
    GetNativeSystemInfo,
    GetOEMCP,
    GetACP,
    MultiByteToWideChar,
    WideCharToMultiByte,
    CreateFileA,
    CreateFileW,
    ReadFile,
    CloseHandle,
    SetFilePointer,
    SetFilePointerEx,
    GetFileSize,
    GetFileSizeEx,
    GetFileAttributesA,
    GetFileAttributesW,
    FlushFileBuffers,
    GetProcessHeap,
    HeapAlloc,
    HeapReAlloc,
    HeapFree,
    HeapSize,
    LocalAlloc,
    LocalFree,
    GlobalAlloc,
    GlobalFree,
    VirtualAlloc,
    VirtualFree,
    VirtualProtect,
    CrtMalloc,
    CrtCalloc,
    CrtRealloc,
    CrtFree,
    CrtMemcpy,
    CrtMemmove,
    CrtMemset,
    CrtMemcmp,
    CrtStrlen,
    CrtStrcmp,
    CrtStrncmp,
    CrtStrchr,
    CrtStrcspn,
    CrtStrdup,
    CrtWcslen,
    CrtWcscmp,
    CrtWcsicmp,
    CrtWcsdup,
    CrtIobFunc,
    CrtFwrite,
    CrtExit,
    CrtAbort,
    CrtPArgc,
    CrtPArgv,
    CrtPWargv,
    CrtInitialEnvA,
    CrtInitialEnvW,
    CrtConfigureArgvA,
    CrtConfigureArgvW,
    CrtInitializeEnvA,
    CrtInitializeEnvW,
    CrtGetenv,
    CrtSetAppType,
    UserMessageBoxW,
    UserMessageBoxA,
    UserGetSystemMetrics,
    UserLoadStringW,
    UserCreateWindowExW,
    UserDefWindowProcW,
    UserDestroyWindow,
    UserShowWindow,
    UserGetMessageW,
    UserTranslateMessage,
    UserDispatchMessageW,
    UserPostQuitMessage,
    UserRegisterClassExW,
    UserSendMessageW,
    UserPostMessageW,
    UserSetWindowTextW,
    UserGetDC,
    UserReleaseDC,
    UserBeginPaint,
    UserEndPaint,
    UserDrawTextW,
    UserFillRect,
    UserFrameRect,
    UserGetClientRect,
    UserInvalidateRect,
    UserUpdateWindow,
    UserLoadCursorW,
    UserLoadIconW,
    UserIsDlgButtonChecked,
    UserSetTimer,
    UserKillTimer,
    GdiCreatePen,
    GdiCreateSolidBrush,
    GdiDeleteObject,
    GdiEllipse,
    GdiGetTextExtentPoint32W,
    GdiLineTo,
    GdiMoveToEx,
    GdiPolygon,
    GdiPolyline,
    GdiRectangle,
    GdiRoundRect,
    GdiSelectObject,
    GdiSetBkMode,
    GdiSetPixel,
    GdiSetTextColor,
    GdiTextOutW,
    IsBadStringPtrA,
    IsBadStringPtrW,
    LstrcmpA,
    LstrcmpW,
    LstrcmpiA,
    LstrcmpiW,
    CrtWcschr,
    CrtWcsrchr,
    CrtWcscpy,
    CrtWcscat,
    CrtWcsncmp,
    CrtWcsnicmp,
    GetConsoleCP,
    GetConsoleOutputCP,
    SetConsoleCP,
    SetConsoleOutputCP,
    GetFileAttributesExA,
    GetFileAttributesExW,
    GetTempPathA,
    GetTempPathW,
    ExpandEnvironmentStringsA,
    ExpandEnvironmentStringsW,
    CrtStrcpy,
    CrtStrcat,
    CrtStrrchr,
    CrtStrstr,
    CrtWcsncpy,
}

impl ApiFunction {
    /// Catalog id / generic thunk slot index.
    pub const fn id(self) -> u16 {
        self as u16
    }

    /// Decode an id from the generic thunk.
    pub fn from_id(id: u16) -> Option<Self> {
        API_SPECS.get(id as usize).map(|spec| spec.function)
    }

    /// True when this function is transported through the `user32`/`gdi32`
    /// window gateway registered by `win-apps`.
    pub const fn is_window_gateway(self) -> bool {
        self.id() >= ApiFunction::UserMessageBoxW.id()
            && self.id() <= ApiFunction::GdiTextOutW.id()
    }
}

/// Import metadata for one implemented function.
#[derive(Clone, Copy, Debug)]
pub struct ApiSpec {
    /// Handler identity.
    pub function: ApiFunction,
    /// DLL names (case-insensitive).
    pub dlls: &'static [&'static str],
    /// Export names (case-sensitive).
    pub names: &'static [&'static str],
}

const KERNEL32: &[&str] = &["kernel32.dll", "kernelbase.dll"];
const UCRT: &[&str] = &["ucrtbase.dll", "msvcrt.dll"];
const USER32: &[&str] = &["user32.dll"];
const GDI32: &[&str] = &["gdi32.dll"];

macro_rules! spec {
    ($fn:ident, $dll:expr, [$($name:literal),+]) => {
        ApiSpec {
            function: ApiFunction::$fn,
            dlls: $dll,
            names: &[$($name),+],
        }
    };
}

/// Catalog entries, indexed by [`ApiFunction::id`].
pub static API_SPECS: &[ApiSpec] = &[
    spec!(GetCommandLineA, KERNEL32, ["GetCommandLineA"]),
    spec!(GetCommandLineW, KERNEL32, ["GetCommandLineW"]),
    spec!(GetEnvironmentStringsA, KERNEL32, ["GetEnvironmentStringsA"]),
    spec!(GetEnvironmentStringsW, KERNEL32, ["GetEnvironmentStringsW"]),
    spec!(FreeEnvironmentStringsA, KERNEL32, ["FreeEnvironmentStringsA"]),
    spec!(FreeEnvironmentStringsW, KERNEL32, ["FreeEnvironmentStringsW"]),
    spec!(GetEnvironmentVariableA, KERNEL32, ["GetEnvironmentVariableA"]),
    spec!(GetEnvironmentVariableW, KERNEL32, ["GetEnvironmentVariableW"]),
    spec!(GetCurrentDirectoryA, KERNEL32, ["GetCurrentDirectoryA"]),
    spec!(GetCurrentDirectoryW, KERNEL32, ["GetCurrentDirectoryW"]),
    spec!(GetModuleFileNameA, KERNEL32, ["GetModuleFileNameA"]),
    spec!(GetModuleFileNameW, KERNEL32, ["GetModuleFileNameW"]),
    spec!(GetModuleHandleA, KERNEL32, ["GetModuleHandleA"]),
    spec!(GetModuleHandleW, KERNEL32, ["GetModuleHandleW"]),
    spec!(LoadLibraryA, KERNEL32, ["LoadLibraryA"]),
    spec!(LoadLibraryW, KERNEL32, ["LoadLibraryW"]),
    spec!(FreeLibrary, KERNEL32, ["FreeLibrary"]),
    spec!(GetProcAddress, KERNEL32, ["GetProcAddress"]),
    spec!(GetStartupInfoA, KERNEL32, ["GetStartupInfoA"]),
    spec!(GetStartupInfoW, KERNEL32, ["GetStartupInfoW"]),
    spec!(GetCurrentProcess, KERNEL32, ["GetCurrentProcess"]),
    spec!(GetCurrentProcessId, KERNEL32, ["GetCurrentProcessId"]),
    spec!(GetCurrentThread, KERNEL32, ["GetCurrentThread"]),
    spec!(GetCurrentThreadId, KERNEL32, ["GetCurrentThreadId"]),
    spec!(GetSystemInfo, KERNEL32, ["GetSystemInfo"]),
    spec!(GetNativeSystemInfo, KERNEL32, ["GetNativeSystemInfo"]),
    spec!(GetOEMCP, KERNEL32, ["GetOEMCP"]),
    spec!(GetACP, KERNEL32, ["GetACP"]),
    spec!(MultiByteToWideChar, KERNEL32, ["MultiByteToWideChar"]),
    spec!(WideCharToMultiByte, KERNEL32, ["WideCharToMultiByte"]),
    spec!(CreateFileA, KERNEL32, ["CreateFileA"]),
    spec!(CreateFileW, KERNEL32, ["CreateFileW"]),
    spec!(ReadFile, KERNEL32, ["ReadFile"]),
    spec!(CloseHandle, KERNEL32, ["CloseHandle"]),
    spec!(SetFilePointer, KERNEL32, ["SetFilePointer"]),
    spec!(SetFilePointerEx, KERNEL32, ["SetFilePointerEx"]),
    spec!(GetFileSize, KERNEL32, ["GetFileSize"]),
    spec!(GetFileSizeEx, KERNEL32, ["GetFileSizeEx"]),
    spec!(GetFileAttributesA, KERNEL32, ["GetFileAttributesA"]),
    spec!(GetFileAttributesW, KERNEL32, ["GetFileAttributesW"]),
    spec!(FlushFileBuffers, KERNEL32, ["FlushFileBuffers"]),
    spec!(GetProcessHeap, KERNEL32, ["GetProcessHeap"]),
    spec!(HeapAlloc, KERNEL32, ["HeapAlloc"]),
    spec!(HeapReAlloc, KERNEL32, ["HeapReAlloc"]),
    spec!(HeapFree, KERNEL32, ["HeapFree"]),
    spec!(HeapSize, KERNEL32, ["HeapSize"]),
    spec!(LocalAlloc, KERNEL32, ["LocalAlloc"]),
    spec!(LocalFree, KERNEL32, ["LocalFree"]),
    spec!(GlobalAlloc, KERNEL32, ["GlobalAlloc"]),
    spec!(GlobalFree, KERNEL32, ["GlobalFree"]),
    spec!(VirtualAlloc, KERNEL32, ["VirtualAlloc"]),
    spec!(VirtualFree, KERNEL32, ["VirtualFree"]),
    spec!(VirtualProtect, KERNEL32, ["VirtualProtect"]),
    spec!(CrtMalloc, UCRT, ["malloc"]),
    spec!(CrtCalloc, UCRT, ["calloc"]),
    spec!(CrtRealloc, UCRT, ["realloc"]),
    spec!(CrtFree, UCRT, ["free"]),
    spec!(CrtMemcpy, UCRT, ["memcpy"]),
    spec!(CrtMemmove, UCRT, ["memmove"]),
    spec!(CrtMemset, UCRT, ["memset"]),
    spec!(CrtMemcmp, UCRT, ["memcmp"]),
    spec!(CrtStrlen, UCRT, ["strlen"]),
    spec!(CrtStrcmp, UCRT, ["strcmp"]),
    spec!(CrtStrncmp, UCRT, ["strncmp"]),
    spec!(CrtStrchr, UCRT, ["strchr"]),
    spec!(CrtStrcspn, UCRT, ["strcspn"]),
    spec!(CrtStrdup, UCRT, ["_strdup"]),
    spec!(CrtWcslen, UCRT, ["wcslen"]),
    spec!(CrtWcscmp, UCRT, ["wcscmp"]),
    spec!(CrtWcsicmp, UCRT, ["_wcsicmp"]),
    spec!(CrtWcsdup, UCRT, ["_wcsdup"]),
    spec!(CrtIobFunc, UCRT, ["__acrt_iob_func"]),
    spec!(CrtFwrite, UCRT, ["fwrite"]),
    spec!(CrtExit, UCRT, ["exit", "_exit"]),
    spec!(CrtAbort, UCRT, ["abort", "terminate"]),
    spec!(CrtPArgc, UCRT, ["__p___argc"]),
    spec!(CrtPArgv, UCRT, ["__p___argv"]),
    spec!(CrtPWargv, UCRT, ["__p___wargv"]),
    spec!(
        CrtInitialEnvA,
        UCRT,
        ["_get_initial_narrow_environment"]
    ),
    spec!(
        CrtInitialEnvW,
        UCRT,
        ["_get_initial_wide_environment"]
    ),
    spec!(CrtConfigureArgvA, UCRT, ["_configure_narrow_argv"]),
    spec!(CrtConfigureArgvW, UCRT, ["_configure_wide_argv"]),
    spec!(
        CrtInitializeEnvA,
        UCRT,
        ["_initialize_narrow_environment"]
    ),
    spec!(CrtInitializeEnvW, UCRT, ["_initialize_wide_environment"]),
    spec!(CrtGetenv, UCRT, ["getenv"]),
    spec!(CrtSetAppType, UCRT, ["_set_app_type"]),
    spec!(UserMessageBoxW, USER32, ["MessageBoxW"]),
    spec!(UserMessageBoxA, USER32, ["MessageBoxA"]),
    spec!(UserGetSystemMetrics, USER32, ["GetSystemMetrics"]),
    spec!(UserLoadStringW, USER32, ["LoadStringW"]),
    spec!(UserCreateWindowExW, USER32, ["CreateWindowExW"]),
    spec!(UserDefWindowProcW, USER32, ["DefWindowProcW"]),
    spec!(UserDestroyWindow, USER32, ["DestroyWindow"]),
    spec!(UserShowWindow, USER32, ["ShowWindow"]),
    spec!(UserGetMessageW, USER32, ["GetMessageW"]),
    spec!(UserTranslateMessage, USER32, ["TranslateMessage"]),
    spec!(UserDispatchMessageW, USER32, ["DispatchMessageW"]),
    spec!(UserPostQuitMessage, USER32, ["PostQuitMessage"]),
    spec!(UserRegisterClassExW, USER32, ["RegisterClassExW"]),
    spec!(UserSendMessageW, USER32, ["SendMessageW"]),
    spec!(UserPostMessageW, USER32, ["PostMessageW"]),
    spec!(UserSetWindowTextW, USER32, ["SetWindowTextW"]),
    spec!(UserGetDC, USER32, ["GetDC"]),
    spec!(UserReleaseDC, USER32, ["ReleaseDC"]),
    spec!(UserBeginPaint, USER32, ["BeginPaint"]),
    spec!(UserEndPaint, USER32, ["EndPaint"]),
    spec!(UserDrawTextW, USER32, ["DrawTextW"]),
    spec!(UserFillRect, USER32, ["FillRect"]),
    spec!(UserFrameRect, USER32, ["FrameRect"]),
    spec!(UserGetClientRect, USER32, ["GetClientRect"]),
    spec!(UserInvalidateRect, USER32, ["InvalidateRect"]),
    spec!(UserUpdateWindow, USER32, ["UpdateWindow"]),
    spec!(UserLoadCursorW, USER32, ["LoadCursorW"]),
    spec!(UserLoadIconW, USER32, ["LoadIconW"]),
    spec!(UserIsDlgButtonChecked, USER32, ["IsDlgButtonChecked"]),
    spec!(UserSetTimer, USER32, ["SetTimer"]),
    spec!(UserKillTimer, USER32, ["KillTimer"]),
    spec!(GdiCreatePen, GDI32, ["CreatePen"]),
    spec!(GdiCreateSolidBrush, GDI32, ["CreateSolidBrush"]),
    spec!(GdiDeleteObject, GDI32, ["DeleteObject"]),
    spec!(GdiEllipse, GDI32, ["Ellipse"]),
    spec!(GdiGetTextExtentPoint32W, GDI32, ["GetTextExtentPoint32W"]),
    spec!(GdiLineTo, GDI32, ["LineTo"]),
    spec!(GdiMoveToEx, GDI32, ["MoveToEx"]),
    spec!(GdiPolygon, GDI32, ["Polygon"]),
    spec!(GdiPolyline, GDI32, ["Polyline"]),
    spec!(GdiRectangle, GDI32, ["Rectangle"]),
    spec!(GdiRoundRect, GDI32, ["RoundRect"]),
    spec!(GdiSelectObject, GDI32, ["SelectObject"]),
    spec!(GdiSetBkMode, GDI32, ["SetBkMode"]),
    spec!(GdiSetPixel, GDI32, ["SetPixel"]),
    spec!(GdiSetTextColor, GDI32, ["SetTextColor"]),
    spec!(GdiTextOutW, GDI32, ["TextOutW"]),
    spec!(IsBadStringPtrA, KERNEL32, ["IsBadStringPtrA"]),
    spec!(IsBadStringPtrW, KERNEL32, ["IsBadStringPtrW"]),
    spec!(LstrcmpA, KERNEL32, ["lstrcmpA"]),
    spec!(LstrcmpW, KERNEL32, ["lstrcmpW"]),
    spec!(LstrcmpiA, KERNEL32, ["lstrcmpiA"]),
    spec!(LstrcmpiW, KERNEL32, ["lstrcmpiW"]),
    spec!(CrtWcschr, UCRT, ["wcschr"]),
    spec!(CrtWcsrchr, UCRT, ["wcsrchr"]),
    spec!(CrtWcscpy, UCRT, ["wcscpy"]),
    spec!(CrtWcscat, UCRT, ["wcscat"]),
    spec!(CrtWcsncmp, UCRT, ["wcsncmp"]),
    spec!(CrtWcsnicmp, UCRT, ["_wcsnicmp"]),
    spec!(GetConsoleCP, KERNEL32, ["GetConsoleCP"]),
    spec!(GetConsoleOutputCP, KERNEL32, ["GetConsoleOutputCP"]),
    spec!(SetConsoleCP, KERNEL32, ["SetConsoleCP"]),
    spec!(SetConsoleOutputCP, KERNEL32, ["SetConsoleOutputCP"]),
    spec!(GetFileAttributesExA, KERNEL32, ["GetFileAttributesExA"]),
    spec!(GetFileAttributesExW, KERNEL32, ["GetFileAttributesExW"]),
    spec!(GetTempPathA, KERNEL32, ["GetTempPathA"]),
    spec!(GetTempPathW, KERNEL32, ["GetTempPathW"]),
    spec!(
        ExpandEnvironmentStringsA,
        KERNEL32,
        ["ExpandEnvironmentStringsA"]
    ),
    spec!(
        ExpandEnvironmentStringsW,
        KERNEL32,
        ["ExpandEnvironmentStringsW"]
    ),
    spec!(CrtStrcpy, UCRT, ["strcpy"]),
    spec!(CrtStrcat, UCRT, ["strcat"]),
    spec!(CrtStrrchr, UCRT, ["strrchr"]),
    spec!(CrtStrstr, UCRT, ["strstr"]),
    spec!(CrtWcsncpy, UCRT, ["wcsncpy"]),
];

/// Look up one import by DLL and exported function name.
///
/// Trailing NULs are ignored. DLL matching is ASCII case-insensitive and
/// accepts `api-ms-win-crt-*` API-set names as aliases of `ucrtbase.dll`.
pub fn lookup_import(dll: &[u8], name: &[u8]) -> Option<&'static ApiSpec> {
    let dll = trim_nuls(dll);
    let name = trim_nuls(name);
    for spec in API_SPECS {
        if !spec.names.iter().any(|candidate| candidate.as_bytes() == name) {
            continue;
        }
        if spec.dlls.iter().any(|candidate| {
            dll_matches(dll, candidate)
        }) {
            return Some(spec);
        }
    }
    None
}

/// Resolve an export for `GetProcAddress` in one built-in module.
pub fn lookup_export(module: &str, name: &str) -> Option<&'static ApiSpec> {
    lookup_import(module.as_bytes(), name.as_bytes())
}

fn dll_matches(dll: &[u8], candidate: &str) -> bool {
    if dll.eq_ignore_ascii_case(candidate.as_bytes()) {
        return true;
    }
    if candidate == "ucrtbase.dll" {
        if dll.eq_ignore_ascii_case(b"api-ms-win-crt-runtime-l1-1-0.dll")
            || dll.starts_with(b"api-ms-win-crt-")
            || dll.starts_with(b"API-MS-WIN-CRT-")
        {
            return true;
        }
    }
    // Windows accepts DLL names without the `.dll` suffix in several APIs.
    let suffixless = |value: &[u8]| {
        value.len() >= 4 && value[value.len() - 4..].eq_ignore_ascii_case(b".dll")
    };
    if !suffixless(dll) {
        let mut buffer = [0u8; 64];
        if dll.len() + 4 <= buffer.len() {
            buffer[..dll.len()].copy_from_slice(dll);
            buffer[dll.len()..dll.len() + 4].copy_from_slice(b".dll");
            return dll_matches(&buffer[..dll.len() + 4], candidate);
        }
    }
    false
}

fn trim_nuls(mut bytes: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = bytes {
        bytes = rest;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_dense_and_match_table_order() {
        for (index, spec) in API_SPECS.iter().enumerate() {
            assert_eq!(spec.function.id() as usize, index);
            assert_eq!(ApiFunction::from_id(index as u16), Some(spec.function));
        }
        assert_eq!(ApiFunction::from_id(API_SPECS.len() as u16), None);
        assert!(API_SPECS.len() <= 224, "generic thunk window is full");
    }

    #[test]
    fn lookups_cover_aliases_and_reject_unknowns() {
        assert_eq!(
            lookup_import(b"KERNEL32.DLL", b"GetCommandLineW\0").unwrap().function,
            ApiFunction::GetCommandLineW
        );
        assert_eq!(
            lookup_import(b"api-ms-win-crt-heap-l1-1-0.dll", b"malloc")
                .unwrap()
                .function,
            ApiFunction::CrtMalloc
        );
        assert_eq!(
            lookup_import(b"ucrtbase.dll", b"exit").unwrap().function,
            ApiFunction::CrtExit
        );
        assert!(lookup_import(b"kernel32.dll", b"CreateProcessW").is_none());
        assert!(lookup_import(b"unknown.dll", b"malloc").is_none());
        assert!(lookup_import(b"kernel32.dll", b"getcommandlinew").is_none());
        assert_eq!(
            lookup_import(b"GDI32.DLL", b"Rectangle").unwrap().function,
            ApiFunction::GdiRectangle
        );
        assert!(lookup_import(b"user32.dll", b"Rectangle").is_none());
        assert!(lookup_import(b"gdi32.dll", b"DrawTextW").is_none());
        assert!(ApiFunction::GdiRectangle.is_window_gateway());
        assert!(ApiFunction::UserBeginPaint.is_window_gateway());
        assert!(!ApiFunction::CrtStrlen.is_window_gateway());
        assert_eq!(
            lookup_import(b"kernel32.dll", b"GetFileAttributesExW")
                .unwrap()
                .function,
            ApiFunction::GetFileAttributesExW
        );
        assert_eq!(
            lookup_import(b"KERNELBASE.DLL", b"ExpandEnvironmentStringsA")
                .unwrap()
                .function,
            ApiFunction::ExpandEnvironmentStringsA
        );
        assert_eq!(
            lookup_import(b"ucrtbase.dll", b"strstr")
                .unwrap()
                .function,
            ApiFunction::CrtStrstr
        );
        assert_eq!(
            lookup_import(b"api-ms-win-crt-string-l1-1-0.dll", b"wcsncpy")
                .unwrap()
                .function,
            ApiFunction::CrtWcsncpy
        );
        assert!(lookup_import(b"user32.dll", b"GetTempPathW").is_none());
    }
}
