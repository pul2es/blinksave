//! Where the DLLs of the app come from.

use windows::Win32::System::{
    LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories},
    SystemServices::PROCESS_MITIGATION_IMAGE_LOAD_POLICY,
    Threading::{ProcessImageLoadPolicy, SetProcessMitigationPolicy},
};

/// The third bit of the policy, `PreferSystem32Images`.
const SYSTEM32_FIRST: u32 = 1 << 2;

/// Parts of Windows load more DLLs by name later on. The app is often started from the folder of
/// the browser's downloads, where any site can leave a file of such a name. For the DLLs that
/// the program itself names, `scripts/release.ps1` tells the linker the same.
///
/// Four small ones (CRYPTBASE, icu, UMPDC, WarpPal) are loaded by Windows before `main`, and it
/// takes them from the folder of the program first. No program can change that for itself.
pub fn from_windows_only() {
    let mut policy = PROCESS_MITIGATION_IMAGE_LOAD_POLICY::default();
    policy.Anonymous.Flags = SYSTEM32_FIRST;
    // SAFETY: plain calls, and the policy has the size that is told. If one fails, the search
    // stays as it was.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        // It also holds where a part of Windows asks for the folder of the program.
        let _ = SetProcessMitigationPolicy(
            ProcessImageLoadPolicy,
            (&raw const policy).cast(),
            size_of_val(&policy),
        );
    }
}
