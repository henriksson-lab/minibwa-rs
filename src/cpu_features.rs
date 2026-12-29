//! Runtime CPU feature detection for internal SIMD dispatch.
//!
//! SIMD code paths are selected at run time so one binary runs on any CPU of
//! its target architecture. Callers of the public API never see this: each
//! public entry point checks the features below and calls an internal,
//! monomorphized copy of its body compiled with the matching
//! `#[target_feature]`. When the build already enables a feature (for example
//! with `-C target-cpu=native`), the check folds to a constant.
//!
//! aarch64 needs no detection: NEON is part of every aarch64 target.
#![cfg_attr(not(any(target_arch = "x86", target_arch = "x86_64")), allow(dead_code))]

/// SSE4.1 (`pblendvb`, `pmaxsb`, `pmaxsd`, ...), used by the ksw2 kernels.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
#[inline]
pub(crate) fn has_sse41() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        cfg!(target_feature = "sse4.1") || std::arch::is_x86_feature_detected!("sse4.1")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Hardware `popcnt`, used by FM-index rank queries.
#[inline]
pub(crate) fn has_popcnt() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        cfg!(target_feature = "popcnt") || std::arch::is_x86_feature_detected!("popcnt")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

/// SSE2, baseline on x86_64 but optional on 32-bit x86.
#[inline]
pub(crate) fn has_sse2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        true
    }
    #[cfg(target_arch = "x86")]
    {
        cfg!(target_feature = "sse2") || std::arch::is_x86_feature_detected!("sse2")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}
