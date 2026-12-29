#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::mapped_u64::U64Storage;

const MB_MAGIC: &[u8; 4] = b"MBW\x02";
const BWT_CNT_SHIFT: u32 = 56;
const BWT_CNT_MASK: u64 = (1u64 << BWT_CNT_SHIFT) - 1;

fn c_path<P: AsRef<Path>>(path: P) -> PathBuf {
    let path = path.as_ref();
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let bytes = path.as_os_str().as_bytes();
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        OsStr::from_bytes(&bytes[..end]).into()
    }
    #[cfg(not(unix))]
    {
        let lossy = path.to_string_lossy();
        lossy
            .split_once('\0')
            .map_or(lossy.as_ref(), |p| p.0)
            .into()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct mb_sai_t {
    pub x: [u64; 2],
    pub size: u64,
    pub info: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct mb_bwt_t {
    pub primary: u64,
    pub L2: [u64; 5],
    pub seq_len: u64,
    pub data_len: u64,
    pub data: U64Storage,
    pub cnt_table: [u32; 256],
    pub pre_len: u32,
    pub pre: Vec<mb_sai_t>,
    pub sa_bit: u32,
    pub n_sa: u64,
    pub sa: U64Storage,
}

#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct mb_sai_v {
    pub n: usize,
    pub m: usize,
    pub a: Vec<mb_sai_t>,
}

#[inline(always)]
pub fn mb_sai_v_clear(v: &mut mb_sai_v) {
    v.n = 0;
    v.a.clear();
    v.m = v.a.capacity();
}

#[inline(always)]
fn mb_sai_v_grow(v: &mut mb_sai_v) {
    v.m = v.n + 1;
    v.m += (v.m >> 1) + 16;
    v.a.reserve(v.m.saturating_sub(v.a.capacity()));
    v.m = v.a.capacity();
}

#[inline(always)]
fn mb_sai_v_push_reserved(v: &mut mb_sai_v, x: mb_sai_t) {
    // `mb_sai_v` has public fields, so `n` need not equal `a.len()`; keep this
    // safe for any combination (an unchecked write here could overflow the heap).
    if v.n >= v.a.capacity() {
        mb_sai_v_grow(v);
    }
    let n = v.n;
    if n < v.a.len() {
        v.a[n] = x;
    } else {
        if n > v.a.len() {
            v.a.resize(n, mb_sai_t::default());
        }
        v.a.push(x);
    }
    v.n = n + 1;
    v.m = v.m.max(v.a.capacity());
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct mb_smem_entry_t {
    pub min_len: i32,
    pub min_occ: i32,
    pub st: i32,
    pub en: i32,
    pub q: Vec<u8>,
    pub v: mb_sai_v,
    pub stage: i32,
    pub x: i32,
    pub i: i32,
    pub kmer: u32,
    pub p: mb_sai_t,
}

#[repr(C)]
#[derive(Debug)]
pub struct mb_smem_entry_ref {
    pub min_len: i32,
    pub min_occ: i32,
    pub st: i32,
    pub en: i32,
    pub q: *const u8,
    pub v: *mut mb_sai_v,
    pub stage: i32,
    pub x: i32,
    pub i: i32,
    pub kmer: u32,
    pub p: mb_sai_t,
}

#[inline(always)]
unsafe fn smem_q_ref(s: &mb_smem_entry_ref, i: i32) -> u8 {
    unsafe { *s.q.add(i as usize) }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct tiny_queue_t {
    pub front: i32,
    pub count: i32,
    pub cap: i32,
    pub a: Vec<i32>,
}

/// Original C static function `bwt_gen_cnt_table` from `minibwa/bwt.c:14`.
pub fn bwt_gen_cnt_table(cnt: &mut [u32; 256]) {
    for i in 0..256usize {
        let mut x = 0u32;
        for j in 0..4u32 {
            x |= (((i & 3) as u32 == j) as u32
                + (((i >> 2) & 3) as u32 == j) as u32
                + (((i >> 4) & 3) as u32 == j) as u32
                + ((i >> 6) as u32 == j) as u32)
                << (j << 3);
        }
        cnt[i] = x;
    }
}

/// Original C global function `mb_bwt_init` from `minibwa/bwt.c:25`.
pub fn mb_bwt_init() -> mb_bwt_t {
    let mut bwt = mb_bwt_t {
        primary: 0,
        L2: [0; 5],
        seq_len: 0,
        data_len: 0,
        data: U64Storage::new(),
        cnt_table: [0; 256],
        pre_len: 0,
        pre: Vec::new(),
        sa_bit: u32::MAX,
        n_sa: 0,
        sa: U64Storage::new(),
    };
    bwt_gen_cnt_table(&mut bwt.cnt_table);
    bwt
}

/// Original C global function `mb_bwt_destroy` from `minibwa/bwt.c:34`.
pub fn mb_bwt_destroy(bwt: Option<mb_bwt_t>) {
    drop(bwt);
}

/// Original C static function `mb_bwt_data_len` from `minibwa/bwt.c:50`.
pub fn mb_bwt_data_len(len: u64) -> u64 {
    len.div_ceil(128) * 8 + 4
}

/// BWT layout. Each block consists of u64[4]+u32[8], 64 bytes in total. The
/// lower 56 bits of each u64[4] (see BWT_CNT_SHIFT) store the accumulative
/// count of A/C/G/T bases. The higher 8 bits store the count of A/C/G/T in the
/// next 64nt. u32[8] keeps a BWT substring of 128nt in length. Because it
/// follows little endian, it can also be considered as u64[4] etc.
///
/// `raw` contains little-endian 32-bit packed words when `is_byte` is zero.
///
/// Original C global function `mb_bwt_init_from_raw` from `minibwa/bwt.c:64`.
pub fn mb_bwt_init_from_raw(is_byte: i32, raw: &[u8], len: u64, primary: u64) -> mb_bwt_t {
    let mut c = [0u64; 4];
    let mut x = [0u64; 4];
    let mut bwt = mb_bwt_init();
    bwt.primary = primary;
    bwt.seq_len = len;
    bwt.data_len = mb_bwt_data_len(len);
    bwt.data = U64Storage::with_capacity(bwt.data_len as usize);
    if len == 0 {
        bwt.data.resize(bwt.data_len as usize, 0);
        return bwt;
    }

    let mut last_c: Option<usize> = None;
    for i in 0..len {
        let a = if is_byte != 0 {
            raw[i as usize] & 3
        } else {
            let word_start = ((i >> 4) as usize) * 4;
            let b = u32::from_le_bytes([
                raw[word_start],
                raw[word_start + 1],
                raw[word_start + 2],
                raw[word_start + 3],
            ]);
            ((b >> ((!i & 0xf) << 1)) & 3) as u8
        };
        if (i & 0x7f) == 0 {
            if i > 0 {
                bwt.data.extend_from_slice(&x);
            }
            last_c = Some(bwt.data.len());
            bwt.data.extend_from_slice(&c);
            x = [0; 4];
        } else if (i & 0x3f) == 0 {
            if let Some(last_c) = last_c {
                for j in 0..4usize {
                    bwt.data[last_c + j] |= (c[j] - bwt.data[last_c + j]) << BWT_CNT_SHIFT;
                }
            }
        }
        c[a as usize] += 1;
        x[((i & 0x7f) >> 5) as usize] |= (a as u64) << ((i & 0x1f) << 1);
    }
    bwt.data.extend_from_slice(&x);
    bwt.data.extend_from_slice(&c);
    if bwt.data.len() != bwt.data_len as usize {
        c_assert_fail_bwt_init_from_raw(101, "k == bwt->data_len");
    }
    bwt.L2[0] = 0;
    for i in 0..4usize {
        bwt.L2[i + 1] = bwt.L2[i] + c[i];
    }
    if bwt.L2[4] != len {
        c_assert_fail_bwt_init_from_raw(104, "bwt->L2[4] == len");
    }
    bwt
}

fn c_assert_fail_bwt_init_from_raw(line: u32, assertion: &str) -> ! {
    eprintln!("minibwa: bwt.c:{line}: mb_bwt_init_from_raw: Assertion `{assertion}' failed.");
    std::process::abort();
}

/// Original C static function `mb_bwt_set_intv` from `minibwa/bwt.h:71`.
#[inline(always)]
pub fn mb_bwt_set_intv(bwt: &mb_bwt_t, c: i32, ik: &mut mb_sai_t) {
    let c = c as usize;
    ik.x[0] = bwt.L2[c] + 1;
    ik.x[1] = bwt.L2[3 - c] + 1;
    ik.size = bwt.L2[c + 1] - bwt.L2[c];
    ik.info = 0;
}

/// Original C static function `mb_bwt_block_prefetch` from `minibwa/bwt.c:118`.
#[inline(always)]
pub fn mb_bwt_block_prefetch(bwt: &mb_bwt_t, k: u64) {
    if k > 0 && !bwt.data.is_empty() {
        let block = ((k - 1 - ((k - 1 >= bwt.primary) as u64)) >> 7) << 3;
        let cell = bwt.data.as_ptr().wrapping_add(block as usize);
        crate::s2n_lite::_mm_prefetch(cell as *const u8, 3);
    }
}

#[inline(always)]
pub fn mb_bwt_pre_prefetch(bwt: &mb_bwt_t, kmer: u32) {
    if let Some(entry) = bwt.pre.get(kmer as usize) {
        crate::s2n_lite::_mm_prefetch(std::ptr::from_ref(entry).cast(), 3);
    }
}

/// Original C static function `rank_aux1` from `minibwa/bwt.c:123`.
#[inline(always)]
pub fn rank_aux1(mut y: u64, c: u8) -> i32 {
    y = ((if (c & 2) != 0 { y } else { !y }) >> 1)
        & (if (c & 1) != 0 { y } else { !y })
        & 0x5555_5555_5555_5555u64;
    y.count_ones() as i32
}

/// Original C global function `mb_bwt_rank11` from `minibwa/bwt.c:136`.
#[inline(always)]
pub fn mb_bwt_rank11(bwt: &mb_bwt_t, mut k: u64, c: u8) -> u64 {
    if k == 0 {
        return 0;
    }
    if k == bwt.seq_len + 1 {
        return bwt.L2[c as usize + 1] - bwt.L2[c as usize];
    }
    k -= 1;
    k -= (k >= bwt.primary) as u64;
    let mask = if (k & 0x7f) >= 64 {
        (1u64 << (64 - BWT_CNT_SHIFT)) - 1
    } else {
        0
    };
    let start = ((k >> 7) << 3) as usize;
    let block = &bwt.data[start..start + 8];
    let word = block[c as usize];
    let mut n = (word & BWT_CNT_MASK) + ((word >> BWT_CNT_SHIFT) & mask);
    let mut p = 4;
    let end = p + ((k & 0x7f) >> 5) as usize;
    if (k & 0x7f) >= 64 {
        p += 2;
    }
    if p < end {
        n += rank_aux1(block[p], c) as u64;
        p += 1;
    }
    n += rank_aux1(block[p] << ((!k & 0x1f) << 1), c) as u64;
    if c == 0 {
        n -= !k & 0x1f;
    }
    n
}

/// Original C static function `seek_block` from `minibwa/bwt.c:157`.
#[inline(always)]
pub fn seek_block(bwt: &mb_bwt_t, k: u64, cnt: &mut [u64; 4]) -> usize {
    let p = ((k >> 7) << 3) as usize;
    let mask = if (k & 0x7f) >= 64 {
        (1u64 << (64 - BWT_CNT_SHIFT)) - 1
    } else {
        0
    };
    for (count, &word) in cnt.iter_mut().zip(&bwt.data[p..p + 4]) {
        *count = (word & BWT_CNT_MASK) + ((word >> BWT_CNT_SHIFT) & mask);
    }
    (p + 4) * 2
}

/// Original C static function `rank_aux4` from `minibwa/bwt.c:168`.
#[inline(always)]
pub fn rank_aux4(bwt: &mb_bwt_t, x: u32) -> u32 {
    unsafe {
        *bwt.cnt_table.get_unchecked((x & 0xff) as usize)
            + *bwt.cnt_table.get_unchecked(((x >> 8) & 0xff) as usize)
            + *bwt.cnt_table.get_unchecked(((x >> 16) & 0xff) as usize)
            + *bwt.cnt_table.get_unchecked((x >> 24) as usize)
    }
}

#[inline(always)]
fn bwt_word32(bwt: &mb_bwt_t, q: usize) -> u32 {
    (bwt.data[q / 2] >> ((q & 1) * 32)) as u32
}

/// Original C global function `mb_bwt_rank1a` from `minibwa/bwt.c:173`.
#[inline(always)]
pub fn mb_bwt_rank1a(bwt: &mb_bwt_t, mut k: u64, cnt: &mut [u64; 4]) {
    if k == 0 {
        *cnt = [0; 4];
        return;
    }
    if k == bwt.seq_len + 1 {
        *cnt = std::array::from_fn(|c| bwt.L2[c + 1] - bwt.L2[c]);
        return;
    }
    k -= 1;
    k -= (k >= bwt.primary) as u64;
    let mut q = seek_block(bwt, k, cnt);
    let end = q + ((k & 0x7f) >> 4) as usize;
    if (k & 0x7f) >= 64 {
        q += 4;
    }
    let mut x = 0u32;
    while q < end {
        x = x.wrapping_add(rank_aux4(bwt, bwt_word32(bwt, q)));
        q += 1;
    }
    let val = bwt_word32(bwt, q);
    let tmp = val << ((!k & 0xf) << 1);
    x = x.wrapping_add(rank_aux4(bwt, tmp).wrapping_sub((!k & 0xf) as u32));
    cnt[0] += (x & 0xff) as u64;
    cnt[1] += ((x >> 8) & 0xff) as u64;
    cnt[2] += ((x >> 16) & 0xff) as u64;
    cnt[3] += (x >> 24) as u64;
}

/// Original C global function `mb_bwt_rank2a` from `minibwa/bwt.c:192`.
#[inline(always)]
pub fn mb_bwt_rank2a(bwt: &mb_bwt_t, k: u64, l: u64, cntk: &mut [u64; 4], cntl: &mut [u64; 4]) {
    // The shared scan advances from the first position to the second.
    // Upstream does not swap and returns garbage for `k > l` within one block;
    // this is why `bench -b 2a` checksums differ from upstream (DECISIONS D19).
    let (mut k, mut l, cntk, cntl) = if k > l {
        (l, k, cntl, cntk)
    } else {
        (k, l, cntk, cntl)
    };
    if k == 0 || bwt.seq_len == 0 {
        mb_bwt_rank1a(bwt, k, cntk);
        mb_bwt_rank1a(bwt, l, cntl);
        return;
    }
    let mut k1 = k - 1;
    let mut l1 = l - 1;
    k1 -= (k1 >= bwt.primary) as u64;
    l1 -= (l1 >= bwt.primary) as u64;
    mb_bwt_block_prefetch(bwt, k);
    if (k1 >> 7) != (l1 >> 7) {
        mb_bwt_block_prefetch(bwt, l);
        mb_bwt_rank1a(bwt, k, cntk);
        mb_bwt_rank1a(bwt, l, cntl);
    } else if l - k == 1 {
        mb_bwt_rank1a(bwt, k, cntk);
        *cntl = *cntk;
        // The primary row contributes the sentinel, which is absent from the packed BWT.
        if k == bwt.primary {
            return;
        }
        let z = k - (k > bwt.primary) as u64;
        let base = (((z >> 7) << 3) + 4 + (((z & 127) >> 5) as u64)) as usize;
        let c = ((bwt.data[base] >> ((z & 31) << 1)) & 3) as usize;
        cntl[c] += 1;
    } else {
        k = k1;
        l = l1;
        let mut q = seek_block(bwt, k, cntk);
        let endk = q + ((k & 0x7f) >> 4) as usize;
        let endl = q + ((l & 0x7f) >> 4) as usize;
        if (k & 0x7f) >= 64 {
            q += 4;
        }
        let mut x = 0u32;
        while q < endk {
            x = x.wrapping_add(rank_aux4(bwt, bwt_word32(bwt, q)));
            q += 1;
        }
        let mut y = x;
        let val = bwt_word32(bwt, q);
        let tmp = val << ((!k & 0xf) << 1);
        x = x.wrapping_add(rank_aux4(bwt, tmp).wrapping_sub((!k & 0xf) as u32));
        while q < endl {
            y = y.wrapping_add(rank_aux4(bwt, bwt_word32(bwt, q)));
            q += 1;
        }
        let val = bwt_word32(bwt, q);
        let tmp = val << ((!l & 0xf) << 1);
        y = y.wrapping_add(rank_aux4(bwt, tmp).wrapping_sub((!l & 0xf) as u32));
        *cntl = *cntk;
        cntk[0] += (x & 0xff) as u64;
        cntk[1] += ((x >> 8) & 0xff) as u64;
        cntk[2] += ((x >> 16) & 0xff) as u64;
        cntk[3] += (x >> 24) as u64;
        cntl[0] += (y & 0xff) as u64;
        cntl[1] += ((y >> 8) & 0xff) as u64;
        cntl[2] += ((y >> 16) & 0xff) as u64;
        cntl[3] += (y >> 24) as u64;
    }
}

/// Original C global function `mb_bwt_extend` from `minibwa/bwt.c:234`.
#[inline(always)]
pub fn mb_bwt_extend(bwt: &mb_bwt_t, ik: &mb_sai_t, ok: &mut [mb_sai_t; 4], is_back: i32) {
    if is_back == 0 {
        mb_bwt_extend_forward(bwt, ik, ok);
        return;
    }
    mb_bwt_extend_back(bwt, ik, ok);
}

#[inline(always)]
pub fn mb_bwt_extend_forward(bwt: &mb_bwt_t, ik: &mb_sai_t, ok: &mut [mb_sai_t; 4]) {
    let mut tk = [0u64; 4];
    let mut tl = [0u64; 4];
    mb_bwt_rank2a(bwt, ik.x[1], ik.x[1] + ik.size, &mut tk, &mut tl);
    ok[0].x[1] = unsafe { *bwt.L2.get_unchecked(0) } + 1 + tk[0];
    ok[1].x[1] = unsafe { *bwt.L2.get_unchecked(1) } + 1 + tk[1];
    ok[2].x[1] = unsafe { *bwt.L2.get_unchecked(2) } + 1 + tk[2];
    ok[3].x[1] = unsafe { *bwt.L2.get_unchecked(3) } + 1 + tk[3];
    tl[0] -= tk[0];
    tl[1] -= tk[1];
    tl[2] -= tk[2];
    tl[3] -= tk[3];
    ok[0].size = tl[0];
    ok[1].size = tl[1];
    ok[2].size = tl[2];
    ok[3].size = tl[3];
    ok[3].x[0] = ik.x[0] + ((ik.x[1] <= bwt.primary && ik.x[1] + ik.size > bwt.primary) as u64);
    ok[2].x[0] = ok[3].x[0] + tl[3];
    ok[1].x[0] = ok[2].x[0] + tl[2];
    ok[0].x[0] = ok[1].x[0] + tl[1];
}

#[inline(always)]
pub fn mb_bwt_extend_forward_one(bwt: &mb_bwt_t, ik: &mb_sai_t, c: usize) -> mb_sai_t {
    debug_assert!(c < 4);
    let mut tk = [0u64; 4];
    let mut tl = [0u64; 4];
    mb_bwt_rank2a(bwt, ik.x[1], ik.x[1] + ik.size, &mut tk, &mut tl);
    tl[0] -= tk[0];
    tl[1] -= tk[1];
    tl[2] -= tk[2];
    tl[3] -= tk[3];
    let x0 = ik.x[0] + ((ik.x[1] <= bwt.primary && ik.x[1] + ik.size > bwt.primary) as u64);
    let x0 = match c {
        0 => x0 + tl[3] + tl[2] + tl[1],
        1 => x0 + tl[3] + tl[2],
        2 => x0 + tl[3],
        _ => x0,
    };
    mb_sai_t {
        x: [x0, bwt.L2[c] + 1 + tk[c]],
        size: tl[c],
        info: 0,
    }
}

#[inline(always)]
pub fn mb_bwt_extend_back(bwt: &mb_bwt_t, ik: &mb_sai_t, ok: &mut [mb_sai_t; 4]) {
    let mut tk = [0u64; 4];
    let mut tl = [0u64; 4];
    mb_bwt_rank2a(bwt, ik.x[0], ik.x[0] + ik.size, &mut tk, &mut tl);
    ok[0].x[0] = unsafe { *bwt.L2.get_unchecked(0) } + 1 + tk[0];
    ok[1].x[0] = unsafe { *bwt.L2.get_unchecked(1) } + 1 + tk[1];
    ok[2].x[0] = unsafe { *bwt.L2.get_unchecked(2) } + 1 + tk[2];
    ok[3].x[0] = unsafe { *bwt.L2.get_unchecked(3) } + 1 + tk[3];
    tl[0] -= tk[0];
    tl[1] -= tk[1];
    tl[2] -= tk[2];
    tl[3] -= tk[3];
    ok[0].size = tl[0];
    ok[1].size = tl[1];
    ok[2].size = tl[2];
    ok[3].size = tl[3];
    ok[3].x[1] = ik.x[1] + ((ik.x[0] <= bwt.primary && ik.x[0] + ik.size > bwt.primary) as u64);
    ok[2].x[1] = ok[3].x[1] + tl[3];
    ok[1].x[1] = ok[2].x[1] + tl[2];
    ok[0].x[1] = ok[1].x[1] + tl[1];
}

#[inline(always)]
pub fn mb_bwt_extend_back_one(bwt: &mb_bwt_t, ik: &mb_sai_t, c: usize) -> mb_sai_t {
    debug_assert!(c < 4);
    let mut tk = [0u64; 4];
    let mut tl = [0u64; 4];
    mb_bwt_rank2a(bwt, ik.x[0], ik.x[0] + ik.size, &mut tk, &mut tl);
    tl[0] -= tk[0];
    tl[1] -= tk[1];
    tl[2] -= tk[2];
    tl[3] -= tk[3];
    let x1 = ik.x[1] + ((ik.x[0] <= bwt.primary && ik.x[0] + ik.size > bwt.primary) as u64);
    let x1 = match c {
        0 => x1 + tl[3] + tl[2] + tl[1],
        1 => x1 + tl[3] + tl[2],
        2 => x1 + tl[3],
        _ => x1,
    };
    mb_sai_t {
        x: [bwt.L2[c] + 1 + tk[c], x1],
        size: tl[c],
        info: 0,
    }
}

/// Backward search from pos.
///
/// Original C static function `mb_bwt_back` from `minibwa/bwt.c:250`.
pub fn mb_bwt_back(
    f: &mb_bwt_t,
    q: &[u8],
    st: i64,
    pos: i64,
    min_occ: i64,
    p: &mut mb_sai_t,
) -> i64 {
    let mut i = pos - 1;
    let mut ok = [mb_sai_t::default(); 4];
    debug_assert!(q[pos as usize] < 4);
    if !f.pre.is_empty() && pos - st >= f.pre_len as i64 {
        let mut z = 0u64;
        let mut l = 0u32;
        i = pos;
        while l < f.pre_len {
            z = z << 2 | q[i as usize] as u64;
            i -= 1;
            l += 1;
        }
        debug_assert!(z < (1u64 << (f.pre_len * 2)));
        *p = f.pre[z as usize];
    } else {
        p.size = 0;
    }
    if p.size < min_occ as u64 {
        mb_bwt_set_intv(f, q[pos as usize] as i32, p);
        i = pos - 1;
    }
    while i >= st {
        let c = q[i as usize] as usize;
        if c > 3 {
            break;
        }
        mb_bwt_extend_back(f, p, &mut ok);
        if ok[c].size < min_occ as u64 {
            break;
        }
        *p = ok[c];
        i -= 1;
    }
    i
}

/// Find super MEMs (SMEMs). See ropebwt3.
///
/// Original C global function `mb_bwt_smem` from `minibwa/bwt.c:277`.
pub fn mb_bwt_smem(
    f: &mb_bwt_t,
    len: u32,
    q: &[u8],
    x: i64,
    min_len: i64,
    min_occ: i64,
    p: &mut mb_sai_t,
) -> i64 {
    let mut ik = mb_sai_t::default();
    let mut ok = [mb_sai_t::default(); 4];
    debug_assert!(len <= i32::MAX as u32);
    p.size = 0;
    ik.size = 0;
    if len as i64 - x < min_len {
        return len as i64;
    }
    let mut xn = -1i64;
    let mut i = x;
    while i < x + min_len {
        if q[i as usize] > 3 {
            xn = i;
        }
        i += 1;
    }
    if xn >= 0 {
        return xn + 1;
    }
    i = mb_bwt_back(f, q, x, x + min_len - 1, min_occ, &mut ik);
    if i >= x {
        return i + 1;
    }
    let mut j = x + min_len;
    while j < len as i64 {
        let c = 3 - q[j as usize] as i32;
        if q[j as usize] > 3 {
            break;
        }
        mb_bwt_extend_forward(f, &ik, &mut ok);
        if ok[c as usize].size < min_occ as u64 {
            break;
        }
        ik = ok[c as usize];
        j += 1;
    }
    *p = ik;
    p.info = (x as u64) << 32 | j as u64;
    if j == len as i64 {
        return len as i64;
    }
    i = if q[j as usize] > 3 {
        j
    } else {
        mb_bwt_back(f, q, x + 1, j, min_occ, &mut ik)
    };
    i + 1
}

#[inline(always)]
pub fn tq_reset(_km: (), q: &mut tiny_queue_t, n: i32) {
    let mut cap = n;
    if cap <= 0 {
        q.cap = 0;
        q.front = 0;
        q.count = 0;
        return;
    }
    cap -= 1;
    cap |= cap >> 1;
    cap |= cap >> 2;
    cap |= cap >> 4;
    cap |= cap >> 8;
    cap |= cap >> 16;
    cap += 1;
    q.cap = cap;
    if q.a.len() < q.cap as usize {
        q.a.resize(q.cap as usize, 0);
    }
    q.front = 0;
    q.count = 0;
}

/// Original C static function `tq_init` from `minibwa/bwt.c:313`.
#[inline(always)]
pub fn tq_init(km: (), q: &mut tiny_queue_t, n: i32) {
    tq_reset(km, q, n);
}

/// Original C static function `tq_push` from `minibwa/bwt.c:321`.
#[inline(always)]
pub fn tq_push(q: &mut tiny_queue_t, x: i32) {
    debug_assert!(q.cap > 0);
    debug_assert!(q.count < q.cap);
    let idx = ((q.count + q.front) & (q.cap - 1)) as usize;
    q.a[idx] = x;
    q.count += 1;
}

/// Original C static function `tq_shift` from `minibwa/bwt.c:326`.
#[inline(always)]
pub fn tq_shift(q: &mut tiny_queue_t) -> i32 {
    if q.count == 0 {
        return -1;
    }
    debug_assert!(q.cap > 0);
    let idx = q.front as usize;
    let x = q.a[idx];
    q.front += 1;
    q.front &= q.cap - 1;
    q.count -= 1;
    x
}

/// Original C static function `se_one_step_back` from `minibwa/bwt.c:336`.
#[inline(always)]
pub fn se_one_step_back(bwt: &mb_bwt_t, s: &mut mb_smem_entry_t) {
    let mut ok = [mb_sai_t::default(); 4];
    let c = s.q[s.i as usize] as i32;
    debug_assert!(c < 4);
    mb_bwt_extend_back(bwt, &s.p, &mut ok);
    if ok[c as usize].size < s.min_occ as u64 {
        s.x = s.i + 1;
        s.stage = 1;
    } else {
        s.p = ok[c as usize];
        s.i -= 1;
        mb_bwt_block_prefetch(bwt, s.p.x[0]);
        mb_bwt_block_prefetch(bwt, s.p.x[0] + s.p.size);
    }
}

/// Original C global function `mb_bwt_smem_batch` from `minibwa/bwt.c:353`.
pub fn mb_bwt_smem_batch(km: (), bwt: &mb_bwt_t, n: i32, a: &mut [mb_smem_entry_t]) {
    let mut tq = tiny_queue_t::default();
    tq_init(km, &mut tq, n);
    for i in 0..n {
        let s = &mut a[i as usize];
        tq_push(&mut tq, i);
        s.stage = 1;
        s.x = s.st;
        if s.v.m < 64 {
            s.v.m = 64;
            s.v.a.reserve(s.v.m.saturating_sub(s.v.a.capacity()));
            s.v.m = s.v.a.capacity();
        }
    }

    while tq.count > 0 {
        let idx = tq_shift(&mut tq);
        let s = &mut a[idx as usize];
        if s.stage == 1 {
            if s.en - s.x < s.min_len {
                continue;
            }
            let mut xn = -1;
            let mut i = s.x;
            while i < s.x + s.min_len {
                if s.q[i as usize] > 3 {
                    xn = i;
                }
                i += 1;
            }
            if xn >= 0 {
                s.x = xn + 1;
            } else {
                s.i = s.x + s.min_len - 1;
                if !bwt.pre.is_empty() && s.min_len >= bwt.pre_len as i32 {
                    s.kmer = 0;
                    let mut i = 0;
                    while i < bwt.pre_len as i32 {
                        s.kmer = s.kmer << 2 | s.q[s.i as usize] as u32;
                        s.i -= 1;
                        i += 1;
                    }
                    mb_bwt_pre_prefetch(bwt, s.kmer);
                    s.stage = 2;
                } else {
                    mb_bwt_set_intv(bwt, s.q[s.i as usize] as i32, &mut s.p);
                    s.i -= 1;
                    s.stage = 3;
                }
            }
        } else if s.stage == 2 || s.stage == 5 {
            s.p = bwt.pre[s.kmer as usize];
            if s.p.size < s.min_occ as u64 {
                s.i += bwt.pre_len as i32;
                mb_bwt_set_intv(bwt, s.q[s.i as usize] as i32, &mut s.p);
                s.i -= 1;
            }
            mb_bwt_block_prefetch(bwt, s.p.x[0]);
            mb_bwt_block_prefetch(bwt, s.p.x[0] + s.p.size);
            s.stage += 1;
        } else if s.stage == 3 {
            if s.i < s.x {
                mb_bwt_block_prefetch(bwt, s.p.x[1]);
                mb_bwt_block_prefetch(bwt, s.p.x[1] + s.p.size);
                s.i = s.x + s.min_len;
                s.stage = 4;
            } else {
                se_one_step_back(bwt, s);
            }
        } else if s.stage == 4 {
            if s.i == s.en {
                s.p.info = (s.x as u64) << 32 | s.i as u64;
                mb_sai_v_push_reserved(&mut s.v, s.p);
                continue;
            } else {
                let c = 3 - s.q[s.i as usize] as i32;
                let mut ok = [mb_sai_t::default(); 4];
                if c >= 0 {
                    mb_bwt_extend_forward(bwt, &s.p, &mut ok);
                }
                if c >= 0 && ok[c as usize].size >= s.min_occ as u64 {
                    s.p = ok[c as usize];
                    s.i += 1;
                    mb_bwt_block_prefetch(bwt, s.p.x[1]);
                    mb_bwt_block_prefetch(bwt, s.p.x[1] + s.p.size);
                } else {
                    s.p.info = (s.x as u64) << 32 | s.i as u64;
                    mb_sai_v_push_reserved(&mut s.v, s.p);
                    if c < 0 {
                        s.x = s.i + 1;
                        s.stage = 1;
                    } else if !bwt.pre.is_empty() && s.i - s.x - 1 >= bwt.pre_len as i32 {
                        s.kmer = 0;
                        let mut i = 0;
                        while i < bwt.pre_len as i32 {
                            s.kmer = s.kmer << 2 | s.q[s.i as usize] as u32;
                            s.i -= 1;
                            i += 1;
                        }
                        mb_bwt_pre_prefetch(bwt, s.kmer);
                        s.stage = 5;
                    } else {
                        mb_bwt_set_intv(bwt, s.q[s.i as usize] as i32, &mut s.p);
                        s.i -= 1;
                        s.stage = 6;
                    }
                }
            }
        } else if s.stage == 6 {
            if s.i < s.x + 1 {
                s.x = s.i + 1;
                s.stage = 1;
            } else {
                se_one_step_back(bwt, s);
            }
        }
        tq_push(&mut tq, idx);
    }
}

/// # Safety
///
/// The entry must be in the backward-extension state built by the SMEM
/// search, and its query pointer must be readable at `s.i`.
#[inline(always)]
pub unsafe fn se_one_step_back_ref(bwt: &mb_bwt_t, s: &mut mb_smem_entry_ref) {
    let c = unsafe { smem_q_ref(s, s.i) } as usize;
    debug_assert!(c < 4);
    let child = mb_bwt_extend_back_one(bwt, &s.p, c);
    if child.size < s.min_occ as u64 {
        s.x = s.i + 1;
        s.stage = 1;
    } else {
        s.p = child;
        s.i -= 1;
        mb_bwt_block_prefetch(bwt, s.p.x[0]);
        mb_bwt_block_prefetch(bwt, s.p.x[0] + s.p.size);
    }
}

/// Find SMEMs for a batch of entries backed by raw pointers.
///
/// # Safety
///
/// See [`mb_bwt_smem_batch_ref_with_queue`].
pub unsafe fn mb_bwt_smem_batch_ref(km: (), bwt: &mb_bwt_t, n: i32, a: &mut [mb_smem_entry_ref]) {
    let mut tq = tiny_queue_t::default();
    unsafe { mb_bwt_smem_batch_ref_with_queue(km, bwt, n, a, &mut tq) };
}

/// Find SMEMs for a batch of entries while reusing scratch queue storage.
///
/// # Safety
///
/// `n` must be nonnegative and at most `a.len()`. In the first `n` entries,
/// `min_len` must be positive and `0 <= st <= en`. Each `q` must point to at
/// least `en` initialized query bytes, and each `v` must point to a live
/// `mb_sai_v` available for exclusive access through that pointer. The query
/// and output storage must remain valid throughout the call.
/// (`bwt.pre_len` is checked here: a value above `i32::MAX` with a non-empty
/// `bwt.pre` panics.)
pub unsafe fn mb_bwt_smem_batch_ref_with_queue(
    km: (),
    bwt: &mb_bwt_t,
    n: i32,
    a: &mut [mb_smem_entry_ref],
    tq: &mut tiny_queue_t,
) {
    // `pre_len` is a public field: a value above i32::MAX would wrap negative
    // and send the unchecked query reads below the buffer (UB). An empty `pre`
    // never uses it.
    let pre_len: i32 = if bwt.pre.is_empty() {
        0
    } else {
        i32::try_from(bwt.pre_len).expect("mb_bwt_t::pre_len exceeds i32::MAX")
    };
    tq_reset(km, tq, n);
    for i in 0..n {
        let s = unsafe { a.get_unchecked_mut(i as usize) };
        tq_push(tq, i);
        s.stage = 1;
        s.x = s.st;
        let sv = unsafe { &mut *s.v };
        if sv.m < 64 {
            sv.m = 64;
            sv.a.reserve(sv.m.saturating_sub(sv.a.capacity()));
            sv.m = sv.a.capacity();
        }
    }

    while tq.count > 0 {
        let idx = tq_shift(tq);
        let s = unsafe { a.get_unchecked_mut(idx as usize) };
        if s.stage == 1 {
            if s.en - s.x < s.min_len {
                continue;
            }
            let mut xn = -1;
            let mut i = s.x;
            while i < s.x + s.min_len {
                if unsafe { smem_q_ref(s, i) } > 3 {
                    xn = i;
                }
                i += 1;
            }
            if xn >= 0 {
                s.x = xn + 1;
            } else {
                s.i = s.x + s.min_len - 1;
                if !bwt.pre.is_empty() && s.min_len >= pre_len {
                    s.kmer = 0;
                    let mut i = 0;
                    while i < pre_len {
                        s.kmer = s.kmer << 2 | unsafe { smem_q_ref(s, s.i) } as u32;
                        s.i -= 1;
                        i += 1;
                    }
                    mb_bwt_pre_prefetch(bwt, s.kmer);
                    s.stage = 2;
                } else {
                    mb_bwt_set_intv(bwt, unsafe { smem_q_ref(s, s.i) } as i32, &mut s.p);
                    s.i -= 1;
                    s.stage = 3;
                }
            }
        } else if s.stage == 2 || s.stage == 5 {
            s.p = bwt.pre[s.kmer as usize];
            if s.p.size < s.min_occ as u64 {
                s.i += pre_len;
                mb_bwt_set_intv(bwt, unsafe { smem_q_ref(s, s.i) } as i32, &mut s.p);
                s.i -= 1;
            }
            mb_bwt_block_prefetch(bwt, s.p.x[0]);
            mb_bwt_block_prefetch(bwt, s.p.x[0] + s.p.size);
            s.stage += 1;
        } else if s.stage == 3 {
            if s.i < s.x {
                mb_bwt_block_prefetch(bwt, s.p.x[1]);
                mb_bwt_block_prefetch(bwt, s.p.x[1] + s.p.size);
                s.i = s.x + s.min_len;
                s.stage = 4;
            } else {
                unsafe { se_one_step_back_ref(bwt, s) };
            }
        } else if s.stage == 4 {
            if s.i == s.en {
                s.p.info = (s.x as u64) << 32 | s.i as u64;
                let sv = unsafe { &mut *s.v };
                mb_sai_v_push_reserved(sv, s.p);
                continue;
            } else {
                let c = 3 - unsafe { smem_q_ref(s, s.i) } as i32;
                if c >= 0 && {
                    let child = mb_bwt_extend_forward_one(bwt, &s.p, c as usize);
                    if child.size >= s.min_occ as u64 {
                        s.p = child;
                        true
                    } else {
                        false
                    }
                } {
                    s.i += 1;
                    mb_bwt_block_prefetch(bwt, s.p.x[1]);
                    mb_bwt_block_prefetch(bwt, s.p.x[1] + s.p.size);
                } else {
                    s.p.info = (s.x as u64) << 32 | s.i as u64;
                    let sv = unsafe { &mut *s.v };
                    mb_sai_v_push_reserved(sv, s.p);
                    if c < 0 {
                        s.x = s.i + 1;
                        s.stage = 1;
                    } else if !bwt.pre.is_empty() && s.i - s.x - 1 >= pre_len {
                        s.kmer = 0;
                        let mut i = 0;
                        while i < pre_len {
                            s.kmer = s.kmer << 2 | unsafe { smem_q_ref(s, s.i) } as u32;
                            s.i -= 1;
                            i += 1;
                        }
                        mb_bwt_pre_prefetch(bwt, s.kmer);
                        s.stage = 5;
                    } else {
                        mb_bwt_set_intv(bwt, unsafe { smem_q_ref(s, s.i) } as i32, &mut s.p);
                        s.i -= 1;
                        s.stage = 6;
                    }
                }
            }
        } else if s.stage == 6 {
            if s.i < s.x + 1 {
                s.x = s.i + 1;
                s.stage = 1;
            } else {
                unsafe { se_one_step_back_ref(bwt, s) };
            }
        }
        tq_push(tq, idx);
    }
}

/// Compute inverse CSA.
///
/// Original C static function `bwt_invPsi` from `minibwa/bwt.c:460`.
#[inline(always)]
pub fn bwt_invPsi(bwt: &mb_bwt_t, k: u64) -> u64 {
    if k == bwt.primary {
        return 0;
    }
    let x = k - (k > bwt.primary) as u64;
    let block = (((x >> 7) << 3) + 4 + ((x & 127) >> 5)) as usize;
    let c = ((bwt.data[block] >> ((x & 31) << 1)) & 3) as u8;
    bwt.L2[c as usize] + 1 + mb_bwt_rank11(bwt, k, c)
}

/// `bwt->bwt` and `bwt->occ` must be precalculated.
///
/// Original C global function `mb_bwt_gen_sa` from `minibwa/bwt.c:469`.
pub fn mb_bwt_gen_sa(bwt: &mut mb_bwt_t, sa_bit: u32) {
    let _ = try_mb_bwt_gen_sa(bwt, sa_bit);
}

/// [`mb_bwt_gen_sa`] that also checks the inverse-Psi walk ends at `primary`, as
/// it does for every valid BWT. A corrupt BWT (e.g. a damaged raw file, whose
/// counts are recomputed from the body and so look consistent) has several
/// cycles; the walk then leaves SA samples unset and the saved index would be
/// unusable. The check is O(1).
pub fn try_mb_bwt_gen_sa(bwt: &mut mb_bwt_t, sa_bit: u32) -> io::Result<()> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if crate::cpu_features::has_popcnt() {
        // SAFETY: the CPU supports popcnt (checked above).
        return unsafe { try_mb_bwt_gen_sa_popcnt(bwt, sa_bit) };
    }
    try_mb_bwt_gen_sa_impl(bwt, sa_bit)
}

/// `try_mb_bwt_gen_sa` compiled with hardware popcnt for the rank queries.
///
/// # Safety
/// The CPU must support popcnt.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "popcnt")]
unsafe fn try_mb_bwt_gen_sa_popcnt(bwt: &mut mb_bwt_t, sa_bit: u32) -> io::Result<()> {
    try_mb_bwt_gen_sa_impl(bwt, sa_bit)
}

#[inline(always)]
fn try_mb_bwt_gen_sa_impl(bwt: &mut mb_bwt_t, sa_bit: u32) -> io::Result<()> {
    assert!(!bwt.data.is_empty());
    drop(std::mem::take(&mut bwt.sa));
    bwt.sa_bit = sa_bit;
    bwt.n_sa = (bwt.seq_len + (1u64 << sa_bit)) >> sa_bit;
    bwt.sa = vec![0; bwt.n_sa as usize].into();

    let mut isa = 0u64;
    let mut sa = bwt.seq_len;
    let mask = (1u64 << sa_bit) - 1;
    let mut short_cycle = false;
    for step in 0..bwt.seq_len {
        if (isa & mask) == 0 {
            bwt.sa[(isa >> bwt.sa_bit) as usize] = sa;
        }
        sa = sa.wrapping_sub(1);
        isa = bwt_invPsi(bwt, isa);
        // A valid walk reaches `primary` only after the last step.
        short_cycle |= isa == bwt.primary && step + 1 < bwt.seq_len;
    }
    if (isa & mask) == 0 {
        bwt.sa[(isa >> bwt.sa_bit) as usize] = sa;
    }
    bwt.sa[0] = u64::MAX;
    if isa != bwt.primary || short_cycle {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "corrupt BWT: the inverse-Psi walk does not end at the primary row",
        ));
    }
    Ok(())
}

