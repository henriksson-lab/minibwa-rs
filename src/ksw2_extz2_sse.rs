#![allow(unused_variables, unused_mut, dead_code, non_snake_case)]

use crate::ksw2::{
    ksw_apply_zdrop, ksw_backtrack_trace, ksw_extz_t, ksw_reset_extz, put_traceback_scratch,
    take_traceback_scratch, KSW_EZ_APPROX_DROP, KSW_EZ_APPROX_MAX, KSW_EZ_EXTZ_ONLY,
    KSW_EZ_GENERIC_SC, KSW_EZ_REV_CIGAR, KSW_EZ_RIGHT, KSW_EZ_SCORE_ONLY, KSW_NEG_INF,
};
use crate::s2n_lite;
use std::cell::RefCell;
use std::mem::MaybeUninit;
use std::thread::LocalKey;

thread_local! {
    static EXTZ_U: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_V: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_X: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_Y: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_S: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_QR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_SF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static EXTZ_H: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static EXTZ_P: RefCell<Vec<MaybeUninit<u8>>> = const { RefCell::new(Vec::new()) };
    static EXTZ_OFF: RefCell<Vec<MaybeUninit<i32>>> = const { RefCell::new(Vec::new()) };
    static EXTZ_OFF_END: RefCell<Vec<MaybeUninit<i32>>> = const { RefCell::new(Vec::new()) };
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
unsafe fn storeu128_u8(slice: &mut [u8], offset: usize, value: std::arch::x86_64::__m128i) {
    unsafe { std::arch::x86_64::_mm_storeu_si128(slice.as_mut_ptr().add(offset).cast(), value) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn m128i_lane15_u8(value: std::arch::x86_64::__m128i) -> u8 {
    unsafe {
        let shifted = std::arch::x86_64::_mm_srli_si128::<15>(value);
        std::arch::x86_64::_mm_cvtsi128_si32(shifted) as u8
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn loadu128_i32(slice: &[i32], offset: usize) -> std::arch::x86_64::__m128i {
    unsafe { std::arch::x86_64::_mm_loadu_si128(slice.as_ptr().add(offset).cast()) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn storeu128_i32(slice: &mut [i32], offset: usize, value: std::arch::x86_64::__m128i) {
    unsafe { std::arch::x86_64::_mm_storeu_si128(slice.as_mut_ptr().add(offset).cast(), value) }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn i32x4_to_array_native(value: std::arch::x86_64::__m128i) -> [i32; 4] {
    let mut out = [0i32; 4];
    unsafe { std::arch::x86_64::_mm_storeu_si128(out.as_mut_ptr().cast(), value) };
    out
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

/// NW-like extension.
///
/// # Arguments
/// - `km`: memory pool, when used with kalloc
/// - `qlen`: query length
/// - `query`: query sequence with 0 <= query[i] < m
/// - `tlen`: target length
/// - `target`: target sequence with 0 <= target[i] < m
/// - `m`: number of residue types
/// - `mat`: m*m scoring mattrix in one-dimension array
/// - `q`: gap open penalty; a gap of length l cost "-(gapo+l*gape)"
/// - `e`: gap extension penalty
/// - `w`: band width (<0 to disable)
/// - `zdrop`: off-diagonal drop-off to stop extension (positive; <0 to disable)
/// - `flag`: flag (see KSW_EZ_* macros)
/// - `ez`: (out) scores and cigar
///
/// Original C global function `ksw_extz2_sse` from `minibwa/ksw2_extz2_sse.c:16`.
pub fn ksw_extz2_sse(
    km: (),
    qlen: i32,
    query: &[u8],
    tlen: i32,
    target: &[u8],
    m: i8,
    mat: &[i8],
    q: i8,
    e: i8,
    w: i32,
    zdrop: i32,
    end_bonus: i32,
    flag: i32,
    ez: &mut ksw_extz_t,
) {
    #[cfg(target_arch = "x86_64")]
    if crate::cpu_features::has_sse41() {
        // SAFETY: the CPU supports SSE4.1 (checked above).
        unsafe { ksw_extz2_sse_sse41(km, qlen, query, tlen, target, m, mat, q, e, w, zdrop, end_bonus, flag, ez) };
        return;
    }
    ksw_extz2_sse_impl::<false>(km, qlen, query, tlen, target, m, mat, q, e, w, zdrop, end_bonus, flag, ez);
}

/// # Safety
/// The CPU must support SSE4.1.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn ksw_extz2_sse_sse41(
    km: (),
    qlen: i32,
    query: &[u8],
    tlen: i32,
    target: &[u8],
    m: i8,
    mat: &[i8],
    q: i8,
    e: i8,
    w: i32,
    zdrop: i32,
    end_bonus: i32,
    flag: i32,
    ez: &mut ksw_extz_t,
) {
    ksw_extz2_sse_impl::<true>(km, qlen, query, tlen, target, m, mat, q, e, w, zdrop, end_bonus, flag, ez);
}

/// Kernel body. `SSE41` selects SSE4.1 instructions on x86_64; it must only be
/// `true` when the body is inlined into a function compiled with SSE4.1.
#[inline(always)]
fn ksw_extz2_sse_impl<const SSE41: bool>(
    km: (),
    qlen: i32,
    query: &[u8],
    tlen: i32,
    target: &[u8],
    m: i8,
    mat: &[i8],
    q: i8,
    e: i8,
    w: i32,
    zdrop: i32,
    end_bonus: i32,
    flag: i32,
    ez: &mut ksw_extz_t,
) {
    // SIMD note: the byte-state DP and exact-max scans use the
    // native-backed s2n_lite shim.
    ksw_reset_extz(ez);
    if m <= 0 || qlen <= 0 || tlen <= 0 {
        return;
    }
    let qlen = qlen as usize;
    let tlen = tlen as usize;
    let m = m as usize;
    let q_i32 = q as i32;
    let e_i32 = e as i32;
    let qe = q_i32 + e_i32;
    let qe2 = ((q_i32 + e_i32) * 2) as i8 as u8;
    let q_byte = q as u8;
    let max_sc_byte = (mat[0] as i32 + (q_i32 + e_i32) * 2) as i8 as u8;
    let full_band = qlen.max(tlen) as i32;
    let w = if w < 0 { full_band } else { w.min(full_band) };
    let sc_mch = mat[0];
    let sc_mis = mat[usize::from(m > 1)];
    let mut max_sc = i32::from(sc_mch);
    let mut min_sc = i32::from(sc_mis);
    for &v in mat.iter().take(m * m).skip(1) {
        let v = v as i32;
        max_sc = max_sc.max(v);
        min_sc = min_sc.min(v);
    }
    if -min_sc > 2 * qe {
        return;
    }
    let tlen_ = tlen.div_ceil(16);
    let qlen_ = qlen.div_ceil(16);
    let n_vec_bytes = tlen_ * 16;
    let n_col_ = ((qlen.min(tlen).min(w as usize + 1) + 15) / 16) + 1;
    let approx_max = (flag & KSW_EZ_APPROX_MAX) != 0;
    let with_cigar = (flag & KSW_EZ_SCORE_ONLY) == 0;
    let mut u = crate::NoDropVec::new(take_u8(&EXTZ_U, n_vec_bytes.max(1), 0));
    let mut v = crate::NoDropVec::new(take_u8(&EXTZ_V, n_vec_bytes.max(1), 0));
    let mut x = crate::NoDropVec::new(take_u8(&EXTZ_X, n_vec_bytes.max(1), 0));
    let mut y = crate::NoDropVec::new(take_u8(&EXTZ_Y, n_vec_bytes.max(1), 0));
    let mut s = crate::NoDropVec::new(take_u8(&EXTZ_S, (n_vec_bytes + 16).max(1), 0));
    let mut qr = crate::NoDropVec::new(take_u8(&EXTZ_QR, ((qlen_ + 1) * 16).max(1), 0));
    let mut sf = crate::NoDropVec::new(take_u8(&EXTZ_SF, (n_vec_bytes + 16).max(1), 0));
    let mut h = if approx_max {
        crate::NoDropVec::new(take_i32(&EXTZ_H, 0, KSW_NEG_INF))
    } else {
        crate::NoDropVec::new(take_i32(&EXTZ_H, n_vec_bytes.max(1), KSW_NEG_INF))
    };
    let n_trace_rows = if with_cigar { qlen + tlen - 1 } else { 0 };
    let mut p = take_traceback_scratch(&EXTZ_P, n_trace_rows * n_col_ * 16);
    let mut off = take_traceback_scratch(&EXTZ_OFF, n_trace_rows);
    let mut off_end = take_traceback_scratch(&EXTZ_OFF_END, n_trace_rows);
    let mut written_rows = 0;
    for t in 0..qlen {
        qr[t] = query[qlen - 1 - t];
    }
    sf[..tlen].copy_from_slice(&target[..tlen]);

    let sc_n = if m == 1 {
        // The only symbol uses its matrix entry even when its score is zero.
        sc_mch
    } else if mat[m * m - 1] == 0 {
        (-e_i32) as i8
    } else {
        mat[m * m - 1]
    };
    let wildcard = (m - 1) as u8;
    let sc_mch_v = s2n_lite::_mm_set1_epi8(sc_mch as i32);
    let sc_mis_v = s2n_lite::_mm_set1_epi8(sc_mis as i32);
    let sc_n_v = s2n_lite::_mm_set1_epi8(sc_n as i32);
    let wildcard_v = s2n_lite::_mm_set1_epi8(wildcard as i32);
    let zero_v = s2n_lite::_mm_setzero_si128();
    let q_v = s2n_lite::_mm_set1_epi8(q_byte as i32);
    let qe2_v = s2n_lite::_mm_set1_epi8(qe2 as i32);
    let max_sc_v = s2n_lite::_mm_set1_epi8(max_sc_byte as i32);
    let flag1_v = s2n_lite::_mm_set1_epi8(1);
    let flag2_v = s2n_lite::_mm_set1_epi8(2);
    let flag8_v = s2n_lite::_mm_set1_epi8(0x08);
    let flag16_v = s2n_lite::_mm_set1_epi8(0x10);
    #[cfg(target_arch = "x86_64")]
    let (
        sc_mch_v_n,
        sc_mis_v_n,
        sc_n_v_n,
        wildcard_v_n,
        zero_v_n,
        q_v_n,
        qe2_v_n,
        max_sc_v_n,
        flag1_v_n,
        flag2_v_n,
        flag8_v_n,
        flag16_v_n,
    ) = unsafe {
        (
            std::arch::x86_64::_mm_set1_epi8(sc_mch),
            std::arch::x86_64::_mm_set1_epi8(sc_mis),
            std::arch::x86_64::_mm_set1_epi8(sc_n),
            std::arch::x86_64::_mm_set1_epi8(wildcard as i8),
            std::arch::x86_64::_mm_setzero_si128(),
            std::arch::x86_64::_mm_set1_epi8(q_byte as i8),
            std::arch::x86_64::_mm_set1_epi8(qe2 as i8),
            std::arch::x86_64::_mm_set1_epi8(max_sc_byte as i8),
            std::arch::x86_64::_mm_set1_epi8(1),
            std::arch::x86_64::_mm_set1_epi8(2),
            std::arch::x86_64::_mm_set1_epi8(0x08),
            std::arch::x86_64::_mm_set1_epi8(0x10),
        )
    };
    let mut h0 = 0i32;
    let mut last_h0_t = 0i32;
    let mut last_st = -1i32;
    let mut last_en = -1i32;
    let wl = w;
    let wr = w;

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

        let (x1, v1) = if st > 0 {
            if st - 1 >= last_st && st - 1 <= last_en {
                (x[(st - 1) as usize], v[(st - 1) as usize])
            } else {
                (0, 0)
            }
        } else if r != 0 {
            (0, q_byte)
        } else {
            (0, 0)
        };
        if en >= r_i32 {
            y[r] = 0;
            u[r] = if r != 0 { q_byte } else { 0 };
        }

        if (flag & KSW_EZ_GENERIC_SC) == 0 {
            let mut score_t = st0;
            while score_t <= en0 {
                let t_usize = score_t as usize;
                let q_usize = (qlen as i32 - 1 - r_i32 + score_t) as usize;
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    let sq = loadu128_u8(&sf, t_usize);
                    let stq = loadu128_u8(&qr, q_usize);
                    let eq = std::arch::x86_64::_mm_cmpeq_epi8(sq, stq);
                    let sq_wild = std::arch::x86_64::_mm_cmpeq_epi8(sq, wildcard_v_n);
                    let st_wild = std::arch::x86_64::_mm_cmpeq_epi8(stq, wildcard_v_n);
                    let wild = std::arch::x86_64::_mm_or_si128(sq_wild, st_wild);
                    let mut score = blendv_epi8_native::<SSE41>(sc_mis_v_n, sc_mch_v_n, eq);
                    score = blendv_epi8_native::<SSE41>(score, sc_n_v_n, wild);
                    storeu128_u8(&mut s, t_usize, score);
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let sq = unsafe { load16_at(&sf, t_usize) };
                    let stq = unsafe { load16_at(&qr, q_usize) };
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
                let q_base = qlen as i32 - 1 - r_i32 + t;
                s[t as usize] =
                    mat[sf[t as usize] as usize * m + qr[q_base as usize] as usize] as u8;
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
        // C declares x1/v1 as int8_t, so `_mm_cvtsi32_si128(x1)` sign-extends
        // on the first block; later blocks use a zero-extended byte (`tmp`).
        #[cfg(target_arch = "x86_64")]
        let mut x1_lane = x1 as i8 as i32;
        #[cfg(target_arch = "x86_64")]
        let mut v1_lane = v1 as i8 as i32;
        // Vector carries: lane 15 holds the previous block's last byte.
        // `*_fix` reproduces C's sign extension of the first block's int8
        // carry into lanes 1..3 (zero unless the byte is negative).
        #[cfg(not(target_arch = "x86_64"))]
        let (mut x_prev, mut v_prev, mut x_fix, mut v_fix) = {
            let mut xp = [0u8; 16];
            xp[15] = x1 as u8;
            let mut vp = [0u8; 16];
            vp[15] = v1 as u8;
            let mut xf = s2n_lite::_mm_cvtsi32_si128(x1 as i8 as i32);
            xf[0] = 0;
            let mut vf = s2n_lite::_mm_cvtsi32_si128(v1 as i8 as i32);
            vf[0] = 0;
            (xp, vp, xf, vf)
        };
        for block in st_block..=en_block {
            let base = block as usize * 16;
            #[cfg(target_arch = "x86_64")]
            unsafe {
                let old_x = loadu128_u8(&x, base);
                let old_v = loadu128_u8(&v, base);
                let old_u = loadu128_u8(&u, base);
                let old_y = loadu128_u8(&y, base);
                let old_x_tail = m128i_lane15_u8(old_x);
                let old_v_tail = m128i_lane15_u8(old_v);
                let s_block = loadu128_u8(&s, base);
                let xt1 = std::arch::x86_64::_mm_or_si128(
                    std::arch::x86_64::_mm_slli_si128::<1>(old_x),
                    std::arch::x86_64::_mm_cvtsi32_si128(x1_lane),
                );
                let vt1 = std::arch::x86_64::_mm_or_si128(
                    std::arch::x86_64::_mm_slli_si128::<1>(old_v),
                    std::arch::x86_64::_mm_cvtsi32_si128(v1_lane),
                );
                let ut = old_u;
                let mut z = std::arch::x86_64::_mm_add_epi8(s_block, qe2_v_n);
                let mut a = std::arch::x86_64::_mm_add_epi8(xt1, vt1);
                let mut b = std::arch::x86_64::_mm_add_epi8(old_y, ut);
                let mut d;
                if (flag & KSW_EZ_RIGHT) == 0 {
                    d = std::arch::x86_64::_mm_and_si128(
                        std::arch::x86_64::_mm_cmpgt_epi8(a, z),
                        flag1_v_n,
                    );
                    z = max_epi8_native::<SSE41>(z, a);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(b, z);
                    d = blendv_epi8_native::<SSE41>(d, flag2_v_n, tmp);
                } else {
                    d = std::arch::x86_64::_mm_andnot_si128(
                        std::arch::x86_64::_mm_cmpgt_epi8(z, a),
                        flag1_v_n,
                    );
                    z = max_epi8_native::<SSE41>(z, a);
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(z, b);
                    d = blendv_epi8_native::<SSE41>(flag2_v_n, d, tmp);
                }
                z = std::arch::x86_64::_mm_max_epu8(z, b);
                z = std::arch::x86_64::_mm_min_epu8(z, max_sc_v_n);
                storeu128_u8(&mut u, base, std::arch::x86_64::_mm_sub_epi8(z, vt1));
                storeu128_u8(&mut v, base, std::arch::x86_64::_mm_sub_epi8(z, ut));
                let z_gap = std::arch::x86_64::_mm_sub_epi8(z, q_v_n);
                a = std::arch::x86_64::_mm_sub_epi8(a, z_gap);
                b = std::arch::x86_64::_mm_sub_epi8(b, z_gap);
                if !with_cigar {
                    storeu128_u8(&mut x, base, max_epi8_native::<SSE41>(a, zero_v_n));
                    storeu128_u8(&mut y, base, max_epi8_native::<SSE41>(b, zero_v_n));
                } else if (flag & KSW_EZ_RIGHT) == 0 {
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(a, zero_v_n);
                    storeu128_u8(&mut x, base, std::arch::x86_64::_mm_and_si128(tmp, a));
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_and_si128(tmp, flag8_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(b, zero_v_n);
                    storeu128_u8(&mut y, base, std::arch::x86_64::_mm_and_si128(tmp, b));
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_and_si128(tmp, flag16_v_n),
                    );
                    let p_idx = (r * n_col_ + block as usize - st_block as usize) * 16;
                    std::arch::x86_64::_mm_storeu_si128(
                        p[p_idx..p_idx + 16].as_mut_ptr().cast(),
                        d,
                    );
                } else {
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(zero_v_n, a);
                    storeu128_u8(&mut x, base, std::arch::x86_64::_mm_andnot_si128(tmp, a));
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_andnot_si128(tmp, flag8_v_n),
                    );
                    let tmp = std::arch::x86_64::_mm_cmpgt_epi8(zero_v_n, b);
                    storeu128_u8(&mut y, base, std::arch::x86_64::_mm_andnot_si128(tmp, b));
                    d = std::arch::x86_64::_mm_or_si128(
                        d,
                        std::arch::x86_64::_mm_andnot_si128(tmp, flag16_v_n),
                    );
                    let p_idx = (r * n_col_ + block as usize - st_block as usize) * 16;
                    std::arch::x86_64::_mm_storeu_si128(
                        p[p_idx..p_idx + 16].as_mut_ptr().cast(),
                        d,
                    );
                }
                x1_lane = i32::from(old_x_tail);
                v1_lane = i32::from(old_v_tail);
                continue;
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                let old_x = unsafe { load16_at(&x, base) };
                let old_v = unsafe { load16_at(&v, base) };
                let old_u = unsafe { load16_at(&u, base) };
                let old_y = unsafe { load16_at(&y, base) };
                let s_block = unsafe { load16_at(&s, base) };
                let xt1 = s2n_lite::_mm_or_si128(s2n_lite::alignr15(old_x, x_prev), x_fix);
                let vt1 = s2n_lite::_mm_or_si128(s2n_lite::alignr15(old_v, v_prev), v_fix);
                x_prev = old_x;
                v_prev = old_v;
                x_fix = [0u8; 16];
                v_fix = [0u8; 16];
                let ut = old_u;
                let mut z = s2n_lite::_mm_add_epi8(s_block, qe2_v);
                let mut a = s2n_lite::_mm_add_epi8(xt1, vt1);
                let mut b = s2n_lite::_mm_add_epi8(old_y, ut);
                let mut d;
                if (flag & KSW_EZ_RIGHT) == 0 {
                    d = s2n_lite::_mm_and_si128(s2n_lite::_mm_cmpgt_epi8(a, z), flag1_v);
                    z = s2n_lite::_mm_max_epi8(z, a);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(b, z);
                    d = s2n_lite::_mm_blendv_epi8(d, flag2_v, tmp);
                } else {
                    d = s2n_lite::_mm_andnot_si128(s2n_lite::_mm_cmpgt_epi8(z, a), flag1_v);
                    z = s2n_lite::_mm_max_epi8(z, a);
                    let tmp = s2n_lite::_mm_cmpgt_epi8(z, b);
                    d = s2n_lite::_mm_blendv_epi8(flag2_v, d, tmp);
                }
                z = s2n_lite::_mm_max_epu8(z, b);
                z = s2n_lite::_mm_min_epu8(z, max_sc_v);
                unsafe { store16_at(&mut u, base, s2n_lite::_mm_sub_epi8(z, vt1)) };
                unsafe { store16_at(&mut v, base, s2n_lite::_mm_sub_epi8(z, ut)) };
                let z_gap = s2n_lite::_mm_sub_epi8(z, q_v);
                a = s2n_lite::_mm_sub_epi8(a, z_gap);
                b = s2n_lite::_mm_sub_epi8(b, z_gap);
                if !with_cigar {
                    unsafe { store16_at(&mut x, base, s2n_lite::_mm_max_epi8(a, zero_v)) };
                    unsafe { store16_at(&mut y, base, s2n_lite::_mm_max_epi8(b, zero_v)) };
                } else if (flag & KSW_EZ_RIGHT) == 0 {
                    let tmp = s2n_lite::_mm_cmpgt_epi8(a, zero_v);
                    unsafe { store16_at(&mut x, base, s2n_lite::_mm_and_si128(tmp, a)) };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_and_si128(tmp, flag8_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(b, zero_v);
                    unsafe { store16_at(&mut y, base, s2n_lite::_mm_and_si128(tmp, b)) };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_and_si128(tmp, flag16_v));
                    let p_idx = (r * n_col_ + block as usize - st_block as usize) * 16;
                    for (dst, byte) in p[p_idx..p_idx + 16].iter_mut().zip(d) {
                        dst.write(byte);
                    }
                } else {
                    let tmp = s2n_lite::_mm_cmpgt_epi8(zero_v, a);
                    unsafe { store16_at(&mut x, base, s2n_lite::_mm_andnot_si128(tmp, a)) };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_andnot_si128(tmp, flag8_v));
                    let tmp = s2n_lite::_mm_cmpgt_epi8(zero_v, b);
                    unsafe { store16_at(&mut y, base, s2n_lite::_mm_andnot_si128(tmp, b)) };
                    d = s2n_lite::_mm_or_si128(d, s2n_lite::_mm_andnot_si128(tmp, flag16_v));
                    let p_idx = (r * n_col_ + block as usize - st_block as usize) * 16;
                    for (dst, byte) in p[p_idx..p_idx + 16].iter_mut().zip(d) {
                        dst.write(byte);
                    }
                }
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
                            *h_ptr.add((en0 - 1) as usize) + *u_ptr.add(en0 as usize) as i32 - qe;
                    }
                } else {
                    unsafe {
                        *h_ptr.add(en0 as usize) += *v_ptr.add(en0 as usize) as i32 - qe;
                    }
                }
                max_h_mut = unsafe { *h_ptr.add(en0 as usize) };
                max_t_mut = en0;
                let en1 = st0 + (en0 - st0) / 4 * 4;
                let mut max_h_v = s2n_lite::_mm_set1_epi32(max_h_mut);
                let mut max_t_v = s2n_lite::_mm_set1_epi32(max_t_mut);
                let qe_v = s2n_lite::_mm_set1_epi32(qe);
                #[cfg(target_arch = "x86_64")]
                let (mut max_h_v_n, mut max_t_v_n) = unsafe {
                    (
                        std::arch::x86_64::_mm_set1_epi32(max_h_mut),
                        std::arch::x86_64::_mm_set1_epi32(max_t_mut),
                    )
                };
                let mut t = st0;
                while t < en1 {
                    let base = t as usize;
                    #[cfg(target_arch = "x86_64")]
                    unsafe {
                        let mut h_v = loadu128_i32(&h, base);
                        let v_v = std::arch::x86_64::_mm_setr_epi32(
                            *v_ptr.add(base) as i32,
                            *v_ptr.add(base + 1) as i32,
                            *v_ptr.add(base + 2) as i32,
                            *v_ptr.add(base + 3) as i32,
                        );
                        h_v = std::arch::x86_64::_mm_add_epi32(h_v, v_v);
                        h_v = std::arch::x86_64::_mm_sub_epi32(
                            h_v,
                            std::arch::x86_64::_mm_set1_epi32(qe),
                        );
                        storeu128_i32(&mut h, base, h_v);
                        let t_v = std::arch::x86_64::_mm_set1_epi32(t);
                        let gt = std::arch::x86_64::_mm_cmpgt_epi32(h_v, max_h_v_n);
                        max_h_v_n = blendv_epi8_native::<SSE41>(max_h_v_n, h_v, gt);
                        max_t_v_n = blendv_epi8_native::<SSE41>(max_t_v_n, t_v, gt);
                    }
                    #[cfg(target_arch = "aarch64")]
                    unsafe {
                        use core::arch::aarch64::*;
                        let hp = h_ptr.add(base);
                        let w = std::ptr::read_unaligned(v_ptr.add(base).cast::<u32>());
                        let v_v = vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(vmovl_u8(vcreate_u8(w as u64)))));
                        let h_v = vsubq_s32(vaddq_s32(vld1q_s32(hp), v_v), vdupq_n_s32(qe));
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
                            unsafe { *v_ptr.add(base) as i32 },
                            unsafe { *v_ptr.add(base + 1) as i32 },
                            unsafe { *v_ptr.add(base + 2) as i32 },
                            unsafe { *v_ptr.add(base + 3) as i32 },
                        );
                        h_v = s2n_lite::_mm_add_epi32(h_v, v_v);
                        h_v = s2n_lite::_mm_sub_epi32(h_v, qe_v);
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
                    (
                        i32x4_to_array_native(max_h_v_n),
                        i32x4_to_array_native(max_t_v_n),
                    )
                };
                #[cfg(not(target_arch = "x86_64"))]
                let (hh, tt) = unsafe { (i32x4_to_array(max_h_v), i32x4_to_array(max_t_v)) };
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
                        *hp += *v_ptr.add(k) as i32 - qe;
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
                    *h_ptr = *v_ptr as i32 - qe - qe;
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
            if ksw_apply_zdrop(ez, 1, max_h_mut, r_i32, max_t_mut, zdrop, e) != 0 {
                break;
            }
            if r == qlen + tlen - 2 && en0 == tlen as i32 - 1 {
                ez.score = unsafe { *h_ptr.add(tlen - 1) };
            }
        } else {
            if r > 0 {
                if last_h0_t >= st0 && last_h0_t <= en0 && last_h0_t + 1 >= st0 && last_h0_t < en0 {
                    let d0 = v[last_h0_t as usize] as i32 - qe;
                    let d1 = u[(last_h0_t + 1) as usize] as i32 - qe;
                    if d0 > d1 {
                        h0 += d0;
                    } else {
                        h0 += d1;
                        last_h0_t += 1;
                    }
                } else if last_h0_t >= st0 && last_h0_t <= en0 {
                    h0 += v[last_h0_t as usize] as i32 - qe;
                } else {
                    last_h0_t += 1;
                    h0 += u[last_h0_t as usize] as i32 - qe;
                }
                if (flag & KSW_EZ_APPROX_DROP) != 0
                    && ksw_apply_zdrop(ez, 1, h0, r_i32, last_h0_t, zdrop, e) != 0
                {
                    break;
                }
            } else {
                h0 = v[0] as i32 - qe - qe;
                last_h0_t = 0;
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
    put_u8(&EXTZ_U, u.into_inner());
    put_u8(&EXTZ_V, v.into_inner());
    put_u8(&EXTZ_X, x.into_inner());
    put_u8(&EXTZ_Y, y.into_inner());
    put_u8(&EXTZ_S, s.into_inner());
    put_u8(&EXTZ_QR, qr.into_inner());
    put_u8(&EXTZ_SF, sf.into_inner());
    put_i32(&EXTZ_H, h.into_inner());
    put_traceback_scratch(&EXTZ_P, p);
    put_traceback_scratch(&EXTZ_OFF, off);
    put_traceback_scratch(&EXTZ_OFF_END, off_end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ksw2::{
        KSW_CIGAR_MATCH, KSW_EZ_APPROX_MAX, KSW_EZ_EXTZ_ONLY, KSW_EZ_GENERIC_SC, KSW_EZ_SCORE_ONLY,
        KSW_NEG_INF,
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

    #[test]
    fn extz_uses_the_matrix_entry_for_a_one_symbol_alphabet() {
        let seq = [0; 4];
        let mut ez = ksw_extz_t::default();
        for score in [2, 0] {
            for flag in [0, KSW_EZ_GENERIC_SC] {
                ksw_extz2_sse(
                    (),
                    4,
                    &seq,
                    4,
                    &seq,
                    1,
                    &[score],
                    5,
                    1,
                    20,
                    100,
                    -1,
                    flag,
                    &mut ez,
                );
                assert_eq!(ez.score, i32::from(score) * 4);
                assert_eq!(ez.cigar[..ez.n_cigar as usize], [4 << 4 | KSW_CIGAR_MATCH]);
            }
        }
    }

    #[test]
    fn extz_aligns_exact_match_and_cigar() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            4,
            &[0, 1, 2, 3],
            4,
            &[0, 1, 2, 3],
            5,
            &mat,
            5,
            1,
            20,
            100,
            -1,
            0,
            &mut ez,
        );
        assert_eq!(ez.score, 8);
        assert_eq!(ez.max, 8);
        assert_eq!(ez.cigar[..ez.n_cigar as usize], [4 << 4 | KSW_CIGAR_MATCH]);
    }

    #[test]
    fn extz_only_can_stop_at_best_prefix() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            3,
            &[0, 1, 2],
            4,
            &[0, 1, 2, 3],
            5,
            &mat,
            5,
            1,
            20,
            100,
            1,
            KSW_EZ_EXTZ_ONLY,
            &mut ez,
        );
        assert_eq!(ez.max, 6);
        assert_eq!(ez.reach_end, 1);
        assert_eq!(ez.n_cigar, 1);
    }

    #[test]
    fn extz_non_generic_scoring_treats_last_symbol_as_wildcard() {
        let mat = [
            2, -4, -4, -4, 0, -4, 2, -4, -4, 0, -4, -4, 2, -4, 0, -4, -4, -4, 2, 0, 0, 0, 0, 0, 0,
        ];
        let query = [0, 4, 0];
        let target = [0, 4, 0];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            3,
            &query,
            3,
            &target,
            5,
            &mat,
            5,
            1,
            20,
            100,
            -1,
            KSW_EZ_SCORE_ONLY,
            &mut ez,
        );
        assert_eq!(ez.score, 3);

        ksw_extz2_sse(
            (),
            3,
            &query,
            3,
            &target,
            5,
            &mat,
            5,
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
    fn extz_generic_scoring_matches_original_across_simd_blocks() {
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
        ksw_extz2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            4,
            2,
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
    fn extz_zdrop_keeps_score_unset_when_bottom_right_not_reached() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0, 0, 0, 0, 0, 0, 0, 0];
        let target = [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            5,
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
    fn extz_approx_max_without_approx_drop_suppresses_zdrop() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0, 0, 0, 0, 0, 0, 0, 0];
        let target = [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            5,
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
    fn extz_returns_empty_when_mismatch_penalty_breaks_byte_dp_assumption() {
        let mat = [
            2, -30, -30, -30, -1, -30, 2, -30, -30, -1, -30, -30, 2, -30, -1, -30, -30, -30, 2, -1,
            -1, -1, -1, -1, -1,
        ];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            4,
            &[0, 1, 2, 3],
            4,
            &[0, 1, 2, 3],
            5,
            &mat,
            5,
            1,
            20,
            100,
            -1,
            KSW_EZ_SCORE_ONLY,
            &mut ez,
        );
        assert_eq!((ez.score, ez.max), (KSW_NEG_INF, 0));
    }

    #[test]
    fn extz_marks_zdrop_when_band_has_no_cells() {
        let mat = [
            2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1,
            -1, -1,
        ];
        let query = [0, 0];
        let target = [0, 0, 0, 0];
        let mut ez = ksw_extz_t::default();
        ksw_extz2_sse(
            (),
            query.len() as i32,
            &query,
            target.len() as i32,
            &target,
            5,
            &mat,
            5,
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
    fn extz_sse41_and_baseline_paths_agree() {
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
            ksw_extz2_sse_impl::<false>(
                (), qlen, &query, tlen, &target, 5, &mat, 4, 2, w, zdrop, end_bonus, flag,
                &mut base,
            );
            // SAFETY: SSE4.1 support was checked above.
            unsafe {
                ksw_extz2_sse_sse41(
                    (), qlen, &query, tlen, &target, 5, &mat, 4, 2, w, zdrop, end_bonus, flag,
                    &mut sse41,
                )
            };
            assert_eq!(base, sse41, "iter {iter}, flag {flag:#x}, w {w}, zdrop {zdrop}");
        }
    }
}
