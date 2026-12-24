//! Import classification and diagnostic report for unsupported imports.

use core::fmt;

use rustos_pe_loader::PeFile;

use crate::error::PeKernelError;
use crate::thunks;

/// Maximum missing imports recorded individually.
pub const MAX_IMPORT_ISSUES: usize = 32;
/// Maximum stored DLL name bytes.
pub const MAX_DIAGNOSTIC_DLL: usize = 64;
/// Maximum stored function name bytes.
pub const MAX_DIAGNOSTIC_FUNCTION: usize = 96;

/// Why one import cannot be resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportIssueKind {
    /// The DLL is not a known built-in/runtime DLL.
    UnsupportedDll,
    /// The DLL is known but the named export is not implemented.
    UnsupportedFunction,
    /// The import is by ordinal, which is not supported.
    Ordinal,
}

/// Classification used by the loader for one named import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImportTarget {
    Legacy(thunks::Thunk),
    Runtime(u16),
}

pub(crate) fn classify_import(
    dll: &[u8],
    name: &[u8],
) -> Result<ImportTarget, ImportIssueKind> {
    if let Some(thunk) = thunks::legacy_thunk_for_export(dll, name) {
        return Ok(ImportTarget::Legacy(thunk));
    }
    if let Some(spec) = rustos_win_runtime::catalog::lookup_import(dll, name) {
        return Ok(ImportTarget::Runtime(spec.function.id()));
    }
    if rustos_win_runtime::module_mask_for_dll(dll) != 0 {
        Err(ImportIssueKind::UnsupportedFunction)
    } else {
        Err(ImportIssueKind::UnsupportedDll)
    }
}

/// One unsupported import, with bounded text storage for diagnostics.
#[derive(Clone, Copy)]
pub struct ImportIssue {
    dll: [u8; MAX_DIAGNOSTIC_DLL],
    dll_len: usize,
    function: [u8; MAX_DIAGNOSTIC_FUNCTION],
    function_len: usize,
    /// Ordinal when `kind == Ordinal`.
    pub ordinal: u16,
    /// Failure classification.
    pub kind: ImportIssueKind,
}

impl ImportIssue {
    const EMPTY: Self = Self {
        dll: [0; MAX_DIAGNOSTIC_DLL],
        dll_len: 0,
        function: [0; MAX_DIAGNOSTIC_FUNCTION],
        function_len: 0,
        ordinal: 0,
        kind: ImportIssueKind::UnsupportedDll,
    };

    /// DLL name, possibly truncated at [`MAX_DIAGNOSTIC_DLL`].
    pub fn dll(&self) -> &str {
        core::str::from_utf8(&self.dll[..self.dll_len]).unwrap_or("?")
    }

    /// Function name, possibly truncated at [`MAX_DIAGNOSTIC_FUNCTION`].
    pub fn function(&self) -> &str {
        core::str::from_utf8(&self.function[..self.function_len]).unwrap_or("?")
    }
}

impl fmt::Debug for ImportIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportIssue")
            .field("dll", &self.dll())
            .field("function", &self.function())
            .field("ordinal", &self.ordinal)
            .field("kind", &self.kind)
            .finish()
    }
}

/// Complete import audit for one PE image.
#[derive(Clone)]
pub struct ImportReport {
    /// All named/ordinal imports found.
    pub total_imports: u32,
    /// Imports resolved through hand-written legacy thunks.
    pub legacy_imports: u32,
    /// Imports resolved through generated runtime thunks.
    pub extended_imports: u32,
    /// Total unresolved imports (may exceed `issues_recorded`).
    pub missing_imports: u32,
    issues: [ImportIssue; MAX_IMPORT_ISSUES],
    issues_recorded: usize,
}

impl ImportReport {
    /// Recorded unsupported imports, at most [`MAX_IMPORT_ISSUES`].
    pub fn issues(&self) -> &[ImportIssue] {
        &self.issues[..self.issues_recorded]
    }

    /// True if every import resolved and no issue list overflowed.
    pub fn all_resolved(&self) -> bool {
        self.missing_imports == 0
    }