/// A valid BWT reaches a sampled row in at most `seq_len` inverse-Psi steps.
/// A crafted index whose inverse-Psi permutation has a cycle without a sampled
/// row would otherwise make the suffix-array lookup loop forever. There is no
/// way to recover a position from such an index, so stop with a clear message.
#[cold]
#[inline(never)]
fn inv_psi_cycle_without_sample(row: u64) -> ! {
    panic!(
        "corrupt BWT index: inverse-Psi walk from row {row} never reaches a sampled suffix-array row"
    );
}

/// Original C global function `mb_bwt_sa` from `minibwa/bwt.c:490`.
#[inline(always)]
pub fn mb_bwt_sa(bwt: &mb_bwt_t, mut k: u64) -> u64 {
    let mut sa = 0u64;
    let mask = (1u64 << bwt.sa_bit) - 1;
    while (k & mask) != 0 {
        sa += 1;
        if sa > bwt.seq_len {
            inv_psi_cycle_without_sample(k);
        }
        k = bwt_invPsi(bwt, k);
    }
    sa.wrapping_add(bwt.sa[(k >> bwt.sa_bit) as usize])
}

/// Original C global function `mb_bwt_sa_batch` from `minibwa/bwt.c:502`.
#[inline]
pub fn mb_bwt_sa_batch(km: (), bwt: &mb_bwt_t, n: i64, x: &mut [u64]) {
    let mut z = Vec::new();
    mb_bwt_sa_batch_with_scratch(km, bwt, n, x, &mut z);
}

