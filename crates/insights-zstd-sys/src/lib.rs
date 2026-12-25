//! Shared vendored Zstandard C static library used by native C++ trace SDKs
//! (`insights-tracy` and `insights-rgp`) so both link a single copy of `ZSTD_*` symbols.

unsafe extern "C" {
    fn ZSTD_versionNumber() -> u32;
}

/// Returns the vendored Zstandard version number (`MAJOR*10000 + MINOR*100 + RELEASE`).
pub fn zstd_version_number() -> u32 {
    // SAFETY: `ZSTD_versionNumber` is a pure read-only C function with no preconditions.
    unsafe { ZSTD_versionNumber() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zstd_links_and_reports_version() {
        assert!(zstd_version_number() >= 10_500);
    }
}