    fn record(&mut self, dll: &[u8], name: &[u8], ordinal: u16, kind: ImportIssueKind) {
        self.missing_imports = self.missing_imports.saturating_add(1);
        if self.issues_recorded >= MAX_IMPORT_ISSUES {
            return;
        }
        let mut issue = ImportIssue::EMPTY;
        let dll_copy = core::cmp::min(dll.len(), MAX_DIAGNOSTIC_DLL - 1);
        issue.dll[..dll_copy].copy_from_slice(&dll[..dll_copy]);
        issue.dll_len = dll_copy;
        let name_copy = core::cmp::min(name.len(), MAX_DIAGNOSTIC_FUNCTION - 1);
        issue.function[..name_copy].copy_from_slice(&name[..name_copy]);
        issue.function_len = name_copy;
        issue.ordinal = ordinal;
        issue.kind = kind;
        self.issues[self.issues_recorded] = issue;
        self.issues_recorded += 1;
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "imports: {} total, {} resolved ({} legacy, {} extended), {} missing",
            self.total_imports,
            self.legacy_imports + self.extended_imports,
            self.legacy_imports,
            self.extended_imports,
            self.missing_imports
        )?;
        for issue in self.issues() {
            match issue.kind {
                ImportIssueKind::Ordinal => write!(
                    f,
                    "\n  {}!ordinal #{} (unsupported ordinal import)",
                    issue.dll(),
                    issue.ordinal
                )?,
                ImportIssueKind::UnsupportedDll => write!(
                    f,
                    "\n  {}!{} (unsupported DLL)",
                    issue.dll(),
                    issue.function()
                )?,
                ImportIssueKind::UnsupportedFunction => write!(
                    f,
                    "\n  {}!{} (unsupported function)",
                    issue.dll(),
                    issue.function()
                )?,
            }
        }
        Ok(())
    }
}

/// Audit all imports of `image` without mapping it.
pub fn inspect_imports(image: &[u8]) -> Result<ImportReport, PeKernelError> {
    let pe = PeFile::parse(image)?;
    let mut report = ImportReport {
        total_imports: 0,
        legacy_imports: 0,
        extended_imports: 0,
        missing_imports: 0,
        issues: [ImportIssue::EMPTY; MAX_IMPORT_ISSUES],
        issues_recorded: 0,
    };
    for import in pe.imports() {
        let import = import?;
        report.total_imports = report.total_imports.saturating_add(1);
        let Some(name) = import.name else {
            report.record(
                import.dll_name,
                b"",
                import.ordinal.unwrap_or(0),
                ImportIssueKind::Ordinal,
            );
            continue;
        };
        match classify_import(import.dll_name, name) {
            Ok(ImportTarget::Legacy(_)) => {
                report.legacy_imports = report.legacy_imports.saturating_add(1);
            }
            Ok(ImportTarget::Runtime(_)) => {
                report.extended_imports = report.extended_imports.saturating_add(1);
            }
            Err(kind) => report.record(
                import.dll_name,
                name,
                import.ordinal.unwrap_or(0),
                kind,
            ),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUI_PAINT: &[u8] = include_bytes!("../../fixtures/compat/gui_paint.exe");
    const GUI_EVENTS: &[u8] = include_bytes!("../../fixtures/compat/gui_events.exe");
    const GUI_TIMER: &[u8] = include_bytes!("../../fixtures/compat/gui_timer.exe");
    const MISSING: &[u8] = include_bytes!("../../win-runtime/fixtures/missing_imports.exe");
    const ORDINAL: &[u8] = include_bytes!("../../win-runtime/fixtures/ordinal.exe");

    #[test]
    fn real_gui_fixtures_are_fully_covered_by_the_catalog() {
        for image in [GUI_PAINT, GUI_EVENTS, GUI_TIMER] {
            let report = inspect_imports(image).unwrap();
            assert!(report.all_resolved(), "{}", report);
            assert!(report.total_imports >= 20);
            assert!(report.extended_imports >= 20);
            assert!(report.legacy_imports >= 1);
        }
    }

    #[test]
    fn missing_import_report_lists_dlls_and_functions() {
        let report = inspect_imports(MISSING).unwrap();
        assert_eq!(report.total_imports, 4);
        assert_eq!(report.legacy_imports, 1);
        assert_eq!(report.extended_imports, 0);
        assert_eq!(report.missing_imports, 3);
        assert_eq!(report.issues().len(), 3);
        assert!(report.issues().iter().any(|issue| {
            issue.dll() == "kernel32.dll"
                && issue.function() == "CreateProcessW"
                && issue.kind == ImportIssueKind::UnsupportedFunction
        }));
        assert!(report.issues().iter().any(|issue| {
            issue.dll() == "advapi32.dll" && issue.kind == ImportIssueKind::UnsupportedDll
        }));
        let text = std::format!("{}", report);
        assert!(text.contains("kernel32.dll!LoadLibraryExW"));
        assert!(text.contains("advapi32.dll!RegOpenKeyExW"));
    }

    #[test]
    fn ordinal_import_is_reported_and_not_resolved_by_name() {
        let report = inspect_imports(ORDINAL).unwrap();
        assert_eq!(report.total_imports, 1);
        assert_eq!(report.missing_imports, 1);
        assert_eq!(report.issues().len(), 1);
        let issue = &report.issues()[0];
        assert_eq!(issue.dll(), "kernel32.dll");
        assert_eq!(issue.kind, ImportIssueKind::Ordinal);
        assert_eq!(issue.ordinal, 1);
    }
}