#[inline]
pub fn mb_bwt_sa_batch_with_scratch(
    _km: (),
    bwt: &mb_bwt_t,
    n: i64,
    x: &mut [u64],
    z: &mut Vec<(u64, u64)>,
) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if crate::cpu_features::has_popcnt() {
        // SAFETY: the CPU supports popcnt (checked above).
        return unsafe { mb_bwt_sa_batch_with_scratch_popcnt(_km, bwt, n, x, z) };
    }
    mb_bwt_sa_batch_with_scratch_impl(_km, bwt, n, x, z)
}

/// `mb_bwt_sa_batch_with_scratch` compiled with hardware popcnt for the rank
/// queries.
///
/// # Safety
/// The CPU must support popcnt.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "popcnt")]
unsafe fn mb_bwt_sa_batch_with_scratch_popcnt(
    _km: (),
    bwt: &mb_bwt_t,
    n: i64,
    x: &mut [u64],
    z: &mut Vec<(u64, u64)>,
) {
    mb_bwt_sa_batch_with_scratch_impl(_km, bwt, n, x, z)
}

#[inline(always)]
fn mb_bwt_sa_batch_with_scratch_impl(
    _km: (),
    bwt: &mb_bwt_t,
    n: i64,
    x: &mut [u64],
    z: &mut Vec<(u64, u64)>,
) {
    if n <= 0 {
        return;
    }
    let x = &mut x[..usize::try_from(n).expect("suffix query count exceeds address space")];
    let mask = (1u64 << bwt.sa_bit) - 1;
    z.clear();
    z.reserve(x.len());
    for (i, &x_i) in x.iter().enumerate() {
        z.push((x_i, i as u64));
        if (x_i & mask) == 0 {
            let sa = &bwt.sa[(x_i >> bwt.sa_bit) as usize];
            crate::s2n_lite::_mm_prefetch(std::ptr::from_ref(sa).cast(), 3);
        } else {
            mb_bwt_block_prefetch(bwt, x_i);
        }
    }
    let mut step = 0u64;
    let mut r = z.len();
    while r > 0 {
        if step > bwt.seq_len {
            inv_psi_cycle_without_sample(z[0].0);
        }
        let r0 = r;
        r = 0;
        for i in 0..r0 {
            let zi = z[i];
            if (zi.0 & mask) == 0 {
                x[zi.1 as usize] = step.wrapping_add(bwt.sa[(zi.0 >> bwt.sa_bit) as usize]);
            } else {
                z[r] = zi;
                r += 1;
            }
        }
        for (row, _) in &mut z[..r] {
            let x_i = bwt_invPsi(bwt, *row);
            *row = x_i;
            if (x_i & mask) == 0 {
                let sa = &bwt.sa[(x_i >> bwt.sa_bit) as usize];
                crate::s2n_lite::_mm_prefetch(std::ptr::from_ref(sa).cast(), 3);
            } else {
                mb_bwt_block_prefetch(bwt, x_i);
            }
        }
        step += 1;
    }
}

