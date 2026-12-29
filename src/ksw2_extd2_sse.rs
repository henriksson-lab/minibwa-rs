#![allow(unused_variables, dead_code, non_snake_case, unreachable_code)]

use crate::ksw2::{
    ksw_apply_zdrop, ksw_backtrack_trace, ksw_extz_t, ksw_reset_extz, put_traceback_scratch,
    take_traceback_scratch, KSW_EZ_APPROX_DROP, KSW_EZ_APPROX_MAX, KSW_EZ_EXTZ_ONLY,
    KSW_EZ_GENERIC_SC, KSW_EZ_REV_CIGAR, KSW_EZ_RIGHT, KSW_EZ_SCORE_ONLY, KSW_NEG_INF,
};
#[cfg(not(target_arch = "x86_64"))]
use crate::s2n_lite;
use std::cell::RefCell;
use std::mem::MaybeUninit;
use std::thread::LocalKey;

thread_local! {
    static EXTD_U: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_V: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_X: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_Y: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_X2: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_Y2: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_S: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_SF_QR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTD_H: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static EXTD_P: RefCell<Vec<MaybeUninit<u8>>> = const { RefCell::new(Vec::new()) };
    static EXTD_OFF: RefCell<Vec<MaybeUninit<i32>>> = const { RefCell::new(Vec::new()) };
    static EXTD_OFF_END: RefCell<Vec<MaybeUninit<i32>>> = const { RefCell::new(Vec::new()) };
}

const KSW_TLS_RETAIN_MAX_BYTES: usize = 16 * 1024 * 1024;

#[inline(always)]
fn retain_capacity<T>(v: &Vec<T>) -> bool {
    v.capacity().saturating_mul(std::mem::size_of::<T>()) <= KSW_TLS_RETAIN_MAX_BYTES
}

#[inline(always)]
fn take_u8(key: &'static LocalKey<RefCell<Vec<u8>>>, len: usize, fill: u8) -> Vec<u8> {
    key.with(|cell| {
        let mut v = std::mem::take(&mut *cell.borrow_mut());
        v.clear();
        v.resize(len, fill);
        v
    })
}

#[inline(always)]
fn put_u8(key: &'static LocalKey<RefCell<Vec<u8>>>, mut v: Vec<u8>) {
    v.clear();
    if !retain_capacity(&v) {
        v = Vec::new();
    }
    key.with(|cell| {
        *cell.borrow_mut() = v;
    });
}

#[inline(always)]
fn take_i32(key: &'static LocalKey<RefCell<Vec<i32>>>, len: usize, fill: i32) -> Vec<i32> {
    key.with(|cell| {
        let mut v = std::mem::take(&mut *cell.borrow_mut());
        v.clear();
        v.resize(len, fill);
        v
    })
}

#[inline(always)]
fn put_i32(key: &'static LocalKey<RefCell<Vec<i32>>>, mut v: Vec<i32>) {
    v.clear();
    if !retain_capacity(&v) {
        v = Vec::new();
    }
    key.with(|cell| {
        *cell.borrow_mut() = v;
    });
}

#[inline(always)]
unsafe fn load16_at(slice: &[u8], offset: usize) -> [u8; 16] {
    let mut out = [0u8; 16];
    unsafe {
        std::ptr::copy_nonoverlapping(slice.as_ptr().add(offset), out.as_mut_ptr(), 16);
    }
    out
}

#[inline(always)]
unsafe fn store16_at(slice: &mut [u8], offset: usize, value: [u8; 16]) {
    unsafe {
        std::ptr::copy_nonoverlapping(value.as_ptr(), slice.as_mut_ptr().add(offset), 16);
    }
}

#[inline(always)]
fn lane_le(value: &[u8; 16], i: usize) -> i32 {
    i32::from_le_bytes([
        value[4 * i],
        value[4 * i + 1],
        value[4 * i + 2],
        value[4 * i + 3],
    ])
}