/// Adapted from `kount` in ropebwt3.
///
/// Original C global function `mb_bwt_count_kmer` from `minibwa/bwt.c:543`.
pub fn mb_bwt_count_kmer(bwt: &mb_bwt_t, depth: i32, s: &mut [mb_sai_t]) {
    #[derive(Clone, Copy, Debug, Default)]
    struct count_pair64_t {
        p: mb_sai_t,
        d: i32,
        c: i32,
    }

    let mut stack = [count_pair64_t::default(); 64];
    let mut s_top = 0usize;
    let mut str_ = [0u8; 16];
    assert!(depth <= 15);
    for a in 0..4i32 {
        mb_bwt_set_intv(bwt, a, &mut stack[s_top].p);
        stack[s_top].d = 1;
        stack[s_top].c = a;
        s_top += 1;
    }
    while s_top > 0 {
        s_top -= 1;
        let top = stack[s_top];
        let mut ok = [mb_sai_t::default(); 4];
        if top.d > 0 {
            str_[(depth - top.d) as usize] = top.c as u8;
        }
        mb_bwt_extend_back(bwt, &top.p, &mut ok);
        for a in 0..4i32 {
            str_[(depth - top.d - 1) as usize] = a as u8;
            if top.d != depth - 1 {
                stack[s_top].p = ok[a as usize];
                stack[s_top].d = top.d + 1;
                stack[s_top].c = a;
                s_top += 1;
            } else {
                let mut x = 0u64;
                for i in 0..depth {
                    x |= (str_[i as usize] as u64) << (i * 2);
                }
                s[x as usize] = ok[a as usize];
            }
        }
    }
}

fn mb_bwt_count_kmer_uninit(bwt: &mb_bwt_t, depth: i32, s: &mut [std::mem::MaybeUninit<mb_sai_t>]) {
    #[derive(Clone, Copy, Debug, Default)]
    struct count_pair64_t {
        p: mb_sai_t,
        d: i32,
        c: i32,
    }

    let mut stack = [count_pair64_t::default(); 64];
    let mut s_top = 0usize;
    let mut str_ = [0u8; 16];
    assert!(depth <= 15);
    for a in 0..4i32 {
        mb_bwt_set_intv(bwt, a, &mut stack[s_top].p);
        stack[s_top].d = 1;
        stack[s_top].c = a;
        s_top += 1;
    }
    while s_top > 0 {
        s_top -= 1;
        let top = stack[s_top];
        let mut ok = [mb_sai_t::default(); 4];
        if top.d > 0 {
            str_[(depth - top.d) as usize] = top.c as u8;
        }
        mb_bwt_extend_back(bwt, &top.p, &mut ok);
        for a in 0..4i32 {
            str_[(depth - top.d - 1) as usize] = a as u8;
            if top.d != depth - 1 {
                stack[s_top].p = ok[a as usize];
                stack[s_top].d = top.d + 1;
                stack[s_top].c = a;
                s_top += 1;
            } else {
                let mut x = 0u64;
                for i in 0..depth {
                    x |= (str_[i as usize] as u64) << (i * 2);
                }
                s[x as usize].write(ok[a as usize]);
            }
        }
    }
}

/// Original C global function `mb_bwt_cache` from `minibwa/bwt.c:576`.
pub fn mb_bwt_cache(bwt: &mut mb_bwt_t, len: i32) {
    bwt.pre.clear();
    if bwt.seq_len == 0 {
        bwt.pre_len = 0;
        return;
    }
    bwt.pre_len = len as u32;
    let n = 1usize << (len * 2);
    let mut pre = Vec::<std::mem::MaybeUninit<mb_sai_t>>::with_capacity(n);
    let pre_slice = unsafe { std::slice::from_raw_parts_mut(pre.as_mut_ptr(), n) };
    mb_bwt_count_kmer_uninit(bwt, len, pre_slice);
    let ptr = pre.as_mut_ptr() as *mut mb_sai_t;
    let cap = pre.capacity();
    std::mem::forget(pre);
    let pre = unsafe { Vec::from_raw_parts(ptr, n, cap) };
    bwt.pre = pre;
}

/// Reads up to `size` bytes into `a` in 16 MiB requests and returns the number
/// of bytes read. Reading stops at end of input, on an error other than
/// `Interrupted`, or when `a` is full, so a `size` larger than `a` is not an
/// error.
///
/// Original C static function `read_huge` from `minibwa/bwt.c:588`.
pub fn read_huge<R: Read>(fp: &mut R, size: u64, a: &mut [u8]) -> u64 {
    let bufsize = 0x1000000usize;
    let end = usize::try_from(size).map_or(a.len(), |size| size.min(a.len()));
    let mut offset = 0usize;
    while offset < end {
        let x = bufsize.min(end - offset);
        match fp.read(&mut a[offset..offset + x]) {
            Ok(0) => break,
            Ok(n) => offset += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    offset as u64
}

fn read_huge_u64_vec<R: Read>(fp: &mut R, n: u64, size_checked: bool) -> Option<Vec<u64>> {
    let n = usize::try_from(n).ok()?;
    // SAFETY: u64 has no padding and every bit pattern is valid.
    #[allow(unused_mut)]
    let mut words: Vec<u64> = unsafe { crate::mapped_u64::read_pod_vec(fp, n, size_checked) }?;
    #[cfg(target_endian = "big")]
    for x in &mut words {
        *x = u64::from_le(*x);
    }
    Some(words)
}

fn valid_bwt_header(bwt: &mb_bwt_t) -> bool {
    bwt.seq_len <= BWT_CNT_MASK
        && bwt.primary <= bwt.seq_len
        && (bwt.primary != 0 || bwt.seq_len == 0)
        && bwt.L2.windows(2).all(|pair| pair[0] <= pair[1])
}

/// Cheap O(1) consistency check between the header and the occurrence
/// checkpoints: the trailing four words hold the per-base totals, which must
/// equal the `L2` differences, and the first 128-nt block must be exactly what
/// `mb_bwt_init_from_raw` writes for its bases (zero cumulative counts, and
/// the 8-bit first-half counts). This rejects header corruption (e.g. a
/// damaged `L2`) that would otherwise make backward-search intervals
/// underflow. Corruption further into the body is only caught by the full
/// `validate_bwt` (feature `validateinput`).
fn valid_bwt_totals(bwt: &mb_bwt_t) -> bool {
    let data = &bwt.data[..];
    if data.len() as u64 != bwt.data_len || data.len() < 4 {
        return false;
    }
    let totals = &data[data.len() - 4..];
    if (0..4).any(|c| totals[c] != bwt.L2[c + 1] - bwt.L2[c]) {
        return false;
    }
    if data.len() < 12 {
        return true; // empty BWT: only the totals block exists
    }
    let n_bases = bwt.seq_len.min(128);
    let mut first_half = [0u64; 4];
    for i in 0..n_bases.min(64) {
        first_half[((data[4 + (i / 32) as usize] >> ((i % 32) * 2)) & 3) as usize] += 1;
    }
    (0..4).all(|c| {
        let half = if n_bases > 64 { first_half[c] } else { 0 };
        data[c] == half << BWT_CNT_SHIFT
    })
}

fn expected_sa_count(bwt: &mb_bwt_t) -> Option<u64> {
    if bwt.sa_bit == u32::MAX {
        Some(0)
    } else if bwt.sa_bit < 64 {
        Some((bwt.seq_len >> bwt.sa_bit) + 1)
    } else {
        None
    }
}

#[cfg(feature = "validateinput")]
fn validate_bwt(bwt: &mb_bwt_t) -> Option<()> {
    let mut counts = [0; 4];
    for (block, words) in bwt.data.chunks_exact(8).enumerate() {
        let start = (block as u64) * 128;
        let n_bases = (bwt.seq_len - start).min(128);
        let mut first_half = [0; 4];
        let mut second_half = [0; 4];
        for i in 0..n_bases {
            let code = (words[4 + (i / 32) as usize] >> ((i % 32) * 2)) & 3;
            if i < 64 {
                first_half[code as usize] += 1;
            } else {
                second_half[code as usize] += 1;
            }
        }
        for base in 0..4 {
            let stored_half = if n_bases > 64 { first_half[base] } else { 0 };
            if words[base] != counts[base] | (stored_half << BWT_CNT_SHIFT) {
                return None;
            }
            counts[base] += first_half[base] + second_half[base];
        }
    }
    let final_counts = &bwt.data[bwt.data.len() - 4..];
    if final_counts != counts
        || !bwt
            .L2
            .windows(2)
            .zip(counts)
            .all(|(pair, count)| pair[1] - pair[0] == count)
    {
        return None;
    }
    if let Some((&first, remaining)) = bwt.sa.split_first() {
        if first != u64::MAX || remaining.iter().any(|&value| value >= bwt.seq_len) {
            return None;
        }
    }
    // With the checkpoints verified, inverse Psi is in range. For a valid BWT
    // it is a single cycle of length `seq_len + 1` through row 0 that ends at
    // `primary` (the row of suffix 0), and it visits every sampled row with
    // the suffix-array value `mb_bwt_gen_sa` stores there. A damaged
    // `primary` or SA sample breaks this; without the check a damaged
    // `primary` can make the SA lookup cycle (see `inv_psi_cycle_without_sample`).
    let mask = (bwt.sa_bit < 64).then(|| (1u64 << bwt.sa_bit) - 1);
    let mut isa = 0u64;
    let mut sa = bwt.seq_len;
    for _ in 0..bwt.seq_len {
        sa -= 1;
        isa = bwt_invPsi(bwt, isa);
        if isa == 0 || isa > bwt.seq_len {
            return None;
        }
        if let Some(mask) = mask {
            if isa & mask == 0 && bwt.sa[(isa >> bwt.sa_bit) as usize] != sa {
                return None;
            }
        }
    }
    if isa != bwt.primary {
        return None;
    }
    Some(())
}

/// Original C global function `mb_bwt_load_raw` from `minibwa/bwt.c:600`.
pub fn mb_bwt_load_raw<P: AsRef<Path>>(fn_: P) -> Option<mb_bwt_t> {
    let mut fp = File::open(c_path(fn_)).ok()?;
    let file_len = fp.metadata().ok()?.len();
    let mut hdr = [0u8; 40];
    fp.read_exact(&mut hdr).ok()?;
    let word = |i: usize| u64::from_le_bytes(hdr[i * 8..i * 8 + 8].try_into().unwrap());
    let primary = word(0);
    let len = word(4);
    let raw_bytes = len.div_ceil(16).checked_mul(4)?;
    if len > BWT_CNT_MASK
        || primary > len
        || (primary == 0 && len != 0)
        || raw_bytes > file_len.checked_sub(40)?
    {
        return None;
    }
    let mut raw = Vec::new();
    let raw_bytes = usize::try_from(raw_bytes).ok()?;
    raw.try_reserve_exact(raw_bytes).ok()?;
    raw.resize(raw_bytes, 0);
    fp.read_exact(&mut raw).ok()?;
    let bwt = mb_bwt_init_from_raw(0, &raw, len, primary);
    #[cfg(feature = "validateinput")]
    if (1..=4).any(|i| bwt.L2[i] != word(i)) {
        return None;
    }
    Some(bwt)
}

/// Save a packed BWT, reporting any open, write or flush error.
pub fn try_mb_bwt_save<P: AsRef<Path>>(fn_: P, bwt: &mb_bwt_t) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "inconsistent BWT dimensions");
    let data_len = usize::try_from(bwt.data_len).map_err(|_| invalid())?;
    let data = bwt.data.get(..data_len).ok_or_else(invalid)?;
    let n_sa = usize::try_from(bwt.n_sa).map_err(|_| invalid())?;
    let sa = bwt.sa.get(..n_sa).ok_or_else(invalid)?;
    let mut fp = File::create(c_path(fn_))?;
    fp.write_all(MB_MAGIC)?;
    fp.write_all(&bwt.sa_bit.to_le_bytes())?;
    fp.write_all(&bwt.primary.to_le_bytes())?;
    for count in &bwt.L2[1..] {
        fp.write_all(&count.to_le_bytes())?;
    }
    write_u64_slice_le(&mut fp, data)?;
    fp.write_all(&bwt.n_sa.to_le_bytes())?;
    write_u64_slice_le(&mut fp, sa)?;
    fp.flush()
}