#[inline(always)]
unsafe fn load_i32x4_at(slice: &[i32], offset: usize) -> [u8; 16] {
    // Lanes are stored little-endian to match the s2n_lite fallback layout
    // (a no-op on little-endian targets).
    let mut out = [0u8; 16];
    for i in 0..4 {
        // SAFETY: caller guarantees `offset + 4 <= slice.len()`.
        let v = unsafe { *slice.get_unchecked(offset + i) };
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

#[inline(always)]
unsafe fn store_i32x4_at(slice: &mut [i32], offset: usize, value: [u8; 16]) {
    for i in 0..4 {
        // SAFETY: caller guarantees `offset + 4 <= slice.len()`.
        unsafe { *slice.get_unchecked_mut(offset + i) = lane_le(&value, i) };
    }
}

#[inline(always)]
unsafe fn i32x4_to_array(value: [u8; 16]) -> [i32; 4] {
    std::array::from_fn(|i| lane_le(&value, i))
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn loadu128_u8(slice: &[u8], offset: usize) -> std::arch::x86_64::__m128i {
    unsafe { std::arch::x86_64::_mm_loadu_si128(slice.as_ptr().add(offset).cast()) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn loadu128_u8_ptr(ptr: *const u8, offset: usize) -> std::arch::x86_64::__m128i {
    unsafe { std::arch::x86_64::_mm_loadu_si128(ptr.add(offset).cast()) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn storeu128_u8(slice: &mut [u8], offset: usize, value: std::arch::x86_64::__m128i) {
    unsafe { std::arch::x86_64::_mm_storeu_si128(slice.as_mut_ptr().add(offset).cast(), value) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn storeu128_u8_ptr(ptr: *mut u8, offset: usize, value: std::arch::x86_64::__m128i) {
    unsafe { std::arch::x86_64::_mm_storeu_si128(ptr.add(offset).cast(), value) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn loadu128_i32_ptr(ptr: *const i32, offset: usize) -> std::arch::x86_64::__m128i {
    unsafe { std::arch::x86_64::_mm_loadu_si128(ptr.add(offset).cast()) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn storeu128_i32_ptr(ptr: *mut i32, offset: usize, value: std::arch::x86_64::__m128i) {
    unsafe { std::arch::x86_64::_mm_storeu_si128(ptr.add(offset).cast(), value) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn i8x4_to_i32x4_ptr<const SSE41: bool>(ptr: *const u8, offset: usize) -> std::arch::x86_64::__m128i {
    let p = unsafe { ptr.add(offset) };
    if SSE41 {
        unsafe {
            std::arch::x86_64::_mm_cvtepi8_epi32(std::arch::x86_64::_mm_cvtsi32_si128(
                std::ptr::read_unaligned(p.cast::<i32>()),
            ))
        }
    } else {
        unsafe {
            std::arch::x86_64::_mm_setr_epi32(
                *p.add(0) as i8 as i32,
                *p.add(1) as i8 as i32,
                *p.add(2) as i8 as i32,
                *p.add(3) as i8 as i32,
            )
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn blendv_epi8_native<const SSE41: bool>(
    a: std::arch::x86_64::__m128i,
    b: std::arch::x86_64::__m128i,
    mask: std::arch::x86_64::__m128i,
) -> std::arch::x86_64::__m128i {
    if SSE41 {
        unsafe {
            std::arch::x86_64::_mm_blendv_epi8(a, b, mask)
        }
    } else {
        unsafe {
            let sign = std::arch::x86_64::_mm_cmpgt_epi8(std::arch::x86_64::_mm_setzero_si128(), mask);
            std::arch::x86_64::_mm_or_si128(
                std::arch::x86_64::_mm_and_si128(sign, b),
                std::arch::x86_64::_mm_andnot_si128(sign, a),
            )
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn max_epi8_native<const SSE41: bool>(
    a: std::arch::x86_64::__m128i,
    b: std::arch::x86_64::__m128i,
) -> std::arch::x86_64::__m128i {
    if SSE41 {
        unsafe {
            std::arch::x86_64::_mm_max_epi8(a, b)
        }
    } else {
        unsafe {
            let mask = std::arch::x86_64::_mm_cmpgt_epi8(a, b);
            std::arch::x86_64::_mm_or_si128(
                std::arch::x86_64::_mm_and_si128(mask, a),
                std::arch::x86_64::_mm_andnot_si128(mask, b),
            )
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn min_epi8_native<const SSE41: bool>(
    a: std::arch::x86_64::__m128i,
    b: std::arch::x86_64::__m128i,
) -> std::arch::x86_64::__m128i {
    if SSE41 {
        unsafe {
            std::arch::x86_64::_mm_min_epi8(a, b)
        }
    } else {
        unsafe {
            let mask = std::arch::x86_64::_mm_cmpgt_epi8(a, b);
            std::arch::x86_64::_mm_or_si128(
                std::arch::x86_64::_mm_and_si128(mask, b),
                std::arch::x86_64::_mm_andnot_si128(mask, a),
            )
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn max_epi32_native<const SSE41: bool>(
    a: std::arch::x86_64::__m128i,
    b: std::arch::x86_64::__m128i,
) -> std::arch::x86_64::__m128i {
    if SSE41 {
        unsafe {
            std::arch::x86_64::_mm_max_epi32(a, b)
        }
    } else {
        unsafe {
            let mask = std::arch::x86_64::_mm_cmpgt_epi32(a, b);
            std::arch::x86_64::_mm_or_si128(
                std::arch::x86_64::_mm_and_si128(mask, a),
                std::arch::x86_64::_mm_andnot_si128(mask, b),
            )
        }
    }
}

/// Original C global function `ksw_extd2_sse` from `minibwa/ksw2_extd2_sse.c:16`.
pub fn ksw_extd2_sse(
    km: (),
    qlen: i32,
    query: &[u8],
    tlen: i32,
    target: &[u8],
    m: i8,
    mat: &[i8],
    q: i8,
    e: i8,
    q2: i8,
    e2: i8,
    w: i32,
    zdrop: i32,
    end_bonus: i32,
    flag: i32,
    ez: &mut ksw_extz_t,
) {
    #[cfg(target_arch = "x86_64")]
    if crate::cpu_features::has_sse41() {
        // SAFETY: the CPU supports SSE4.1 (checked above).
        unsafe { ksw_extd2_sse_sse41(km, qlen, query, tlen, target, m, mat, q, e, q2, e2, w, zdrop, end_bonus, flag, ez) };
        return;
    }
    ksw_extd2_sse_impl::<false>(km, qlen, query, tlen, target, m, mat, q, e, q2, e2, w, zdrop, end_bonus, flag, ez);
}

/// # Safety
/// The CPU must support SSE4.1.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn ksw_extd2_sse_sse41(
    km: (),
    qlen: i32,
    query: &[u8],
    tlen: i32,
    target: &[u8],
    m: i8,
    mat: &[i8],
    q: i8,
    e: i8,
    q2: i8,
    e2: i8,
    w: i32,
    zdrop: i32,
    end_bonus: i32,
    flag: i32,
    ez: &mut ksw_extz_t,
) {
    ksw_extd2_sse_impl::<true>(km, qlen, query, tlen, target, m, mat, q, e, q2, e2, w, zdrop, end_bonus, flag, ez);
}

/// Kernel body. `SSE41` selects SSE4.1 instructions on x86_64; it must only be
/// `true` when the body is inlined into a function compiled with SSE4.1.
#[inline(always)]
fn ksw_extd2_sse_impl<const SSE41: bool>(
    km: (),
    qlen: i32,
    query: &[u8],
    tlen: i32,
    target: &[u8],
    m: i8,
    mat: &[i8],
    mut q: i8,
    mut e: i8,
    mut q2: i8,
    mut e2: i8,
    w: i32,
    zdrop: i32,
    end_bonus: i32,
    flag: i32,
    ez: &mut ksw_extz_t,
) {
    // SIMD note: the byte-state DP and exact-max scans use the
    // native-backed s2n_lite shim.
    if (q2 as i32) + (e2 as i32) < (q as i32) + (e as i32) {
        std::mem::swap(&mut q, &mut q2);
        std::mem::swap(&mut e, &mut e2);
    }
    ksw_reset_extz(ez);
    if m <= 1 || qlen <= 0 || tlen <= 0 {
        return;
    }
    let qlen = qlen as usize;
    let tlen = tlen as usize;
    let m = m as usize;
    let q_i32 = q as i32;
    let e_i32 = e as i32;
    let q2_i32 = q2 as i32;
    let e2_i32 = e2 as i32;
    let qe = q_i32 + e_i32;
    let qe2 = q2_i32 + e2_i32;
    let q_byte = q as u8;
    let q2_byte = q2 as u8;
    let qe_byte = qe as i8 as u8;
    let qe2_byte = qe2 as i8 as u8;
    let full_band = qlen.max(tlen) as i32;
    let w = if w < 0 { full_band } else { w.min(full_band) };
    let mut max_sc = mat[0] as i32;
    let mut min_sc = mat[1] as i32;
    for &v in mat.iter().take(m * m).skip(1) {
        let v = v as i32;
        max_sc = max_sc.max(v);
        min_sc = min_sc.min(v);
    }
    if -min_sc > 2 * qe {
        return;
    }
    let mut long_thres = if e != e2 {
        (q2_i32 - q_i32) / (e_i32 - e2_i32) - 1
    } else {
        0
    };
    if q2_i32 + e2_i32 + long_thres * e2_i32 > q_i32 + e_i32 + long_thres * e_i32 {
        long_thres += 1;
    }
    let long_diff = long_thres * (e_i32 - e2_i32) - (q2_i32 - q_i32) - e2_i32;

    let tlen_ = tlen.div_ceil(16);
    let qlen_ = qlen.div_ceil(16);
    let n_vec_bytes = tlen_ * 16;
    let n_col_ = ((qlen.min(tlen).min(w as usize + 1) + 15) / 16) + 1;
    let approx_max = (flag & KSW_EZ_APPROX_MAX) != 0;
    let with_cigar = (flag & KSW_EZ_SCORE_ONLY) == 0;
    let neg_qe = (-qe) as i8 as u8;
    let neg_qe2 = (-qe2) as i8 as u8;
    let mut u = crate::NoDropVec::new(take_u8(&EXTD_U, n_vec_bytes.max(1), neg_qe));
    let mut v = crate::NoDropVec::new(take_u8(&EXTD_V, n_vec_bytes.max(1), neg_qe));
    let mut x = crate::NoDropVec::new(take_u8(&EXTD_X, n_vec_bytes.max(1), neg_qe));
    let mut y = crate::NoDropVec::new(take_u8(&EXTD_Y, n_vec_bytes.max(1), neg_qe));
    let mut x2 = crate::NoDropVec::new(take_u8(&EXTD_X2, n_vec_bytes.max(1), neg_qe2));
    let mut y2 = crate::NoDropVec::new(take_u8(&EXTD_Y2, n_vec_bytes.max(1), neg_qe2));
    let mut s = crate::NoDropVec::new(take_u8(&EXTD_S, (n_vec_bytes + 16).max(1), 0));
    let qr_off = n_vec_bytes;
    let mut sf_qr = crate::NoDropVec::new(take_u8(
        &EXTD_SF_QR,
        n_vec_bytes + ((qlen_ + 1) * 16).max(1),
        0,
    ));
    let mut h = if approx_max {
        crate::NoDropVec::new(take_i32(&EXTD_H, 0, KSW_NEG_INF))
    } else {
        crate::NoDropVec::new(take_i32(&EXTD_H, n_vec_bytes.max(1), KSW_NEG_INF))
    };
    let n_trace_rows = if with_cigar { qlen + tlen - 1 } else { 0 };
    let mut p = take_traceback_scratch(&EXTD_P, n_trace_rows * n_col_ * 16);
    let mut off = take_traceback_scratch(&EXTD_OFF, n_trace_rows);
    let mut off_end = take_traceback_scratch(&EXTD_OFF_END, n_trace_rows);
    let mut written_rows = 0;
    for t in 0..qlen {
        sf_qr[qr_off + t] = query[qlen - 1 - t];
    }
    sf_qr[..tlen].copy_from_slice(&target[..tlen]);

    let sc_mch = mat[0] as u8;
    let sc_mis = mat[1] as u8;
    let sc_n = if mat[m * m - 1] == 0 {
        (-e2_i32) as i8 as u8
    } else {
        mat[m * m - 1] as u8
    };
    let wildcard = (m - 1) as u8;
    #[cfg(not(target_arch = "x86_64"))]
    let sc_mch_v = s2n_lite::_mm_set1_epi8(sc_mch as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let sc_mis_v = s2n_lite::_mm_set1_epi8(sc_mis as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let sc_n_v = s2n_lite::_mm_set1_epi8(sc_n as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let wildcard_v = s2n_lite::_mm_set1_epi8(wildcard as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let zero_v = s2n_lite::_mm_setzero_si128();
    #[cfg(not(target_arch = "x86_64"))]
    let q_v = s2n_lite::_mm_set1_epi8(q_byte as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let q2_v = s2n_lite::_mm_set1_epi8(q2_byte as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let qe_v = s2n_lite::_mm_set1_epi8(qe_byte as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let qe2_v = s2n_lite::_mm_set1_epi8(qe2_byte as i32);
    #[cfg(not(target_arch = "x86_64"))]
    let flag1_v = s2n_lite::_mm_set1_epi8(1);
    #[cfg(not(target_arch = "x86_64"))]
    let flag2_v = s2n_lite::_mm_set1_epi8(2);
    #[cfg(not(target_arch = "x86_64"))]
    let flag3_v = s2n_lite::_mm_set1_epi8(3);
    #[cfg(not(target_arch = "x86_64"))]
    let flag4_v = s2n_lite::_mm_set1_epi8(4);
    #[cfg(not(target_arch = "x86_64"))]
    let flag8_v = s2n_lite::_mm_set1_epi8(0x08);
    #[cfg(not(target_arch = "x86_64"))]
    let flag16_v = s2n_lite::_mm_set1_epi8(0x10);
    #[cfg(not(target_arch = "x86_64"))]
    let flag32_v = s2n_lite::_mm_set1_epi8(0x20);
    #[cfg(not(target_arch = "x86_64"))]
    let flag64_v = s2n_lite::_mm_set1_epi8(0x40);
    #[cfg(target_arch = "x86_64")]
    let (
        sc_mch_v_n,
        sc_mis_v_n,
        sc_n_v_n,
        wildcard_v_n,
        zero_v_n,
        q_v_n,
        q2_v_n,
        qe_v_n,
        qe2_v_n,
        flag1_v_n,
        flag2_v_n,
        flag3_v_n,
        flag4_v_n,
        flag8_v_n,
        flag16_v_n,
        flag32_v_n,
        flag64_v_n,
    ) = unsafe {
        (
            std::arch::x86_64::_mm_set1_epi8(sc_mch as i8),
            std::arch::x86_64::_mm_set1_epi8(sc_mis as i8),
            std::arch::x86_64::_mm_set1_epi8(sc_n as i8),
            std::arch::x86_64::_mm_set1_epi8(wildcard as i8),
            std::arch::x86_64::_mm_setzero_si128(),
            std::arch::x86_64::_mm_set1_epi8(q_byte as i8),
            std::arch::x86_64::_mm_set1_epi8(q2_byte as i8),
            std::arch::x86_64::_mm_set1_epi8(qe_byte as i8),
            std::arch::x86_64::_mm_set1_epi8(qe2_byte as i8),
            std::arch::x86_64::_mm_set1_epi8(1),
            std::arch::x86_64::_mm_set1_epi8(2),
            std::arch::x86_64::_mm_set1_epi8(3),
            std::arch::x86_64::_mm_set1_epi8(4),
            std::arch::x86_64::_mm_set1_epi8(0x08),
            std::arch::x86_64::_mm_set1_epi8(0x10),
            std::arch::x86_64::_mm_set1_epi8(0x20),
            std::arch::x86_64::_mm_set1_epi8(0x40),
        )
    };
    let mut h0 = 0i32;
    let mut last_h0_t = 0i32;
    let mut last_max_h = 0i32;
    let mut last_st = -1i32;
    let mut last_en = -1i32;
    let wl = w;
    let wr = w;
    #[cfg(target_arch = "x86_64")]
    let u_ptr = u.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let v_ptr = v.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let x_ptr = x.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let y_ptr = y.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let x2_ptr = x2.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let y2_ptr = y2.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let s_ptr = s.as_mut_ptr();
    #[cfg(target_arch = "x86_64")]
    let sf_qr_ptr = sf_qr.as_ptr();
    #[cfg(target_arch = "x86_64")]
    let p_ptr = p.as_mut_ptr().cast::<u8>();

    for r in 0..(qlen + tlen - 1) {
        let r_i32 = r as i32;
        let mut st = 0i32;
        let mut en = tlen as i32 - 1;
        if st < r_i32 - qlen as i32 + 1 {
            st = r_i32 - qlen as i32 + 1;
        }
        if en > r_i32 {
            en = r_i32;
        }
        if st < (r_i32 - wr + 1) >> 1 {
            st = (r_i32 - wr + 1) >> 1;
        }
        if en > (r_i32 + wl) >> 1 {
            en = (r_i32 + wl) >> 1;
        }
        if st > en {
            ez.zdropped = 1;
            break;
        }
        let st0 = st;
        let en0 = en;
        st = st / 16 * 16;
        en = (en + 16) / 16 * 16 - 1;
        // isize: with qr_off + qlen near 2^31 an i32 sum would wrap (C uses pointer arithmetic).
        let qrr_base = qr_off as isize + qlen as isize - 1 - r_i32 as isize;

        let (x1, x21, v1) = if st > 0 {
            if st - 1 >= last_st && st - 1 <= last_en {
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    (
                        *x_ptr.add((st - 1) as usize),
                        *x2_ptr.add((st - 1) as usize),
                        *v_ptr.add((st - 1) as usize),
                    )
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    (
                        x[(st - 1) as usize],
                        x2[(st - 1) as usize],
                        v[(st - 1) as usize],
                    )
                }
            } else {
                (neg_qe, neg_qe2, neg_qe)
            }
        } else {
            let boundary = if r == 0 {
                neg_qe
            } else if r_i32 < long_thres {
                (-e_i32) as i8 as u8
            } else if r_i32 == long_thres {
                long_diff as i8 as u8
            } else {
                (-e2_i32) as i8 as u8
            };
            (neg_qe, neg_qe2, boundary)
        };
        if en >= r_i32 {
            let boundary = if r == 0 {
                neg_qe
            } else if r_i32 < long_thres {
                (-e_i32) as i8 as u8
            } else if r_i32 == long_thres {
                long_diff as i8 as u8
            } else {
                (-e2_i32) as i8 as u8
            };
            #[cfg(target_arch = "x86_64")]
            unsafe {
                *y_ptr.add(r) = neg_qe;
                *y2_ptr.add(r) = neg_qe2;
                *u_ptr.add(r) = boundary;
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                y[r] = neg_qe;
                y2[r] = neg_qe2;
                u[r] = boundary;
            }
        }

        if (flag & KSW_EZ_GENERIC_SC) == 0 {
            let mut score_t = st0;
            while score_t <= en0 {
                let t_usize = score_t as usize;
                let q_usize = (qrr_base + score_t as isize) as usize;
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    let sq = loadu128_u8_ptr(sf_qr_ptr, t_usize);
                    let stq = loadu128_u8_ptr(sf_qr_ptr, q_usize);
                    let eq = std::arch::x86_64::_mm_cmpeq_epi8(sq, stq);
                    let sq_wild = std::arch::x86_64::_mm_cmpeq_epi8(sq, wildcard_v_n);
                    let st_wild = std::arch::x86_64::_mm_cmpeq_epi8(stq, wildcard_v_n);
                    let wild = std::arch::x86_64::_mm_or_si128(sq_wild, st_wild);
                    let mut score = blendv_epi8_native::<SSE41>(sc_mis_v_n, sc_mch_v_n, eq);
                    score = blendv_epi8_native::<SSE41>(score, sc_n_v_n, wild);
                    storeu128_u8_ptr(s_ptr, t_usize, score);
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let sq = unsafe { load16_at(&sf_qr, t_usize) };
                    let stq = unsafe { load16_at(&sf_qr, q_usize) };
                    let eq = s2n_lite::_mm_cmpeq_epi8(sq, stq);
                    let sq_wild = s2n_lite::_mm_cmpeq_epi8(sq, wildcard_v);
                    let st_wild = s2n_lite::_mm_cmpeq_epi8(stq, wildcard_v);
                    let wild = s2n_lite::_mm_or_si128(sq_wild, st_wild);
                    let mut score = s2n_lite::_mm_blendv_epi8(sc_mis_v, sc_mch_v, eq);
                    score = s2n_lite::_mm_blendv_epi8(score, sc_n_v, wild);
                    unsafe { store16_at(&mut s, t_usize, score) };
                }
                score_t += 16;
            }
        } else {
            for t in st0..=en0 {
                let q_base = (qrr_base + t as isize) as usize;
                s[t as usize] = mat[sf_qr[t as usize] as usize * m + sf_qr[q_base] as usize] as u8;
            }
        }

        let st_block = st / 16;
        let en_block = en / 16;
        debug_assert!(en_block - st_block + 1 <= n_col_ as i32);
        if with_cigar {
            off[r].write(st);
            off_end[r].write(en);
            written_rows = r + 1;
        }
        #[cfg(target_arch = "x86_64")]
        let mut p_row_idx = r * n_col_ * 16;
        #[cfg(target_arch = "x86_64")]
        let mut x1_v = unsafe { std::arch::x86_64::_mm_cvtsi32_si128(x1 as i32) };
        #[cfg(target_arch = "x86_64")]
        let mut x21_v = unsafe { std::arch::x86_64::_mm_cvtsi32_si128(x21 as i32) };
        #[cfg(target_arch = "x86_64")]
        let mut v1_v = unsafe { std::arch::x86_64::_mm_cvtsi32_si128(v1 as i32) };
        #[cfg(not(target_arch = "x86_64"))]
        let mut x1_lane = { let mut a = [0u8; 16]; a[15] = x1; a };
        #[cfg(not(target_arch = "x86_64"))]
        let mut x21_lane = { let mut a = [0u8; 16]; a[15] = x21; a };
        #[cfg(not(target_arch = "x86_64"))]
        let mut v1_lane = { let mut a = [0u8; 16]; a[15] = v1; a };
        for block in st_block..=en_block {
            let base = block as usize * 16;
            #[cfg(target_arch = "x86_64")]
            unsafe {
                let old_x = loadu128_u8_ptr(x_ptr, base);
                let old_y = loadu128_u8_ptr(y_ptr, base);
                let old_x2 = loadu128_u8_ptr(x2_ptr, base);
                let old_y2 = loadu128_u8_ptr(y2_ptr, base);
                let old_u = loadu128_u8_ptr(u_ptr, base);
                let old_v = loadu128_u8_ptr(v_ptr, base);
                let s_block = loadu128_u8_ptr(s_ptr, base);
                let next_x1_v = std::arch::x86_64::_mm_srli_si128::<15>(old_x);
                let xt1 = std::arch::x86_64::_mm_or_si128(
                    std::arch::x86_64::_mm_slli_si128::<1>(old_x),
                    x1_v,
                );
                x1_v = next_x1_v;
                let next_x21_v = std::arch::x86_64::_mm_srli_si128::<15>(old_x2);
                let x2t1 = std::arch::x86_64::_mm_or_si128(
                    std::arch::x86_64::_mm_slli_si128::<1>(old_x2),
                    x21_v,
                );
                x21_v = next_x21_v;
                let next_v1_v = std::arch::x86_64::_mm_srli_si128::<15>(old_v);
                let vt1 = std::arch::x86_64::_mm_or_si128(
                    std::arch::x86_64::_mm_slli_si128::<1>(old_v),
                    v1_v,
                );
                v1_v = next_v1_v;
                let ut = old_u;
                let mut z = s_block;
                let mut a = std::arch::x86_64::_mm_add_epi8(xt1, vt1);
                let mut b = std::arch::x86_64::_mm_add_epi8(old_y, ut);
                let mut a2 = std::arch::x86_64::_mm_add_epi8(x2t1, vt1);
                let mut b2 = std::arch::x86_64::_mm_add_epi8(old_y2, ut);
                let mut d = zero_v_n;
                if !with_cigar {
                    z = max_epi8_native::<SSE41>(z, a);
                    z = max_epi8_native::<SSE41>(z, b);
                    z = max_epi8_native::<SSE41>(z, a2);
                    z = max_epi8_native::<SSE41>(z, b2);
                } else if (flag & KSW_EZ_RIGHT) == 0 {
                    d = std::arch::x86_64::_mm_and_si128(
                        std::arch::x86_64::_mm_cmpgt_epi8(a, z),
                        flag1_v_n,
                    );
                    z = max_epi8_native::<SSE41>(z, a);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(b, z);
                    d = blendv_epi8_native::<SSE41>(d, flag2_v_n, tmp);
                    z = max_epi8_native::<SSE41>(z, b);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(a2, z);
                    d = blendv_epi8_native::<SSE41>(d, flag3_v_n, tmp);
                    z = max_epi8_native::<SSE41>(z, a2);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(b2, z);
                    d = blendv_epi8_native::<SSE41>(d, flag4_v_n, tmp);
                    z = max_epi8_native::<SSE41>(z, b2);
                } else {
                    d = std::arch::x86_64::_mm_andnot_si128(
                        std::arch::x86_64::_mm_cmpgt_epi8(z, a),
                        flag1_v_n,
                    );
                    z = max_epi8_native::<SSE41>(z, a);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(z, b);
                    d = blendv_epi8_native::<SSE41>(flag2_v_n, d, tmp);
                    z = max_epi8_native::<SSE41>(z, b);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(z, a2);
                    d = blendv_epi8_native::<SSE41>(flag3_v_n, d, tmp);
                    z = max_epi8_native::<SSE41>(z, a2);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(z, b2);
                    d = blendv_epi8_native::<SSE41>(flag4_v_n, d, tmp);
                    z = max_epi8_native::<SSE41>(z, b2);
                }
                z = min_epi8_native::<SSE41>(z, sc_mch_v_n);
                storeu128_u8_ptr(u_ptr, base, std::arch::x86_64::_mm_sub_epi8(z, vt1));
                storeu128_u8_ptr(v_ptr, base, std::arch::x86_64::_mm_sub_epi8(z, ut));
                let z_gap = std::arch::x86_64::_mm_sub_epi8(z, q_v_n);
                let z_gap2 = std::arch::x86_64::_mm_sub_epi8(z, q2_v_n);
                a = std::arch::x86_64::_mm_sub_epi8(a, z_gap);
                b = std::arch::x86_64::_mm_sub_epi8(b, z_gap);
                a2 = std::arch::x86_64::_mm_sub_epi8(a2, z_gap2);
                b2 = std::arch::x86_64::_mm_sub_epi8(b2, z_gap2);
                if !with_cigar {
                    storeu128_u8_ptr(
                        x_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(max_epi8_native::<SSE41>(a, zero_v_n), qe_v_n),
                    );
                    storeu128_u8_ptr(
                        y_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(max_epi8_native::<SSE41>(b, zero_v_n), qe_v_n),
                    );
                    storeu128_u8_ptr(
                        x2_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(max_epi8_native::<SSE41>(a2, zero_v_n), qe2_v_n),
                    );
                    storeu128_u8_ptr(
                        y2_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(max_epi8_native::<SSE41>(b2, zero_v_n), qe2_v_n),
                    );
                } else if (flag & KSW_EZ_RIGHT) == 0 {
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(a, zero_v_n);
                    storeu128_u8_ptr(
                        x_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_and_si128(tmp, a),
                            qe_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_and_si128(tmp, flag8_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(b, zero_v_n);
                    storeu128_u8_ptr(
                        y_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_and_si128(tmp, b),
                            qe_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_and_si128(tmp, flag16_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(a2, zero_v_n);
                    storeu128_u8_ptr(
                        x2_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_and_si128(tmp, a2),
                            qe2_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_and_si128(tmp, flag32_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(b2, zero_v_n);
                    storeu128_u8_ptr(
                        y2_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_and_si128(tmp, b2),
                            qe2_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_and_si128(tmp, flag64_v_n),
                    );
                    storeu128_u8_ptr(p_ptr, p_row_idx, d);
                } else {
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(zero_v_n, a);
                    storeu128_u8_ptr(
                        x_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_andnot_si128(tmp, a),
                            qe_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_andnot_si128(tmp, flag8_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(zero_v_n, b);
                    storeu128_u8_ptr(
                        y_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_andnot_si128(tmp, b),
                            qe_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_andnot_si128(tmp, flag16_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(zero_v_n, a2);
                    storeu128_u8_ptr(
                        x2_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_andnot_si128(tmp, a2),
                            qe2_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_andnot_si128(tmp, flag32_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(zero_v_n, b2);
                    storeu128_u8_ptr(
                        y2_ptr,
                        base,
                        std::arch::x86_64::_mm_sub_epi8(
                            std::arch::x86_64::_mm_andnot_si128(tmp, b2),
                            qe2_v_n,
                        ),
                    );
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_andnot_si128(tmp, flag64_v_n),
                    );
                    storeu128_u8_ptr(p_ptr, p_row_idx, d);
                }
                p_row_idx += 16;
                continue;
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                let old_x = unsafe { load16_at(&x, base) };
                let old_y = unsafe { load16_at(&y, base) };
                let old_x2 = unsafe { load16_at(&x2, base) };
                let old_y2 = unsafe { load16_at(&y2, base) };
                let old_u = unsafe { load16_at(&u, base) };
                let old_v = unsafe { load16_at(&v, base) };
                let s_block = unsafe { load16_at(&s, base) };
                let xt1 = s2n_lite::alignr15(old_x, x1_lane);
                let x2t1 = s2n_lite::alignr15(old_x2, x21_lane);
                let vt1 = s2n_lite::alignr15(old_v, v1_lane);
                let ut = old_u;
                let mut z = s_block;
                let mut a = s2n_lite::_mm_add_epi8(xt1, vt1);
                let mut b = s2n_lite::_mm_add_epi8(old_y, ut);
                let mut a2 = s2n_lite::_mm_add_epi8(x2t1, vt1);
                let mut b2 = s2n_lite::_mm_add_epi8(old_y2, ut);
                let mut d = zero_v;
                if !with_cigar {
                    z = s2n_lite::_mm_max_epi8(z, a);
                    z = s2n_lite::_mm_max_epi8(z, b);
                    z = s2n_lite::_mm_max_epi8(z, a2);
                    z = s2n_lite::_mm_max_epi8(z, b2);
                } else if (flag & KSW_EZ_RIGHT) == 0 {
                    d = s2n_lite::_mm_and_si128(s2n_lite::_mm_cmpgt_epi8(a, z), flag1_v);
                    z = s2n_lite::_mm_max_epi8(z, a);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(b, z);
                    d = s2n_lite::_mm_blendv_epi8(d, flag2_v, tmp);
                    z = s2n_lite::_mm_max_epi8(z, b);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(a2, z);
                    d = s2n_lite::_mm_blendv_epi8(d, flag3_v, tmp);
                    z = s2n_lite::_mm_max_epi8(z, a2);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(b2, z);
                    d = s2n_lite::_mm_blendv_epi8(d, flag4_v, tmp);
                    z = s2n_lite::_mm_max_epi8(z, b2);
                } else {
                    d = s2n_lite::_mm_andnot_si128(s2n_lite::_mm_cmpgt_epi8(z, a), flag1_v);
                    z = s2n_lite::_mm_max_epi8(z, a);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(z, b);
                    d = s2n_lite::_mm_blendv_epi8(flag2_v, d, tmp);
                    z = s2n_lite::_mm_max_epi8(z, b);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(z, a2);
                    d = s2n_lite::_mm_blendv_epi8(flag3_v, d, tmp);
                    z = s2n_lite::_mm_max_epi8(z, a2);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(z, b2);
                    d = s2n_lite::_mm_blendv_epi8(flag4_v, d, tmp);
                    z = s2n_lite::_mm_max_epi8(z, b2);
                }
                z = s2n_lite::_mm_min_epi8(z, sc_mch_v);
                unsafe { store16_at(&mut u, base, s2n_lite::_mm_sub_epi8(z, vt1)) };
                unsafe { store16_at(&mut v, base, s2n_lite::_mm_sub_epi8(z, ut)) };
                let z_gap = s2n_lite::_mm_sub_epi8(z, q_v);
                let z_gap2 = s2n_lite::_mm_sub_epi8(z, q2_v);
                a = s2n_lite::_mm_sub_epi8(a, z_gap);
                b = s2n_lite::_mm_sub_epi8(b, z_gap);
                a2 = s2n_lite::_mm_sub_epi8(a2, z_gap2);
                b2 = s2n_lite::_mm_sub_epi8(b2, z_gap2);
                if !with_cigar {
                    unsafe {
                        store16_at(
                            &mut x,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_max_epi8(a, zero_v), qe_v),
                        );
                        store16_at(
                            &mut y,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_max_epi8(b, zero_v), qe_v),
                        );
                        store16_at(
                            &mut x2,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_max_epi8(a2, zero_v), qe2_v),
                        );
                        store16_at(
                            &mut y2,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_max_epi8(b2, zero_v), qe2_v),
                        );
                    }
                    let _ = d;
                } else if (flag & KSW_EZ_RIGHT) == 0 {
                    let tmp = s2n_lite::_mm_cmpgt_epi8(a, zero_v);
                    unsafe {
                        store16_at(
                            &mut x,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_and_si128(tmp, a), qe_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_and_si128(tmp, flag8_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(b, zero_v);
                    unsafe {
                        store16_at(
                            &mut y,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_and_si128(tmp, b), qe_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_and_si128(tmp, flag16_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(a2, zero_v);
                    unsafe {
                        store16_at(
                            &mut x2,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_and_si128(tmp, a2), qe2_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_and_si128(tmp, flag32_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(b2, zero_v);
                    unsafe {
                        store16_at(
                            &mut y2,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_and_si128(tmp, b2), qe2_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_and_si128(tmp, flag64_v));
                    let p_idx = (r * n_col_ + block as usize - st_block as usize) * 16;
                    for (dst, byte) in p[p_idx..p_idx + 16].iter_mut().zip(d) {
                        dst.write(byte);
                    }
                } else {
                    let tmp = s2n_lite::_mm_cmpgt_epi8(zero_v, a);
                    unsafe {
                        store16_at(
                            &mut x,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_andnot_si128(tmp, a), qe_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_andnot_si128(tmp, flag8_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(zero_v, b);
                    unsafe {
                        store16_at(
                            &mut y,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_andnot_si128(tmp, b), qe_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_andnot_si128(tmp, flag16_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(zero_v, a2);
                    unsafe {
                        store16_at(
                            &mut x2,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_andnot_si128(tmp, a2), qe2_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_andnot_si128(tmp, flag32_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(zero_v, b2);
                    unsafe {
                        store16_at(
                            &mut y2,
                            base,
                            s2n_lite::_mm_sub_epi8(s2n_lite::_mm_andnot_si128(tmp, b2), qe2_v),
                        )
                    };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_andnot_si128(tmp, flag64_v));
                    let p_idx = (r * n_col_ + block as usize - st_block as usize) * 16;
                    for (dst, byte) in p[p_idx..p_idx + 16].iter_mut().zip(d) {
                        dst.write(byte);
                    }
                }
                x1_lane = old_x;
                x21_lane = old_x2;
                v1_lane = old_v;
                continue;
            }
        }

        if !approx_max {
            let mut max_h_mut;
            let mut max_t_mut;
            let h_ptr = h.as_mut_ptr();
            let u_ptr = u.as_ptr();
            let v_ptr = v.as_ptr();
            if r > 0 {
                if en0 > 0 {
                    unsafe {
                        *h_ptr.add(en0 as usize) =
                            *h_ptr.add((en0 - 1) as usize) + *u_ptr.add(en0 as usize) as i8 as i32;
                    }
                } else {
                    unsafe {
                        *h_ptr.add(en0 as usize) += *v_ptr.add(en0 as usize) as i8 as i32;
                    }
                }
                max_h_mut = unsafe { *h_ptr.add(en0 as usize) };
                max_t_mut = en0;
                let en1 = st0 + (en0 - st0) / 4 * 4;
                #[cfg(target_arch = "x86_64")]
                let mut max_h_v = unsafe { std::arch::x86_64::_mm_set1_epi32(max_h_mut) };
                #[cfg(target_arch = "x86_64")]
                let mut max_t_v = unsafe { std::arch::x86_64::_mm_set1_epi32(max_t_mut) };
                #[cfg(target_arch = "x86_64")]
                let mut t_v = unsafe { std::arch::x86_64::_mm_set1_epi32(st0) };
                #[cfg(target_arch = "x86_64")]
                let t4_v = unsafe { std::arch::x86_64::_mm_set1_epi32(4) };
                #[cfg(not(target_arch = "x86_64"))]
                let mut max_h_v = s2n_lite::_mm_set1_epi32(max_h_mut);
                #[cfg(not(target_arch = "x86_64"))]
                let mut max_t_v = s2n_lite::_mm_set1_epi32(max_t_mut);
                let mut t = st0;
                while t < en1 {
                    let base = t as usize;
                    #[cfg(target_arch = "x86_64")]
                    unsafe {
                        let mut h_v = loadu128_i32_ptr(h_ptr, base);
                        let v_v = i8x4_to_i32x4_ptr::<SSE41>(v_ptr, base);
                        h_v = std::arch::x86_64::_mm_add_epi32(h_v, v_v);
                        storeu128_i32_ptr(h_ptr, base, h_v);
                        let gt = std::arch::x86_64::_mm_cmpgt_epi32(h_v, max_h_v);
                        max_h_v = max_epi32_native::<SSE41>(max_h_v, h_v);
                        max_t_v = blendv_epi8_native::<SSE41>(max_t_v, t_v, gt);
                        t_v = std::arch::x86_64::_mm_add_epi32(t_v, t4_v);
                    }
                    #[cfg(target_arch = "aarch64")]
                    unsafe {
                        use core::arch::aarch64::*;
                        let hp = h_ptr.add(base);
                        let w = std::ptr::read_unaligned(v_ptr.add(base).cast::<u32>());
                        let v8x8 = vcreate_s8(w as u64);
                        let v_v = vmovl_s16(vget_low_s16(vmovl_s8(v8x8)));
                        let h_v = vaddq_s32(vld1q_s32(hp), v_v);
                        vst1q_s32(hp, h_v);
                        let mh: int32x4_t = std::mem::transmute(max_h_v);
                        let mt: int32x4_t = std::mem::transmute(max_t_v);
                        let gt = vcgtq_s32(h_v, mh);
                        max_h_v = std::mem::transmute(vmaxq_s32(mh, h_v));
                        max_t_v = std::mem::transmute(vbslq_s32(gt, vdupq_n_s32(t), mt));
                    }
                    #[cfg(all(not(target_arch = "x86_64"), not(target_arch = "aarch64")))]
                    {
                        let mut h_v = unsafe { load_i32x4_at(&h, base) };
                        let v_v = s2n_lite::_mm_setr_epi32(
                            unsafe { *v_ptr.add(base) } as i8 as i32,
                            unsafe { *v_ptr.add(base + 1) } as i8 as i32,
                            unsafe { *v_ptr.add(base + 2) } as i8 as i32,
                            unsafe { *v_ptr.add(base + 3) } as i8 as i32,
                        );
                        h_v = s2n_lite::_mm_add_epi32(h_v, v_v);
                        unsafe { store_i32x4_at(&mut h, base, h_v) };
                        let t_v = s2n_lite::_mm_set1_epi32(t);
                        let gt = s2n_lite::_mm_cmpgt_epi32(h_v, max_h_v);
                        max_h_v = s2n_lite::_mm_blendv_epi8(max_h_v, h_v, gt);
                        max_t_v = s2n_lite::_mm_blendv_epi8(max_t_v, t_v, gt);
                    }
                    t += 4;
                }
                #[cfg(target_arch = "x86_64")]
                let (hh, tt) = unsafe {
                    let mut hh = [0i32; 4];
                    let mut tt = [0i32; 4];
                    std::arch::x86_64::_mm_storeu_si128(hh.as_mut_ptr().cast(), max_h_v);
                    std::arch::x86_64::_mm_storeu_si128(tt.as_mut_ptr().cast(), max_t_v);
                    (hh, tt)
                };
                #[cfg(not(target_arch = "x86_64"))]
                let hh = unsafe { i32x4_to_array(max_h_v) };
                #[cfg(not(target_arch = "x86_64"))]
                let tt = unsafe { i32x4_to_array(max_t_v) };
                for lane in 0..4 {
                    if max_h_mut < hh[lane] {
                        max_h_mut = hh[lane];
                        max_t_mut = tt[lane] + lane as i32;
                    }
                }
                while t < en0 {
                    let k = t as usize;
                    let hk = unsafe {
                        let hp = h_ptr.add(k);
                        *hp += *v_ptr.add(k) as i8 as i32;
                        *hp
                    };
                    if hk > max_h_mut {
                        max_h_mut = hk;
                        max_t_mut = t;
                    }
                    t += 1;
                }
            } else {
                unsafe {
                    *h_ptr = *v_ptr as i8 as i32 - qe;
                    max_h_mut = *h_ptr;
                }
                max_t_mut = 0;
            }
            let h_en0 = unsafe { *h_ptr.add(en0 as usize) };
            if en0 == tlen as i32 - 1 && h_en0 > ez.mte {
                ez.mte = h_en0;
                ez.mte_q = r_i32 - en0;
            }
            let h_st0 = unsafe { *h_ptr.add(st0 as usize) };
            if r_i32 - st0 == qlen as i32 - 1 && h_st0 > ez.mqe {
                ez.mqe = h_st0;
                ez.mqe_t = st0;
            }
            if ksw_apply_zdrop(ez, 1, max_h_mut, r_i32, max_t_mut, zdrop, e2) != 0 {
                break;
            }
            if r == qlen + tlen - 2 && en0 == tlen as i32 - 1 {
                ez.score = unsafe { *h_ptr.add(tlen - 1) };
            }
            if (flag & KSW_EZ_EXTZ_ONLY) != 0 {
                let r_h = last_max_h.max(max_h_mut);
                let rq = qlen as i32 - (r_i32 - st0);
                let rt = tlen as i32 - en0;
                let rm = if rq >= tlen as i32 - st0 {
                    tlen as i32 - st0
                } else if rt >= qlen as i32 - (r_i32 - en0) {
                    qlen as i32 - (r_i32 - en0)
                } else {
                    tlen as i32 + qlen as i32 - 1 - r_i32
                };
                // Intentional divergence: a signed i64 comparison. In C the
                // left side is `int` (may overflow, UB) and is compared with
                // the `uint32_t max:31` bitfield; widening avoids the overflow
                // and the comparison stays signed even when the left side is
                // negative.
                if i64::from(r_h) + i64::from(rm) * i64::from(max_sc) + i64::from(end_bonus)
                    < i64::from(ez.max)
                {
                    break;
                }
            }
            last_max_h = max_h_mut;
        } else {
            if r > 0 {
                if last_h0_t >= st0 && last_h0_t <= en0 && last_h0_t + 1 >= st0 && last_h0_t < en0 {
                    #[cfg(target_arch = "x86_64")]
                    let (d0, d1) = unsafe {
                        (
                            *v_ptr.add(last_h0_t as usize) as i8 as i32,
                            *u_ptr.add((last_h0_t + 1) as usize) as i8 as i32,
                        )
                    };
                    #[cfg(not(target_arch = "x86_64"))]
                    let (d0, d1) = (
                        v[last_h0_t as usize] as i8 as i32,
                        u[(last_h0_t + 1) as usize] as i8 as i32,
                    );
                    if d0 > d1 {
                        h0 += d0;
                    } else {
                        h0 += d1;
                        last_h0_t += 1;
                    }
                } else if last_h0_t >= st0 && last_h0_t <= en0 {
                    #[cfg(target_arch = "x86_64")]
                    unsafe {
                        h0 += *v_ptr.add(last_h0_t as usize) as i8 as i32;
                    }
                    #[cfg(not(target_arch = "x86_64"))]
                    {
                        h0 += v[last_h0_t as usize] as i8 as i32;
                    }
                } else {
                    last_h0_t += 1;
                    #[cfg(target_arch = "x86_64")]
                    unsafe {
                        h0 += *u_ptr.add(last_h0_t as usize) as i8 as i32;
                    }
                    #[cfg(not(target_arch = "x86_64"))]
                    {
                        h0 += u[last_h0_t as usize] as i8 as i32;
                    }
                }
            } else {
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    h0 = *v_ptr as i8 as i32 - qe;
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    h0 = v[0] as i8 as i32 - qe;
                }
                last_h0_t = 0;
            }
            if (flag & KSW_EZ_APPROX_DROP) != 0
                && ksw_apply_zdrop(ez, 1, h0, r_i32, last_h0_t, zdrop, e2) != 0
            {
                break;
            }
            if r == qlen + tlen - 2 && en0 == tlen as i32 - 1 {
                ez.score = h0;
            }
        }
        last_st = st;
        last_en = en;
    }

    if with_cigar {
        let rev_cigar = ((flag & KSW_EZ_REV_CIGAR) != 0) as i32;
        let endpoint = if ez.zdropped == 0 && (flag & KSW_EZ_EXTZ_ONLY) == 0 {
            Some((tlen as i32 - 1, qlen as i32 - 1))
        } else if (flag & KSW_EZ_EXTZ_ONLY) != 0
            && i64::from(ez.mqe) + i64::from(end_bonus) > i64::from(ez.max)
        {
            ez.reach_end = 1;
            Some((ez.mqe_t, qlen as i32 - 1))
        } else if ez.max_t >= 0 && ez.max_q >= 0 {
            Some((ez.max_t, ez.max_q))
        } else {
            None
        };
        if let Some((i, j)) = endpoint {
            // The DP filled every direction in each completed row's offset range.
            unsafe {
                ksw_backtrack_trace(
                    km,
                    rev_cigar,
                    &p,
                    &off[..written_rows],
                    &off_end[..written_rows],
                    (n_col_ * 16) as i32,
                    i,
                    j,
                    ez,
                );
            }
        }
    }
    put_u8(&EXTD_U, u.into_inner());
    put_u8(&EXTD_V, v.into_inner());
    put_u8(&EXTD_X, x.into_inner());
    put_u8(&EXTD_Y, y.into_inner());
    put_u8(&EXTD_X2, x2.into_inner());
    put_u8(&EXTD_Y2, y2.into_inner());
    put_u8(&EXTD_S, s.into_inner());
    put_u8(&EXTD_SF_QR, sf_qr.into_inner());
    put_i32(&EXTD_H, h.into_inner());
    put_traceback_scratch(&EXTD_P, p);
    put_traceback_scratch(&EXTD_OFF, off);
    put_traceback_scratch(&EXTD_OFF_END, off_end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ksw2::{
        KSW_CIGAR_DEL, KSW_EZ_APPROX_MAX, KSW_EZ_GENERIC_SC, KSW_EZ_SCORE_ONLY, KSW_NEG_INF,
    };

    #[test]
    fn i32x4_helpers_use_little_endian_lane_layout() {
        let lanes = [1, -2, i32::MAX, 0x0102_0304];
        let mut buf = [0i32; 6];
        buf[1..5].copy_from_slice(&lanes);
        let v = unsafe { load_i32x4_at(&buf, 1) };
        assert_eq!(
            v,
            crate::s2n_lite::_mm_setr_epi32(1, -2, i32::MAX, 0x0102_0304)
        );
        assert_eq!(unsafe { i32x4_to_array(v) }, lanes);
        let mut out = [7i32; 6];
        unsafe { store_i32x4_at(&mut out, 2, v) };
        assert_eq!(out, [7, 7, 1, -2, i32::MAX, 0x0102_0304]);
    }

    /// UPSTREAM_BUGS A4: `H[0]` must use `q+e` after the gap pairs are swapped.
    #[test]
    fn extd_gap_pair_order_does_not_change_result() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0u8, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3];
        let mut target = query.to_vec();
        target.splice(10..10, [3u8; 8]);
        let run = |q: i8, e: i8, q2: i8, e2: i8, tgt: &[u8], flag: i32| {
            let mut ez = ksw_extz_t::default();
            ksw_extd2_sse(
                (),
                query.len() as i32,
                &query,
                tgt.len() as i32,
                tgt,
                5,
                &mat,
                q,
                e,
                q2,
                e2,
                -1,
                100,
                -1,
                flag,
                &mut ez,
            );
            ez
        };
        for flag in [0, KSW_EZ_APPROX_MAX, KSW_EZ_SCORE_ONLY] {
            // identical sequences: the score is exactly 2 * len for any gap costs
            let ez = run(23, 1, 12, 2, &query, flag);
            assert_eq!(ez.score, 40, "flag {flag}");
            assert_eq!(ez, run(12, 2, 23, 1, &query, flag), "flag {flag}");
            let a = run(23, 1, 12, 2, &target, flag);
            let b = run(12, 2, 23, 1, &target, flag);
            assert_eq!(a, b, "flag {flag}");
        }
    }

    #[test]
    fn extd_uses_second_affine_gap_for_long_deletion() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0; 20];
        let target = [
            0, 0, 0, 0, 0, 0, 0, 0, 3, 3, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let mut ez = ksw_extz_t::default();
        ksw_extd2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            1,
            4,
            7,
            1,
            50,
            100,
            -1,
            0,
            &mut ez,
        );
        assert_eq!(ez.score, 25);
        assert!(ez
            .cigar
            .iter()
            .take(ez.n_cigar as usize)
            .any(|op| (*op & 0xf) == KSW_CIGAR_DEL && (*op >> 4) >= 8));
    }

    #[test]
    fn extd_non_generic_scoring_treats_last_symbol_as_wildcard() {
        let mat = [
            2, -4, -4, -4, 0, -4, 2, -4, -4, 0, -4, -4, 2, -4, 0, -4, -4, -4, 2, 0, 0, 0, 0, 0, 0,
        ];
        let query = [0, 4, 0];
        let target = [0, 4, 0];
        let mut ez = ksw_extz_t::default();
        ksw_extd2_sse(
            (),
            3,
            &query,
            3,
            &target,
            5,
            &mat,
            5,
            3,
            8,
            1,
            20,
            100,
            -1,
            KSW_EZ_SCORE_ONLY,
            &mut ez,
        );
        assert_eq!(ez.score, 3);

        ksw_extd2_sse(
            (),
            3,
            &query,
            3,
            &target,
            5,
            &mat,
            5,
            3,
            8,
            1,
            20,
            100,
            -1,
            KSW_EZ_SCORE_ONLY | KSW_EZ_GENERIC_SC,
            &mut ez,
        );
        assert_eq!(ez.score, 4);
    }

    #[test]
    fn extd_generic_scoring_matches_original_across_simd_blocks() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [
            0, 1, 2, 3, 0, 1, 2, 3, 4, 4, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 4, 2, 3, 0, 1, 2, 3, 0, 1,
            2, 4, 4, 0, 1, 2, 3, 0, 1, 2, 3,
        ];
        let target = [
            0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 4, 4, 4, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 4,
            1, 2, 3, 0, 1, 2, 3, 0,
        ];
        let mut ez = ksw_extz_t::default();
        ksw_extd2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            4,
            2,
            9,
            1,
            -1,
            30,
            1,
            KSW_EZ_GENERIC_SC,
            &mut ez,
        );
        assert_eq!((ez.max, ez.max_q, ez.max_t), (34, 39, 35));
        assert_eq!(
            (ez.mqe, ez.mqe_t, ez.mte, ez.mte_q, ez.score),
            (34, 35, 29, 36, 28)
        );
        assert_eq!(
            &ez.cigar[..ez.n_cigar as usize],
            &[128, 33, 64, 17, 80, 17, 304, 18]
        );
    }

    #[test]
    fn extd_zdrop_keeps_score_unset_when_bottom_right_not_reached() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0, 0, 0, 0, 0, 0, 0, 0];
        let target = [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1];
        let mut ez = ksw_extz_t::default();
        ksw_extd2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            5,
            1,
            7,
            1,
            50,
            0,
            -1,
            KSW_EZ_SCORE_ONLY,
            &mut ez,
        );
        assert_eq!(ez.zdropped, 1);
        assert_eq!(ez.score, KSW_NEG_INF);
    }

    #[test]
    fn extd_approx_max_without_approx_drop_suppresses_zdrop() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0, 0, 0, 0, 0, 0, 0, 0];
        let target = [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1];
        let mut ez = ksw_extz_t::default();
        ksw_extd2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            5,
            1,
            7,
            1,
            50,
            0,
            -1,
            KSW_EZ_SCORE_ONLY | KSW_EZ_APPROX_MAX,
            &mut ez,
        );
        assert_eq!(ez.zdropped, 0);
        assert_ne!(ez.score, KSW_NEG_INF);
        assert_eq!(ez.max, 0);
    }

    #[test]
    fn extd_marks_zdrop_when_band_has_no_cells() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0, 0];
        let target = [0, 0, 0, 0];
        let mut ez = ksw_extz_t::default();
        ksw_extd2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            5,
            1,
            7,
            1,
            0,
            100,
            -1,
            KSW_EZ_SCORE_ONLY,
            &mut ez,
        );
        assert_eq!(ez.zdropped, 1);
        assert_eq!(ez.score, KSW_NEG_INF);
    }
    /// The SSE4.1 copy and the baseline (SSE2) copy of the kernel must agree
    /// exactly; runtime dispatch picks one of them.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn extd_sse41_and_baseline_paths_agree() {
        use crate::ksw2::{
            KSW_EZ_APPROX_DROP, KSW_EZ_APPROX_MAX, KSW_EZ_EXTZ_ONLY, KSW_EZ_GENERIC_SC,
            KSW_EZ_REV_CIGAR, KSW_EZ_RIGHT, KSW_EZ_SCORE_ONLY,
        };
        if !crate::cpu_features::has_sse41() {
            return;
        }
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: u32| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as u32
        };
        let mut mat = [0i8; 25];
        for i in 0..5 {
            for j in 0..5 {
                mat[i * 5 + j] = if i == 4 || j == 4 {
                    -1
                } else if i == j {
                    2
                } else {
                    -4
                };
            }
        }
        let flags = [
            0,
            KSW_EZ_SCORE_ONLY,
            KSW_EZ_RIGHT,
            KSW_EZ_GENERIC_SC,
            KSW_EZ_EXTZ_ONLY,
            KSW_EZ_APPROX_MAX,
            KSW_EZ_APPROX_MAX | KSW_EZ_APPROX_DROP,
            KSW_EZ_REV_CIGAR | KSW_EZ_EXTZ_ONLY,
        ];
        for iter in 0..400 {
            let qlen = 1 + next(300) as usize;
            let query: Vec<u8> = (0..qlen).map(|_| next(5) as u8).collect();
            let mut target = Vec::new();
            for &b in &query {
                match next(20) {
                    0 => {}
                    1 => {
                        target.push(b);
                        target.push(next(4) as u8);
                    }
                    2 => target.push(next(5) as u8),
                    _ => target.push(b),
                }
            }
            if target.is_empty() {
                target.push(0);
            }
            let flag = flags[iter % flags.len()];
            let w = if next(3) == 0 { -1 } else { next(100) as i32 };
            let zdrop = if next(2) == 0 { -1 } else { 20 + next(200) as i32 };
            let end_bonus = next(10) as i32;
            let (tlen, qlen) = (target.len() as i32, qlen as i32);
            let mut base = ksw_extz_t::default();
            let mut sse41 = ksw_extz_t::default();
            ksw_extd2_sse_impl::<false>(
                (), qlen, &query, tlen, &target, 5, &mat, 4, 2, 24, 1, w, zdrop, end_bonus, flag,
                &mut base,
            );
            // SAFETY: SSE4.1 support was checked above.
            unsafe {
                ksw_extd2_sse_sse41(
                    (), qlen, &query, tlen, &target, 5, &mat, 4, 2, 24, 1, w, zdrop, end_bonus, flag,
                    &mut sse41,
                )
            };
            assert_eq!(base, sse41, "iter {iter}, flag {flag:#x}, w {w}, zdrop {zdrop}");
        }
    }
}