/// Original C global function `mb_bwt_save` from `minibwa/bwt.c:622`.
pub fn mb_bwt_save<P: AsRef<Path>>(fn_: P, bwt: &mb_bwt_t) -> i32 {
    if try_mb_bwt_save(fn_, bwt).is_ok() {
        0
    } else {
        -1
    }
}

fn write_u64_slice_le<W: Write>(writer: &mut W, words: &[u64]) -> std::io::Result<()> {
    #[cfg(target_endian = "little")]
    {
        let bytes = unsafe {
            std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words))
        };
        writer.write_all(bytes)
    }
    #[cfg(not(target_endian = "little"))]
    {
        for &word in words {
            writer.write_all(&word.to_le_bytes())?;
        }
        Ok(())
    }
}

/// Original C global function `mb_bwt_load` from `minibwa/bwt.c:639`.
pub fn mb_bwt_load<P: AsRef<Path>>(fn_: P) -> Option<mb_bwt_t> {
    let mut fp = File::open(c_path(fn_)).ok()?;
    let mut magic = [0u8; 4];
    fp.read_exact(&mut magic).ok()?;
    if &magic != MB_MAGIC {
        return None;
    }
    let mut sa_bit_buf = [0u8; 4];
    fp.read_exact(&mut sa_bit_buf).ok()?;
    let mut x = [0u8; 40];
    fp.read_exact(&mut x).ok()?;
    let mut bwt = mb_bwt_init();
    bwt.sa_bit = u32::from_le_bytes(sa_bit_buf);
    bwt.primary = u64::from_le_bytes(x[0..8].try_into().unwrap());
    for i in 1..5usize {
        let start = i * 8;
        bwt.L2[i] = u64::from_le_bytes(x[start..start + 8].try_into().unwrap());
    }
    bwt.seq_len = bwt.L2[4];
    if !valid_bwt_header(&bwt) {
        return None;
    }
    bwt.data_len = mb_bwt_data_len(bwt.seq_len);
    let expected_n_sa = expected_sa_count(&bwt)?;
    let expected_bytes = 56 + 8 * (bwt.data_len + expected_n_sa);
    let metadata = fp.metadata().ok()?;
    let size_checked = metadata.is_file();
    if size_checked && metadata.len() < expected_bytes {
        return None;
    }
    bwt.data = read_huge_u64_vec(&mut fp, bwt.data_len, size_checked)?.into();
    let mut n_sa = [0u8; 8];
    fp.read_exact(&mut n_sa).ok()?;
    bwt.n_sa = u64::from_le_bytes(n_sa);
    if bwt.n_sa != expected_n_sa {
        return None;
    }
    if bwt.n_sa > 0 {
        bwt.sa = read_huge_u64_vec(&mut fp, bwt.n_sa, size_checked)?.into();
    }
    if !valid_bwt_totals(&bwt) {
        return None;
    }
    #[cfg(feature = "validateinput")]
    validate_bwt(&bwt)?;
    Some(bwt)
}

/// Original C global function `mb_bwt_mmap` from `minibwa/bwt.c`.
pub fn mb_bwt_load_mmap<P: AsRef<Path>>(fn_: P, preload: i32) -> Option<mb_bwt_t> {
    #[cfg(all(unix, not(target_arch = "wasm32"), target_endian = "little"))]
    {
        use crate::mapped_u64::{mapped_u64_slice, mmap_file};
        use std::sync::Arc;

        let map = mmap_file(c_path(fn_), preload)?;
        let bytes = map.as_bytes();
        if bytes.len() < 56 || &bytes[..4] != MB_MAGIC {
            return None;
        }
        let mut bwt = mb_bwt_init();
        bwt.sa_bit = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        bwt.primary = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        for i in 1..5usize {
            let start = 8 + i * 8;
            bwt.L2[i] = u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap());
        }
        bwt.seq_len = bwt.L2[4];
        if !valid_bwt_header(&bwt) {
            return None;
        }
        bwt.data_len = mb_bwt_data_len(bwt.seq_len);
        let data_off = 48usize;
        let data_len = usize::try_from(bwt.data_len).ok()?;
        let n_sa_off = data_off.checked_add(data_len.checked_mul(8)?)?;
        let sa_off = n_sa_off.checked_add(8)?;
        bwt.n_sa = u64::from_le_bytes(bytes.get(n_sa_off..sa_off)?.try_into().unwrap());
        if bwt.n_sa != expected_sa_count(&bwt)? {
            return None;
        }
        bwt.data = mapped_u64_slice(Arc::clone(&map), data_off, data_len)?;
        if bwt.n_sa > 0 {
            bwt.sa = mapped_u64_slice(map, sa_off, usize::try_from(bwt.n_sa).ok()?)?;
        }
        if !valid_bwt_totals(&bwt) {
            return None;
        }
        #[cfg(feature = "validateinput")]
        validate_bwt(&bwt)?;
        Some(bwt)
    }
    #[cfg(not(all(unix, not(target_arch = "wasm32"), target_endian = "little")))]
    {
        let _ = preload;
        mb_bwt_load(fn_)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "pre_len exceeds i32::MAX")]
    fn smem_batch_ref_rejects_wrapping_pre_len() {
        let raw: Vec<u8> = (0..257).map(|i| ((i * 7 + i / 3) & 3) as u8).collect();
        let mut bwt = mb_bwt_init_from_raw(1, &raw, raw.len() as u64, 73);
        mb_bwt_cache(&mut bwt, 2);
        bwt.pre_len = u32::MAX;
        let q = [0u8, 1, 2, 3];
        let mut v = mb_sai_v::default();
        let mut e = mb_smem_entry_ref {
            q: q.as_ptr(),
            v: &mut v,
            st: 0,
            en: 4,
            min_len: 1,
            min_occ: 1,
            stage: 0,
            x: 0,
            i: 0,
            kmer: 0,
            p: mb_sai_t::default(),
        };
        unsafe { mb_bwt_smem_batch_ref((), &bwt, 1, std::slice::from_mut(&mut e)) };
    }

    #[test]
    fn sai_v_push_handles_inconsistent_public_fields() {
        // n > len with no spare capacity: must not write past the allocation.
        let mut v = mb_sai_v {
            n: 100,
            m: 100,
            a: Vec::with_capacity(100),
        };
        let x = mb_sai_t {
            x: [1, 2],
            size: 3,
            info: 4,
        };
        mb_sai_v_push_reserved(&mut v, x);
        assert_eq!(v.n, 101);
        assert_eq!(v.a.len(), 101);
        assert_eq!(v.a[100], x);
        // n < len overwrites in place.
        v.n = 5;
        mb_sai_v_push_reserved(&mut v, x);
        assert_eq!((v.n, v.a.len(), v.a[5]), (6, 101, x));
        assert!(v.m >= v.a.capacity());
    }

    #[test]
    fn rank_matches_bruteforce_for_constructed_byte_bwt() {
        let raw: Vec<u8> = (0..257).map(|i| ((i * 7 + i / 3) & 3) as u8).collect();
        let primary = 73;
        let bwt = mb_bwt_init_from_raw(1, &raw, raw.len() as u64, primary);

        for k in 0..=raw.len() as u64 + 1 {
            let mut cnt = [0u64; 4];
            mb_bwt_rank1a(&bwt, k, &mut cnt);
            for c in 0..4u8 {
                let mut brute = 0u64;
                for j in 0..k {
                    if j == primary {
                        continue;
                    }
                    let z = j - (j > primary) as u64;
                    if raw[z as usize] == c {
                        brute += 1;
                    }
                }
                assert_eq!(mb_bwt_rank11(&bwt, k, c), brute, "rank11 k={k} c={c}");
                assert_eq!(cnt[c as usize], brute, "rank1a k={k} c={c}");
            }
        }
    }

    #[test]
    fn rank2_matches_two_rank1_queries() {
        let raw: Vec<u8> = (0..513).map(|i| ((i * 5 + i / 11) & 3) as u8).collect();
        let bwt = mb_bwt_init_from_raw(1, &raw, raw.len() as u64, 211);

        for &(k, l) in &[
            (0, 0),
            (0, 1),
            (1, 2),
            (31, 32),
            (63, 65),
            (65, 16),
            (50, 20),
            (2, 1),
            (1, 0),
            (128, 191),
            (211, 212),
            (212, 211),
            (212, 320),
            (500, 514),
        ] {
            let mut cntk = [0u64; 4];
            let mut cntl = [0u64; 4];
            let mut expect_k = [0u64; 4];
            let mut expect_l = [0u64; 4];
            mb_bwt_rank2a(&bwt, k, l, &mut cntk, &mut cntl);
            mb_bwt_rank1a(&bwt, k, &mut expect_k);
            mb_bwt_rank1a(&bwt, l, &mut expect_l);
            assert_eq!(cntk, expect_k, "k={k} l={l}");
            assert_eq!(cntl, expect_l, "k={k} l={l}");
        }
    }

    #[test]
    fn empty_bwt_ranks_exclude_the_sentinel() {
        let bwt = mb_bwt_init_from_raw(1, &[], 0, 0);
        let mut first = [1; 4];
        mb_bwt_rank1a(&bwt, 1, &mut first);
        assert_eq!(first, [0; 4]);
        for (k, l) in [(0, 1), (1, 0), (1, 1)] {
            let mut first = [1; 4];
            let mut second = [2; 4];
            mb_bwt_rank2a(&bwt, k, l, &mut first, &mut second);
            assert_eq!(first, [0; 4]);
            assert_eq!(second, [0; 4]);
        }
    }

    #[test]
    fn adjacent_ranks_at_a_terminal_primary_exclude_the_sentinel() {
        let raw = [3; 128];
        let bwt = mb_bwt_init_from_raw(1, &raw, 128, 128);
        let mut lower = [0; 4];
        let mut upper = [0; 4];
        mb_bwt_rank2a(&bwt, 128, 129, &mut lower, &mut upper);
        assert_eq!(lower, [0, 0, 0, 128]);
        assert_eq!(upper, lower);
    }

    #[test]
    fn real_chrM_index_rank_vectors_are_self_consistent() {
        let bytes = std::fs::read("minibwa/chrM-human.mbw").expect("read chrM-human.mbw");
        assert_eq!(&bytes[0..4], b"MBW\x02");
        let sa_bit = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let primary = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let mut bwt = mb_bwt_init();
        bwt.sa_bit = sa_bit;
        bwt.primary = primary;
        for i in 1..5usize {
            let start = 16 + (i - 1) * 8;
            bwt.L2[i] = u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap());
        }
        bwt.seq_len = bwt.L2[4];
        bwt.data_len = mb_bwt_data_len(bwt.seq_len);
        let data_start = 48usize;
        bwt.data = U64Storage::with_capacity(bwt.data_len as usize);
        for i in 0..bwt.data_len as usize {
            let start = data_start + i * 8;
            bwt.data.push(u64::from_le_bytes(
                bytes[start..start + 8].try_into().unwrap(),
            ));
        }

        for &k in &[
            0,
            1,
            17,
            63,
            64,
            65,
            127,
            128,
            129,
            primary,
            primary + 1,
            bwt.seq_len,
            bwt.seq_len + 1,
        ] {
            let mut cnt = [0u64; 4];
            mb_bwt_rank1a(&bwt, k, &mut cnt);
            for c in 0..4u8 {
                assert_eq!(
                    cnt[c as usize],
                    mb_bwt_rank11(&bwt, k, c),
                    "real k={k} c={c}"
                );
            }
        }
    }

    #[test]
    fn batched_smem_matches_repeated_single_smem_on_real_read() {
        let bytes = std::fs::read("minibwa/chrM-human.mbw").expect("read chrM-human.mbw");
        assert_eq!(&bytes[0..4], b"MBW\x02");
        let mut bwt = mb_bwt_init();
        bwt.sa_bit = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        bwt.primary = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        for i in 1..5usize {
            let start = 16 + (i - 1) * 8;
            bwt.L2[i] = u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap());
        }
        bwt.seq_len = bwt.L2[4];
        bwt.data_len = mb_bwt_data_len(bwt.seq_len);
        for i in 0..bwt.data_len as usize {
            let start = 48 + i * 8;
            bwt.data.push(u64::from_le_bytes(
                bytes[start..start + 8].try_into().unwrap(),
            ));
        }

        let read = b"ACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC";
        let q: Vec<u8> = read
            .iter()
            .map(|&b| match b {
                b'A' | b'a' => 0,
                b'C' | b'c' => 1,
                b'G' | b'g' => 2,
                b'T' | b't' => 3,
                _ => 4,
            })
            .collect();
        let mut x = 0i64;
        let mut single = Vec::new();
        while x < q.len() as i64 {
            let mut p = mb_sai_t::default();
            x = mb_bwt_smem(&bwt, q.len() as u32, &q, x, 19, 1, &mut p);
            if p.size > 0 {
                single.push(p);
            }
        }

        let mut entries = [mb_smem_entry_t {
            min_len: 19,
            min_occ: 1,
            st: 0,
            en: q.len() as i32,
            q,
            v: mb_sai_v::default(),
            stage: 0,
            x: 0,
            i: 0,
            kmer: 0,
            p: mb_sai_t::default(),
        }];
        mb_bwt_smem_batch((), &bwt, 1, &mut entries);
        assert_eq!(entries[0].v.a, single);
        assert_eq!(entries[0].v.n, single.len());
    }

    #[test]
    fn load_save_roundtrip_preserves_real_chrM_index() {
        let bwt = mb_bwt_load("minibwa/chrM-human.mbw").expect("load chrM-human.mbw");
        let path = std::env::temp_dir().join("minibwa-rs-roundtrip.mbw");
        assert_eq!(mb_bwt_save(&path, &bwt), 0);
        let loaded = mb_bwt_load(&path).expect("reload saved BWT");
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded.primary, bwt.primary);
        assert_eq!(loaded.L2, bwt.L2);
        assert_eq!(loaded.seq_len, bwt.seq_len);
        assert_eq!(loaded.data_len, bwt.data_len);
        assert_eq!(loaded.data, bwt.data);
        assert_eq!(loaded.sa_bit, bwt.sa_bit);
        assert_eq!(loaded.n_sa, bwt.n_sa);
        assert_eq!(loaded.sa, bwt.sa);
    }

    #[test]
    fn mmap_load_matches_owned_bwt_loader() {
        let owned = mb_bwt_load("minibwa/chrM-human.mbw").expect("load owned BWT");
        let mapped = mb_bwt_load_mmap("minibwa/chrM-human.mbw", 0).expect("load mmap BWT");
        assert_eq!(mapped.primary, owned.primary);
        assert_eq!(mapped.L2, owned.L2);
        assert_eq!(mapped.seq_len, owned.seq_len);
        assert_eq!(mapped.data, owned.data);
        assert_eq!(mapped.sa_bit, owned.sa_bit);
        assert_eq!(mapped.n_sa, owned.n_sa);
        assert_eq!(mapped.sa, owned.sa);
        #[cfg(all(unix, not(target_arch = "wasm32"), target_endian = "little"))]
        {
            assert!(mapped.data.is_mapped());
            assert!(mapped.sa.is_mapped());
        }
    }

    #[test]
    fn public_file_helpers_stop_paths_at_embedded_nul_like_c() {
        let bwt = mb_bwt_load("minibwa/chrM-human.mbw").expect("load chrM-human.mbw");
        let dir =
            std::env::temp_dir().join(format!("minibwa-rs-bwt-api-nul-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let mbw = dir.join("out.mbw");
        let mbw_arg = format!("{}\0hidden", mbw.to_string_lossy());
        assert_eq!(mb_bwt_save(mbw_arg.clone(), &bwt), 0);
        let loaded = mb_bwt_load(mbw_arg).expect("load NUL-suffixed BWT path");
        assert_eq!(loaded.primary, bwt.primary);
        assert_eq!(loaded.L2, bwt.L2);
        assert!(mbw.exists());

        let raw = dir.join("raw.bwt");
        {
            let mut fp = File::create(&raw).expect("create raw bwt");
            // The raw BWA format packs the bases T, A, C, G in one u32.
            for field in [1u64, 1, 2, 3, 4] {
                fp.write_all(&field.to_le_bytes()).unwrap();
            }
            fp.write_all(&0xc600_0000u32.to_le_bytes()).unwrap();
        }
        let raw_arg = format!("{}\0hidden", raw.to_string_lossy());
        assert!(mb_bwt_load_raw(raw_arg).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn save_returns_post_open_write_errors() {
        if !std::path::Path::new("/dev/full").exists() {
            return;
        }
        let mut bwt = mb_bwt_init_from_raw(1, &[0, 1, 2, 3], 4, 2);
        bwt.sa_bit = u32::MAX;
        assert!(try_mb_bwt_save("/dev/full", &bwt).is_err());
        assert_eq!(mb_bwt_save("/dev/full", &bwt), -1);
    }

    #[test]
    fn load_rejects_truncated_bwt_and_suffix_samples() {
        let path =
            std::env::temp_dir().join(format!("minibwa-rs-short-mbw-{}.mbw", std::process::id()));
        let mut bwt = mb_bwt_init_from_raw(1, &[3, 0, 1, 2], 4, 1);
        mb_bwt_gen_sa(&mut bwt, 1);
        assert_eq!(mb_bwt_save(&path, &bwt), 0);
        let full = std::fs::read(&path).unwrap();
        assert!(mb_bwt_load(&path).is_some());
        for len in [48, 56, full.len() - 1] {
            std::fs::write(&path, &full[..len]).unwrap();
            assert!(mb_bwt_load(&path).is_none());
            assert!(mb_bwt_load_mmap(&path, 0).is_none());
        }
        let _ = std::fs::remove_file(&path);
    }

    /// A genuine BWT of a pseudo-random text of `n` bases, built by sorting
    /// the suffixes of `text$` naively.
    fn naive_bwt(n: usize) -> mb_bwt_t {
        let text: Vec<u8> = (0..n as u32)
            .map(|i| ((i * 7 + i / 5 + i * i / 3) & 3) as u8)
            .collect();
        let mut sa: Vec<usize> = (0..=n).collect();
        sa.sort_by(|&a, &b| text[a..].cmp(&text[b..]));
        let primary = sa.iter().position(|&x| x == 0).unwrap() as u64;
        let raw: Vec<u8> = sa
            .iter()
            .filter(|&&x| x != 0)
            .map(|&x| text[x - 1])
            .collect();
        mb_bwt_init_from_raw(1, &raw, n as u64, primary)
    }

    #[test]
    fn load_rejects_header_inconsistent_with_checkpoint_totals() {
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-bad-mbw-totals-{}.mbw",
            std::process::id()
        ));
        let mut bwt = naive_bwt(300);
        mb_bwt_gen_sa(&mut bwt, 2);
        assert_eq!(mb_bwt_save(&path, &bwt), 0);
        let full = std::fs::read(&path).unwrap();
        assert!(mb_bwt_load(&path).is_some());
        assert!(mb_bwt_load_mmap(&path, 0).is_some());
        let word = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
        // L2[1] (bytes 16..24) bumped while keeping L2 ordered: used to panic
        // with an interval underflow in mb_bwt_cache.
        let mut bad = full.clone();
        let l2_1 = word(&bad, 16) + 1;
        assert!(l2_1 <= word(&bad, 24));
        bad[16..24].copy_from_slice(&l2_1.to_le_bytes());
        // First-block half counts (top byte of data[1]) and cumulative counts.
        let mut bad_half = full.clone();
        bad_half[63] ^= 0x23;
        let mut bad_cum = full.clone();
        bad_cum[48] ^= 1;
        // Trailing per-base totals (last data word before n_sa).
        let mut bad_tot = full.clone();
        let tot_off = 48 + 8 * (bwt.data_len as usize - 1);
        bad_tot[tot_off] ^= 1;
        for contents in [bad, bad_half, bad_cum, bad_tot] {
            std::fs::write(&path, contents).unwrap();
            assert!(mb_bwt_load(&path).is_none());
            assert!(mb_bwt_load_mmap(&path, 0).is_none());
        }
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(feature = "validateinput")]
    #[test]
    fn validateinput_rejects_wrong_primary_and_sa_samples() {
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-bad-mbw-primary-{}.mbw",
            std::process::id()
        ));
        let mut bwt = naive_bwt(300);
        mb_bwt_gen_sa(&mut bwt, 2);
        assert_eq!(mb_bwt_save(&path, &bwt), 0);
        let full = std::fs::read(&path).unwrap();
        assert!(mb_bwt_load(&path).is_some());
        let mut bad_primary = full.clone();
        let primary = bwt.primary
            + if bwt.primary < bwt.seq_len {
                1
            } else {
                -1i64 as u64
            };
        bad_primary[8..16].copy_from_slice(&primary.to_le_bytes());
        let mut bad_sa = full.clone();
        let sa1 = 48 + 8 * bwt.data_len as usize + 8 + 8;
        let v = u64::from_le_bytes(bad_sa[sa1..sa1 + 8].try_into().unwrap());
        bad_sa[sa1..sa1 + 8].copy_from_slice(&((v + 1) % bwt.seq_len).to_le_bytes());
        for contents in [bad_primary, bad_sa] {
            std::fs::write(&path, contents).unwrap();
            assert!(mb_bwt_load(&path).is_none());
            assert!(mb_bwt_load_mmap(&path, 0).is_none());
        }
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(feature = "validateinput")]
    #[test]
    fn validateinput_rejects_incorrect_bwt_checkpoints() {
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-bad-mbw-checkpoint-{}.mbw",
            std::process::id()
        ));
        let bwt = mb_bwt_init_from_raw(1, &[3, 0, 1, 2], 4, 1);
        assert_eq!(mb_bwt_save(&path, &bwt), 0);
        let mut contents = std::fs::read(&path).unwrap();
        contents[48] = 1;
        std::fs::write(&path, contents).unwrap();
        assert!(mb_bwt_load(&path).is_none());
        assert!(mb_bwt_load_mmap(&path, 0).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn inverse_psi_at_the_sentinel_does_not_read_past_a_full_block() {
        let bwt = mb_bwt_init_from_raw(1, &[3; 128], 128, 128);
        assert_eq!(bwt_invPsi(&bwt, 128), 0);
    }

    #[test]
    fn init_from_raw_empty_input_returns_zero_filled_bwt() {
        let bwt = mb_bwt_init_from_raw(1, &[], 0, 0);
        assert_eq!(bwt.seq_len, 0);
        assert_eq!(bwt.data_len, mb_bwt_data_len(0));
        assert_eq!(bwt.data, vec![0; bwt.data_len as usize]);
        assert_eq!(bwt.L2, [0; 5]);
    }

    #[test]
    fn load_rejects_mbw_with_wrong_sa_sample_count() {
        let mut bwt = mb_bwt_init_from_raw(1, &[0, 1, 2, 3], 4, 2);
        mb_bwt_gen_sa(&mut bwt, 1);
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-wrong-sa-count-{}.mbw",
            std::process::id()
        ));
        assert_eq!(mb_bwt_save(&path, &bwt), 0);
        let mut bytes = std::fs::read(&path).expect("read saved BWT");
        let n_sa_off = 4 + 4 + 40 + bwt.data_len as usize * 8;
        let wrong_n_sa = (bwt.n_sa + 1).to_le_bytes();
        bytes[n_sa_off..n_sa_off + 8].copy_from_slice(&wrong_n_sa);
        std::fs::write(&path, bytes).expect("write corrupted BWT");
        assert!(mb_bwt_load(&path).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn generated_sa_matches_stored_real_chrM_sa() {
        let mut generated = mb_bwt_load("minibwa/chrM-human.mbw").expect("load chrM-human.mbw");
        let stored_sa = generated.sa.clone();
        let sa_bit = generated.sa_bit;
        mb_bwt_gen_sa(&mut generated, sa_bit);
        assert_eq!(generated.sa, stored_sa);
    }

    #[test]
    fn sa_batch_matches_single_sa_queries_on_real_chrM() {
        let bwt = mb_bwt_load("minibwa/chrM-human.mbw").expect("load chrM-human.mbw");
        let mut xs = vec![
            0,
            1,
            2,
            15,
            16,
            17,
            63,
            64,
            65,
            bwt.primary.saturating_sub(1),
            bwt.primary,
            bwt.primary + 1,
            bwt.seq_len,
        ];
        let expected: Vec<u64> = xs.iter().map(|&x| mb_bwt_sa(&bwt, x)).collect();
        mb_bwt_sa_batch((), &bwt, xs.len() as i64, &mut xs);
        assert_eq!(xs, expected);
    }

    /// Finds a raw BWT whose inverse-Psi permutation has a cycle that avoids
    /// row 0, the only sampled row when `sa_bit` exceeds the length.
    fn bwt_with_unsampled_inv_psi_cycle() -> (mb_bwt_t, u64) {
        for code in 0u32..(1 << 12) {
            let raw: Vec<u8> = (0..6).map(|i| ((code >> (2 * i)) & 3) as u8).collect();
            for primary in 1..=raw.len() as u64 {
                let mut bwt = mb_bwt_init_from_raw(1, &raw, raw.len() as u64, primary);
                bwt.sa_bit = 4;
                bwt.n_sa = (bwt.seq_len + (1u64 << bwt.sa_bit)) >> bwt.sa_bit;
                bwt.sa = vec![u64::MAX; bwt.n_sa as usize].into();
                for start in 1..=bwt.seq_len {
                    let mut k = start;
                    let mut reached = false;
                    for _ in 0..=bwt.seq_len + 1 {
                        if k == 0 {
                            reached = true;
                            break;
                        }
                        k = bwt_invPsi(&bwt, k);
                    }
                    if !reached {
                        return (bwt, start);
                    }
                }
            }
        }
        panic!("no BWT with an unsampled inverse-Psi cycle found");
    }

    #[test]
    fn sa_lookup_stops_on_inv_psi_cycle_without_sample() {
        let (bwt, row) = bwt_with_unsampled_inv_psi_cycle();
        let single = std::panic::catch_unwind(|| mb_bwt_sa(&bwt, row));
        let message = single.expect_err("cycle must not return a position");
        let message = message.downcast_ref::<String>().expect("panic message");
        assert!(message.contains("corrupt BWT index"), "{message}");

        let batch = std::panic::catch_unwind(|| {
            let mut xs = vec![0, row];
            mb_bwt_sa_batch((), &bwt, 2, &mut xs);
        });
        assert!(batch.is_err());
    }

    #[test]
    fn unsized_input_with_lying_length_stops_at_end_of_input() {
        // 64 GiB claimed, 24 bytes present: chunks grow only as data arrives.
        let data: Vec<u8> = (0..24).collect();
        let mut short = std::io::Cursor::new(data.clone());
        assert_eq!(read_huge_u64_vec(&mut short, 1 << 33, false), None);

        let expected: Vec<u64> = (0..3)
            .map(|i| u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap()))
            .collect();
        for size_checked in [false, true] {
            let mut exact = std::io::Cursor::new(data.clone());
            assert_eq!(read_huge_u64_vec(&mut exact, 3, size_checked), Some(expected.clone()));
        }
    }

    #[test]
    fn read_huge_tolerates_short_buffers_and_interrupts() {
        struct Interrupting<'a>(&'a [u8], bool);
        impl Read for Interrupting<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let n = buf.len().min(self.0.len()).min(3);
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let src: Vec<u8> = (0..10).collect();
        let mut a = [0u8; 8];
        assert_eq!(read_huge(&mut Interrupting(&src, false), 100, &mut a), 8);
        assert_eq!(a[..], src[..8]);
        let mut b = [0u8; 16];
        assert_eq!(read_huge(&mut Interrupting(&src, false), 100, &mut b), 10);
        assert_eq!(read_huge(&mut Interrupting(&src, false), 4, &mut b), 4);
    }

    #[test]
    fn kmer_cache_matches_direct_kmer_counting() {
        let mut bwt = mb_bwt_load("minibwa/chrM-human.mbw").expect("load chrM-human.mbw");
        let mut expected = vec![mb_sai_t::default(); 1usize << 6];
        mb_bwt_count_kmer(&bwt, 3, &mut expected);
        mb_bwt_cache(&mut bwt, 3);
        assert_eq!(bwt.pre_len, 3);
        assert_eq!(bwt.pre, expected);
    }

    #[test]
    fn load_raw_matches_init_from_word_packed_raw() {
        let raw_bases: Vec<u8> = (0..201).map(|i| ((i * 13 + 1) & 3) as u8).collect();
        let mut packed = vec![0u8; ((raw_bases.len() + 15) / 16) * 4];
        for (i, &base) in raw_bases.iter().enumerate() {
            let word = i >> 4;
            let shift = ((!i & 0xf) << 1) as u32;
            let mut val = u32::from_le_bytes(packed[word * 4..word * 4 + 4].try_into().unwrap());
            val |= (base as u32) << shift;
            packed[word * 4..word * 4 + 4].copy_from_slice(&val.to_le_bytes());
        }
        let expected = mb_bwt_init_from_raw(0, &packed, raw_bases.len() as u64, 37);
        let path = std::env::temp_dir().join("minibwa-rs-raw.mbw");
        {
            let mut fp = File::create(&path).expect("create raw BWT");
            fp.write_all(&37u64.to_le_bytes()).unwrap();
            fp.write_all(&expected.L2[1].to_le_bytes()).unwrap();
            fp.write_all(&expected.L2[2].to_le_bytes()).unwrap();
            fp.write_all(&expected.L2[3].to_le_bytes()).unwrap();
            fp.write_all(&expected.L2[4].to_le_bytes()).unwrap();
            fp.write_all(&packed).unwrap();
        }
        let loaded = mb_bwt_load_raw(&path).expect("load raw BWT");
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded, expected);
    }
}
