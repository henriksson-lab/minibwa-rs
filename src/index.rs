#![allow(unused_variables, dead_code, non_snake_case)]

use crate::bwt::{
    mb_bwt_gen_sa, mb_bwt_init_from_raw, mb_bwt_load, mb_bwt_load_raw, mb_bwt_t, try_mb_bwt_save,
};
use crate::bwtgen::mb_bwtgen;
use crate::ketopt::{ketopt, ko_longopt_t, KETOPT_INIT};
use crate::kommon::{kom_atoi, kom_atol, kom_parse_num};
use crate::l2bit::{
    l2b_get0, l2b_load, l2b_t, try_l2b_import, try_l2b_save, try_l2b_save_pac,
    try_l2b_save_pac_meth,
};
use rayon::prelude::*;
use std::io;
use std::mem::MaybeUninit;

fn run_with_index_pool<R: Send>(
    n_thread: i32,
    f: impl FnOnce() -> io::Result<R> + Send,
) -> io::Result<R> {
    if n_thread <= 1 || rayon::current_thread_index().is_some() {
        return f();
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(n_thread as usize)
        .build()
        .map_err(io::Error::other)?;
    pool.install(f)
}

fn use_parallel_index_post(n_thread: i32, len: usize) -> bool {
    n_thread > 1 && len >= (1 << 20) && rayon::current_thread_index().is_some()
}

fn c_arg(s: &str) -> &str {
    s.split_once('\0').map_or(s, |(prefix, _)| prefix)
}

fn index_input_error(path: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("could not read input '{path}'"),
    )
}

fn import_reference(path: &str, seed: u64) -> io::Result<l2b_t> {
    try_l2b_import(path, seed).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not read input '{path}': {error}"),
        )
    })
}

fn index_output_error(path: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("could not write '{path}': {error}"))
}

fn index_command_result(command: &str, result: io::Result<()>) -> (i32, String) {
    match result {
        Ok(()) => (0, String::new()),
        Err(error) => (1, format!("[E::{command}] {error}\n")),
    }
}

fn sa_sample_shift(sa_bit: i32) -> io::Result<u32> {
    let shift = sa_bit as u32;
    if shift >= usize::BITS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid suffix-array sampling shift",
        ));
    }
    Ok(shift)
}

fn alloc_index_buffer<T: Default + Clone>(len: usize) -> io::Result<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(len).map_err(io::Error::other)?;
    buffer.resize(len, T::default());
    Ok(buffer)
}

fn build_low_memory_bwt(
    reference_path: &str,
    output_path: &str,
    reference: &l2b_t,
    block_size: i32,
    methylation: bool,
) -> io::Result<()> {
    let pac = if methylation {
        try_l2b_save_pac_meth(reference_path, reference, 1)
    } else {
        try_l2b_save_pac(reference_path, reference, 1)
    };
    let build = pac
        .map_err(|error| index_output_error(reference_path, error))
        .and_then(|()| {
            mb_bwtgen(
                std::path::Path::new(reference_path),
                std::path::Path::new(output_path),
                block_size,
            )
        });
    // The low-memory builder temporarily uses the .l2b path for its PAC input.
    // Restore the reference even when construction of the BWT fails.
    let restore = try_l2b_save(reference_path, reference)
        .map_err(|error| index_output_error(reference_path, error));
    build.and(restore)
}

/// Original C static function `l2b_c2t` from `minibwa/index.c:17`.
pub fn l2b_c2t(b: u8) -> u8 {
    if b == 1 {
        3
    } else {
        b
    }
}

/// Original C static function `l2b_g2a` from `minibwa/index.c:18`.
pub fn l2b_g2a(b: u8) -> u8 {
    if b == 2 {
        0
    } else {
        b
    }
}

#[cfg(target_arch = "x86")]
#[inline]
unsafe fn mb_unpack_2bit_16bytes_sse2(src: *const u8, dst: *mut u8) {
    use std::arch::x86::{
        __m128i, _mm_and_si128, _mm_loadu_si128, _mm_set1_epi8, _mm_srli_epi16, _mm_storeu_si128,
        _mm_unpackhi_epi16, _mm_unpackhi_epi8, _mm_unpacklo_epi16, _mm_unpacklo_epi8,
    };

    let x = unsafe { _mm_loadu_si128(src as *const __m128i) };
    let mask = unsafe { _mm_set1_epi8(3) };
    let b0 = unsafe { _mm_and_si128(x, mask) };
    let b1 = unsafe { _mm_and_si128(_mm_srli_epi16::<2>(x), mask) };
    let b2 = unsafe { _mm_and_si128(_mm_srli_epi16::<4>(x), mask) };
    let b3 = unsafe { _mm_and_si128(_mm_srli_epi16::<6>(x), mask) };

    let lo01 = unsafe { _mm_unpacklo_epi8(b0, b1) };
    let lo23 = unsafe { _mm_unpacklo_epi8(b2, b3) };
    let hi01 = unsafe { _mm_unpackhi_epi8(b0, b1) };
    let hi23 = unsafe { _mm_unpackhi_epi8(b2, b3) };

    unsafe { _mm_storeu_si128(dst as *mut __m128i, _mm_unpacklo_epi16(lo01, lo23)) };
    unsafe { _mm_storeu_si128(dst.add(16) as *mut __m128i, _mm_unpackhi_epi16(lo01, lo23)) };
    unsafe { _mm_storeu_si128(dst.add(32) as *mut __m128i, _mm_unpacklo_epi16(hi01, hi23)) };
    unsafe { _mm_storeu_si128(dst.add(48) as *mut __m128i, _mm_unpackhi_epi16(hi01, hi23)) };
}

#[cfg(target_arch = "x86_64")]
#[inline]
unsafe fn mb_unpack_2bit_16bytes_sse2(src: *const u8, dst: *mut u8) {
    use std::arch::x86_64::{
        __m128i, _mm_and_si128, _mm_loadu_si128, _mm_set1_epi8, _mm_srli_epi16, _mm_storeu_si128,
        _mm_unpackhi_epi16, _mm_unpackhi_epi8, _mm_unpacklo_epi16, _mm_unpacklo_epi8,
    };

    let x = unsafe { _mm_loadu_si128(src as *const __m128i) };
    let mask = unsafe { _mm_set1_epi8(3) };
    let b0 = unsafe { _mm_and_si128(x, mask) };
    let b1 = unsafe { _mm_and_si128(_mm_srli_epi16::<2>(x), mask) };
    let b2 = unsafe { _mm_and_si128(_mm_srli_epi16::<4>(x), mask) };
    let b3 = unsafe { _mm_and_si128(_mm_srli_epi16::<6>(x), mask) };

    let lo01 = unsafe { _mm_unpacklo_epi8(b0, b1) };
    let lo23 = unsafe { _mm_unpacklo_epi8(b2, b3) };
    let hi01 = unsafe { _mm_unpackhi_epi8(b0, b1) };
    let hi23 = unsafe { _mm_unpackhi_epi8(b2, b3) };

    unsafe { _mm_storeu_si128(dst as *mut __m128i, _mm_unpacklo_epi16(lo01, lo23)) };
    unsafe { _mm_storeu_si128(dst.add(16) as *mut __m128i, _mm_unpackhi_epi16(lo01, lo23)) };
    unsafe { _mm_storeu_si128(dst.add(32) as *mut __m128i, _mm_unpacklo_epi16(hi01, hi23)) };
    unsafe { _mm_storeu_si128(dst.add(48) as *mut __m128i, _mm_unpackhi_epi16(hi01, hi23)) };
}

#[inline]
fn mb_l2b_fill_forward_2bit(seq: &mut [MaybeUninit<u8>], l2b: &l2b_t) {
    let len = l2b.tot_len as usize;
    let mut i = 0usize;
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        // SIMD note: SSE2 expands 16 packed input bytes into 64 two-bit bases.
        let simd_len = len & !63usize;
        let src = l2b.pac.as_ptr() as *const u8;
        while i < simd_len {
            unsafe { mb_unpack_2bit_16bytes_sse2(src.add(i >> 2), seq.as_mut_ptr().add(i).cast()) };
            i += 64;
        }
    }
    while i < len {
        seq[i].write(l2b_get0(l2b, i as u64) as u8);
        i += 1;
    }
}

#[inline]
fn mb_l2b_fill_reverse_complement_2bit(seq: &mut [MaybeUninit<u8>], l2b: &l2b_t) {
    let len = l2b.tot_len as usize;
    let mut src_end = len;
    let mut dst = 0usize;
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        while src_end & 63 != 0 {
            src_end -= 1;
            seq[dst].write(3 - l2b_get0(l2b, src_end as u64) as u8);
            dst += 1;
        }
        let src = l2b.pac.as_ptr() as *const u8;
        let mut tmp = [0u8; 64];
        while src_end >= 64 {
            src_end -= 64;
            unsafe { mb_unpack_2bit_16bytes_sse2(src.add(src_end >> 2), tmp.as_mut_ptr()) };
            for k in 0..64 {
                seq[dst + k].write(3 - tmp[63 - k]);
            }
            dst += 64;
        }
    }
    while src_end > 0 {
        src_end -= 1;
        seq[dst].write(3 - l2b_get0(l2b, src_end as u64) as u8);
        dst += 1;
    }
}

#[inline]
fn mb_l2b_fill_forward_meth_2bit(seq: &mut [MaybeUninit<u8>], l2b: &l2b_t, is_g2a: bool) {
    let len = l2b.tot_len as usize;
    let mut i = 0usize;
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        let simd_len = len & !63usize;
        let src = l2b.pac.as_ptr() as *const u8;
        while i < simd_len {
            unsafe { mb_unpack_2bit_16bytes_sse2(src.add(i >> 2), seq.as_mut_ptr().add(i).cast()) };
            for b in &mut seq[i..i + 64] {
                // The SIMD store above initializes all 64 bytes.
                let b = unsafe { b.assume_init_mut() };
                if is_g2a {
                    *b = l2b_g2a(*b);
                } else {
                    *b = l2b_c2t(*b);
                }
            }
            i += 64;
        }
    }
    while i < len {
        let b = l2b_get0(l2b, i as u64) as u8;
        seq[i].write(if is_g2a { l2b_g2a(b) } else { l2b_c2t(b) });
        i += 1;
    }
}

#[inline]
fn mb_l2b_fill_reverse_meth_2bit(seq: &mut [MaybeUninit<u8>], l2b: &l2b_t, is_g2a: bool) {
    let len = l2b.tot_len as usize;
    let mut src_end = len;
    let mut dst = 0usize;
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        while src_end & 63 != 0 {
            src_end -= 1;
            let b = l2b_get0(l2b, src_end as u64) as u8;
            seq[dst].write(3 - if is_g2a { l2b_g2a(b) } else { l2b_c2t(b) });
            dst += 1;
        }
        let src = l2b.pac.as_ptr() as *const u8;
        let mut tmp = [0u8; 64];
        while src_end >= 64 {
            src_end -= 64;
            unsafe { mb_unpack_2bit_16bytes_sse2(src.add(src_end >> 2), tmp.as_mut_ptr()) };
            for k in 0..64 {
                let b = tmp[63 - k];
                seq[dst + k].write(3 - if is_g2a { l2b_g2a(b) } else { l2b_c2t(b) });
            }
            dst += 64;
        }
    }
    while src_end > 0 {
        src_end -= 1;
        let b = l2b_get0(l2b, src_end as u64) as u8;
        seq[dst].write(3 - if is_g2a { l2b_g2a(b) } else { l2b_c2t(b) });
        dst += 1;
    }
}

unsafe fn sample_sa_i32(a: *const i32, len: usize, sa_shift: usize, step: usize, ssa: &mut [u64]) {
    let ssa_ptr = ssa.as_mut_ptr();
    let mut i = 0usize;
    while i <= len {
        *ssa_ptr.add(i >> sa_shift) = *a.add(i) as u64;
        i += step;
    }
}

unsafe fn sample_sa_i64(a: *const i64, len: usize, sa_shift: usize, step: usize, ssa: &mut [u64]) {
    let ssa_ptr = ssa.as_mut_ptr();
    let mut i = 0usize;
    while i <= len {
        *ssa_ptr.add(i >> sa_shift) = *a.add(i) as u64;
        i += step;
    }
}

unsafe fn sa_to_bwt_i32(a: *mut i32, seq: &mut [u8], len: usize) -> u64 {
    let seq_read = seq.as_ptr();
    let mut primary = usize::MAX;
    for i in 0..=len {
        let ai = *a.add(i);
        if ai == 0 {
            primary = i;
        } else {
            *a.add(i) = *seq_read.add(ai as usize - 1) as i32;
        }
    }
    assert_ne!(primary, usize::MAX);

    let seq_write = seq.as_mut_ptr();
    for i in 0..primary {
        *seq_write.add(i) = *a.add(i) as u8;
    }
    for i in primary..len {
        *seq_write.add(i) = *a.add(i + 1) as u8;
    }
    primary as u64
}

fn sa_to_bwt_i32_parallel(a: &mut [i32], seq: &mut [u8], len: usize) -> u64 {
    const CHUNK: usize = 1 << 18;
    let seq_read = &seq[..];
    let primary = a[..=len]
        .par_chunks_mut(CHUNK)
        .enumerate()
        .filter_map(|(chunk_idx, chunk)| {
            let base = chunk_idx * CHUNK;
            let mut primary = None;
            for (offset, ai) in chunk.iter_mut().enumerate() {
                if *ai == 0 {
                    primary = Some(base + offset);
                } else {
                    *ai = seq_read[*ai as usize - 1] as i32;
                }
            }
            primary
        })
        .reduce_with(|a, b| a.min(b))
        .expect("suffix array primary index not found");

    let a_read = &a[..=len];
    let (left, right) = seq.split_at_mut(primary);
    left.par_iter_mut()
        .enumerate()
        .for_each(|(i, dst)| *dst = a_read[i] as u8);
    right
        .par_iter_mut()
        .enumerate()
        .for_each(|(i, dst)| *dst = a_read[primary + i + 1] as u8);
    primary as u64
}

unsafe fn sa_to_bwt_i64(a: *mut i64, seq: &mut [u8], len: usize) -> u64 {
    let seq_read = seq.as_ptr();
    let mut primary = usize::MAX;
    for i in 0..=len {
        let ai = *a.add(i);
        if ai == 0 {
            primary = i;
        } else {
            *a.add(i) = *seq_read.add(ai as usize - 1) as i64;
        }
    }
    assert_ne!(primary, usize::MAX);

    let seq_write = seq.as_mut_ptr();
    for i in 0..primary {
        *seq_write.add(i) = *a.add(i) as u8;
    }
    for i in primary..len {
        *seq_write.add(i) = *a.add(i + 1) as u8;
    }
    primary as u64
}

fn sa_to_bwt_i64_parallel(a: &mut [i64], seq: &mut [u8], len: usize) -> u64 {
    const CHUNK: usize = 1 << 18;
    let seq_read = &seq[..];
    let primary = a[..=len]
        .par_chunks_mut(CHUNK)
        .enumerate()
        .filter_map(|(chunk_idx, chunk)| {
            let base = chunk_idx * CHUNK;
            let mut primary = None;
            for (offset, ai) in chunk.iter_mut().enumerate() {
                if *ai == 0 {
                    primary = Some(base + offset);
                } else {
                    *ai = seq_read[*ai as usize - 1] as i64;
                }
            }
            primary
        })
        .reduce_with(|a, b| a.min(b))
        .expect("suffix array primary index not found");

    let a_read = &a[..=len];
    let (left, right) = seq.split_at_mut(primary);
    left.par_iter_mut()
        .enumerate()
        .for_each(|(i, dst)| *dst = a_read[i] as u8);
    right
        .par_iter_mut()
        .enumerate()
        .for_each(|(i, dst)| *dst = a_read[primary + i + 1] as u8);
    primary as u64
}

/// Original C global function `mb_bwt_libsais` from `minibwa/index.c:19`.
pub fn mb_bwt_libsais(
    l2b: &l2b_t,
    sa_bit: i32,
    both_strand: i32,
    is_meth: i32,
    n_thread: i32,
) -> io::Result<mb_bwt_t> {
    const FS: usize = 10000;
    let time_stages = std::env::var_os("MINIBWA_RS_INDEX_TIMING").is_some();
    let mut stage_start = std::time::Instant::now();
    let copies = (if is_meth != 0 { 2 } else { 1 }) * (if both_strand != 0 { 2 } else { 1 });
    let too_large = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "reference length exceeds index capacity",
        )
    };
    let copy_len = usize::try_from(l2b.tot_len).map_err(|_| too_large())?;
    let len = copy_len.checked_mul(copies).ok_or_else(too_large)?;
    let sa_len = len.checked_add(FS + 1).ok_or_else(too_large)?;
    if l2b.pac.len() < copy_len.div_ceil(32) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "packed reference is shorter than its declared length",
        ));
    }
    let sa_shift = sa_sample_shift(sa_bit)? as usize;
    let step = 1usize << sa_shift;
    let n_ssa = (len >> sa_shift) + 1;
    let mut seq = Vec::<u8>::new();
    seq.try_reserve_exact(len).map_err(io::Error::other)?;
    if copy_len != 0 {
        let mut chunks = seq.spare_capacity_mut()[..len].chunks_exact_mut(copy_len);
        let forward = chunks.next().unwrap();
        if is_meth != 0 {
            mb_l2b_fill_forward_meth_2bit(forward, l2b, false);
            mb_l2b_fill_forward_meth_2bit(chunks.next().unwrap(), l2b, true);
            if both_strand != 0 {
                mb_l2b_fill_reverse_meth_2bit(chunks.next().unwrap(), l2b, true);
                mb_l2b_fill_reverse_meth_2bit(chunks.next().unwrap(), l2b, false);
            }
        } else {
            mb_l2b_fill_forward_2bit(forward, l2b);
            if both_strand != 0 {
                mb_l2b_fill_reverse_complement_2bit(chunks.next().unwrap(), l2b);
            }
        }
        // Every chunk in the reference buffer was initialized above.
        unsafe { seq.set_len(len) };
    }
    if time_stages {
        eprintln!(
            "[index::mb_bwt_libsais] fill_seq {:.3}s",
            stage_start.elapsed().as_secs_f64()
        );
        stage_start = std::time::Instant::now();
    }
    let use_32bit_sa = sa_len <= i32::MAX as usize;
    let (primary, mut ssa) = if use_32bit_sa {
        let mut a: Vec<i32> = alloc_index_buffer(sa_len)?;
        let rc = libsais_rs::libsais_omp(&seq, &mut a[1..], FS as i32, None, n_thread);
        if rc != 0 {
            return Err(io::Error::other(format!("libsais failed with status {rc}")));
        }
        if time_stages {
            eprintln!(
                "[index::mb_bwt_libsais] libsais32 {:.3}s",
                stage_start.elapsed().as_secs_f64()
            );
            stage_start = std::time::Instant::now();
        }
        a[0] = len as i32;
        let mut ssa: Vec<u64> = alloc_index_buffer(n_ssa)?;
        let primary = unsafe {
            let a_ptr = a.as_mut_ptr();
            sample_sa_i32(a_ptr, len, sa_shift, step, &mut ssa);
            if use_parallel_index_post(n_thread, len) {
                sa_to_bwt_i32_parallel(&mut a[..=len], &mut seq, len)
            } else {
                sa_to_bwt_i32(a_ptr, &mut seq, len)
            }
        };
        if time_stages {
            eprintln!(
                "[index::mb_bwt_libsais] post32 {:.3}s",
                stage_start.elapsed().as_secs_f64()
            );
            stage_start = std::time::Instant::now();
        }
        drop(a);
        (primary, ssa)
    } else {
        let mut a_storage: Vec<i64> = alloc_index_buffer(sa_len)?;
        let rc = libsais_rs::libsais64::libsais64_omp(
            &seq,
            &mut a_storage[1..],
            FS as i64,
            None,
            n_thread as i64,
        );
        if rc != 0 {
            return Err(io::Error::other(format!("libsais failed with status {rc}")));
        }
        if time_stages {
            eprintln!(
                "[index::mb_bwt_libsais] libsais64 {:.3}s",
                stage_start.elapsed().as_secs_f64()
            );
            stage_start = std::time::Instant::now();
        }
        let a_ptr = a_storage.as_mut_ptr().cast::<i64>();
        unsafe {
            *a_ptr = len as i64;
        }
        let a = unsafe { std::slice::from_raw_parts_mut(a_ptr, len + 1) };
        let mut ssa: Vec<u64> = alloc_index_buffer(n_ssa)?;
        let primary = unsafe {
            let a_ptr = a.as_mut_ptr();
            sample_sa_i64(a_ptr, len, sa_shift, step, &mut ssa);
            if use_parallel_index_post(n_thread, len) {
                sa_to_bwt_i64_parallel(a, &mut seq, len)
            } else {
                sa_to_bwt_i64(a_ptr, &mut seq, len)
            }
        };
        if time_stages {
            eprintln!(
                "[index::mb_bwt_libsais] post64 {:.3}s",
                stage_start.elapsed().as_secs_f64()
            );
            stage_start = std::time::Instant::now();
        }
        (primary, ssa)
    };
    if !ssa.is_empty() {
        ssa[0] = u64::MAX;
    }
    let mut bwt = mb_bwt_init_from_raw(1, &seq, len as u64, primary);
    if time_stages {
        eprintln!(
            "[index::mb_bwt_libsais] init_bwt {:.3}s",
            stage_start.elapsed().as_secs_f64()
        );
    }
    drop(seq);
    bwt.sa_bit = sa_bit as u32;
    bwt.n_sa = n_ssa as u64;
    bwt.sa = ssa.into();
    Ok(bwt)
}

/// Original C static function `usage_fa2bit` from `minibwa/index.c:47`.
pub fn usage_fa2bit(to_stdout: bool, seed: u64) -> (i32, String) {
    (
            if to_stdout { 0 } else { 1 },
            format!(
                "Usage: minibwa fa2bit [options] <in.fa> <out.l2b>\nOptions:\n  -s INT    random seed [{seed}]\n  -p        output the BWA pac format\n  -2        output both strands (effective with -p)\n  --help    print this help message\n"
            ),
        )
}

/// Original C global function `main_fa2bit` from `minibwa/index.c:56`.
pub fn main_fa2bit(argv: &[String]) -> (i32, String) {
    let long_opts = [
        ko_longopt_t {
            name: Some("help".into()),
            has_arg: 0,
            val: 901,
        },
        ko_longopt_t {
            name: Some("meth".into()),
            has_arg: 0,
            val: 902,
        },
    ];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = KETOPT_INIT.clone();
    let mut out_pac = 0;
    let mut both_strand = 0;
    let mut seed = 11u64;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "s:p2", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 's' as i32 {
            seed = kom_atol(o.arg.as_deref().unwrap_or("0")) as u64;
        } else if c == 'p' as i32 {
            out_pac = 1;
        } else if c == '2' as i32 {
            both_strand = 1;
        } else if c == 901 {
            return usage_fa2bit(true, seed);
        }
    }
    if argc - o.ind < 2 {
        return usage_fa2bit(false, seed);
    }
    let input = c_arg(&args[o.ind as usize]);
    let output = c_arg(&args[o.ind as usize + 1]);
    index_command_result(
        "main_fa2bit",
        (|| {
            let l2b = import_reference(input, seed)?;
            let result = if out_pac != 0 {
                try_l2b_save_pac(output, &l2b, both_strand)
            } else {
                try_l2b_save(output, &l2b)
            };
            result.map_err(|error| index_output_error(output, error))
        })(),
    )
}

/// Original C static function `usage_genraw` from `minibwa/index.c:75`.
pub fn usage_genraw(to_stdout: bool) -> (i32, String) {
    (
            if to_stdout { 0 } else { 1 },
            "Usage: minibwa genraw [options] <in.pac> <out.raw-bwt>\nOptions:\n  -b NUM      block size [10m]\n  --help      print this help message\n"
                .into(),
        )
}

/// Original C global function `main_genraw` from `minibwa/index.c:85`.
pub fn main_genraw(argv: &[String]) -> (i32, String) {
    let long_opts = [
        ko_longopt_t {
            name: Some("help".into()),
            has_arg: 0,
            val: 901,
        },
        ko_longopt_t {
            name: Some("meth".into()),
            has_arg: 0,
            val: 902,
        },
    ];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = KETOPT_INIT.clone();
    let mut block_size = 10_000_000i32;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "b:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 'b' as i32 {
            block_size = kom_parse_num(o.arg.as_deref().unwrap_or("0")).0 as i32;
        } else if c == 901 {
            return usage_genraw(true);
        }
    }
    if argc - o.ind < 2 {
        return usage_genraw(false);
    }
    match mb_bwtgen(
        std::path::Path::new(c_arg(&args[o.ind as usize])),
        std::path::Path::new(c_arg(&args[o.ind as usize + 1])),
        block_size,
    ) {
        Ok(()) => (0, String::new()),
        Err(error) => (1, format!("{error}\n")),
    }
}

/// Original C static function `usage_raw2bwt` from `minibwa/index.c:98`.
pub fn usage_raw2bwt(to_stdout: bool) -> (i32, String) {
    (
            if to_stdout { 0 } else { 1 },
            "Usage: minibwa raw2bwt <raw.bwt> <recode.bwt>\nOptions:\n  --help    print this help message\n"
                .into(),
        )
}

/// Original C global function `main_raw2bwt` from `minibwa/index.c:107`.
pub fn main_raw2bwt(argv: &[String]) -> (i32, String) {
    if argv.iter().skip(1).any(|s| c_arg(s) == "--help") {
        return usage_raw2bwt(true);
    }
    if argv.len() < 3 {
        return usage_raw2bwt(false);
    }
    let input = c_arg(&argv[1]);
    let output = c_arg(&argv[2]);
    index_command_result(
        "main_raw2bwt",
        (|| {
            let bwt = mb_bwt_load_raw(input).ok_or_else(|| index_input_error(input))?;
            try_mb_bwt_save(output, &bwt).map_err(|error| index_output_error(output, error))
        })(),
    )
}

/// Original C static function `usage_genbwt` from `minibwa/index.c:120`.
pub fn usage_genbwt(to_stdout: bool, sa_bit: i32, n_thread: i32) -> (i32, String) {
    (
            if to_stdout { 0 } else { 1 },
            format!(
                "Usage: minibwa genbwt [options] <in.l2b> <out.bwt>\nOptions:\n  -u INT      SA sample rate at 1/(1<<INT) [{sa_bit}]\n  -1          forward strand only\n  -t INT      number of threads [{n_thread}]\n  --help      print this help message\n"
            ),
        )
}

/// Original C global function `main_genbwt` from `minibwa/index.c:135`.
pub fn main_genbwt(argv: &[String]) -> (i32, String) {
    let long_opts = [
        ko_longopt_t {
            name: Some("help".into()),
            has_arg: 0,
            val: 901,
        },
        ko_longopt_t {
            name: Some("meth".into()),
            has_arg: 0,
            val: 902,
        },
    ];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = KETOPT_INIT.clone();
    let mut n_thread = 4;
    let mut both_strand = 1;
    let mut sa_bit = 4;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "1u:t:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 't' as i32 {
            n_thread = kom_atoi(o.arg.as_deref().unwrap_or("0"));
        } else if c == '1' as i32 {
            both_strand = 0;
        } else if c == 'u' as i32 {
            sa_bit = kom_atoi(o.arg.as_deref().unwrap_or("0"));
        } else if c == 901 {
            return usage_genbwt(true, sa_bit, n_thread);
        }
    }
    if argc - o.ind < 2 {
        return usage_genbwt(false, sa_bit, n_thread);
    }
    let input = c_arg(&args[o.ind as usize]);
    let output = c_arg(&args[o.ind as usize + 1]);
    index_command_result(
        "main_genbwt",
        (|| {
            let l2b = l2b_load(input).ok_or_else(|| index_input_error(input))?;
            let bwt = run_with_index_pool(n_thread, || {
                mb_bwt_libsais(&l2b, sa_bit, both_strand, 0, n_thread)
            })?;
            try_mb_bwt_save(output, &bwt).map_err(|error| index_output_error(output, error))
        })(),
    )
}

/// Original C static function `usage_gensa` from `minibwa/index.c:150`.
pub fn usage_gensa(to_stdout: bool, sa_bit: i32) -> (i32, String) {
    (
            if to_stdout { 0 } else { 1 },
            format!(
                "Usage: minibwa gensa [options] <in.bwt> <out.bwt>\nOptions:\n  -u INT    sample rate at 1/(1<<INT) [{sa_bit}]\n  -r        input BWT in the raw BWA format\n  --help    print this help message\n"
            ),
        )
}

/// Original C global function `main_gensa` from `minibwa/index.c:158`.
pub fn main_gensa(argv: &[String]) -> (i32, String) {
    let long_opts = [
        ko_longopt_t {
            name: Some("help".into()),
            has_arg: 0,
            val: 901,
        },
        ko_longopt_t {
            name: Some("meth".into()),
            has_arg: 0,
            val: 902,
        },
    ];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = KETOPT_INIT.clone();
    let mut sa_bit = 4;
    let mut is_raw = 0;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "ru:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 'u' as i32 {
            sa_bit = kom_atoi(o.arg.as_deref().unwrap_or("0"));
        } else if c == 'r' as i32 {
            is_raw = 1;
        } else if c == 901 {
            return usage_gensa(true, sa_bit);
        }
    }
    if argc - o.ind < 2 {
        return usage_gensa(false, sa_bit);
    }
    let input = c_arg(&args[o.ind as usize]);
    let output = c_arg(&args[o.ind as usize + 1]);
    index_command_result(
        "main_gensa",
        (|| {
            let shift = sa_sample_shift(sa_bit)?;
            let mut bwt = if is_raw != 0 {
                mb_bwt_load_raw(input)
            } else {
                mb_bwt_load(input)
            }
            .ok_or_else(|| index_input_error(input))?;
            mb_bwt_gen_sa(&mut bwt, shift);
            try_mb_bwt_save(output, &bwt).map_err(|error| index_output_error(output, error))
        })(),
    )
}

/// Original C static function `usage_index` from `minibwa/index.c:173`.
pub fn usage_index(to_stdout: bool, seed: u64, sa_bit: i32, n_thread: i32) -> (i32, String) {
    (
            if to_stdout { 0 } else { 1 },
            format!(
                "Usage: minibwa index [options] <in.fasta> [out.prefix]\nOptions:\n  -s INT    random seed for amibiguous bases [{seed}]\n  -u INT    SA sample rate at 1/(1<<INT) [{sa_bit}]\n  -l        low-memory GPL'd algorithm for BWT construction\n  -b NUM    block size (effective with -l) [10m]\n  -t INT    number of threads (effective w/o -l) [{n_thread}]\n  --meth    build FM-index for BS-seq mapping\n  --help    print this help message\n"
            ),
        )
}

/// Original C global function `main_index` from `minibwa/index.c:193`.
pub fn main_index(argv: &[String]) -> (i32, String) {
    let long_opts = [
        ko_longopt_t {
            name: Some("help".into()),
            has_arg: 0,
            val: 901,
        },
        ko_longopt_t {
            name: Some("meth".into()),
            has_arg: 0,
            val: 902,
        },
    ];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = KETOPT_INIT.clone();
    let mut low_mem = 0;
    let mut n_thread = 4;
    let mut sa_bit = 4;
    let mut is_meth = 0;
    let mut block_size = 10_000_000i64;
    let mut seed = 11u64;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "ls:u:b:t:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 't' as i32 {
            n_thread = kom_atoi(o.arg.as_deref().unwrap_or("0"));
        } else if c == 'l' as i32 {
            low_mem = 1;
        } else if c == 'b' as i32 {
            block_size = kom_parse_num(o.arg.as_deref().unwrap_or("0")).0;
        } else if c == 'u' as i32 {
            sa_bit = kom_atoi(o.arg.as_deref().unwrap_or("0"));
        } else if c == 's' as i32 {
            seed = kom_atol(o.arg.as_deref().unwrap_or("0")) as u64;
        } else if c == 901 {
            return usage_index(true, seed, sa_bit, n_thread);
        } else if c == 902 {
            is_meth = 1;
        }
    }
    if argc - o.ind == 0 {
        return usage_index(false, seed, sa_bit, n_thread);
    }
    let prefix = if o.ind + 1 < argc {
        c_arg(&args[o.ind as usize + 1]).to_string()
    } else {
        c_arg(&args[o.ind as usize]).to_string()
    };
    let fn_l2b = format!("{prefix}.l2b");
    let fn_bwt = format!("{prefix}.mbw");
    let fn_meth_bwt = format!("{prefix}.meth.mbw");
    let time_index = std::env::var_os("MINIBWA_RS_INDEX_TIMING").is_some();
    let mut stage_start = std::time::Instant::now();
    index_command_result(
        "main_index",
        (|| {
            let input = c_arg(&args[o.ind as usize]);
            let shift = sa_sample_shift(sa_bit)?;
            let mut l2b = import_reference(input, seed)?;
            if l2b.tot_len == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("reference '{input}' contains no bases"),
                ));
            }
            if time_index {
                eprintln!(
                    "[index::main_index] l2b_import {:.3}s",
                    stage_start.elapsed().as_secs_f64()
                );
                stage_start = std::time::Instant::now();
            }
            if low_mem != 0 {
                build_low_memory_bwt(&fn_l2b, &fn_bwt, &l2b, block_size as i32, false)?;
                if is_meth == 0 {
                    l2b.ctg = Vec::new();
                    l2b.ambi = Vec::new();
                    l2b.mask = Vec::new();
                    l2b.cat_name = Vec::new();
                    l2b.cat_comm = Vec::new();
                }
                let mut bwt = mb_bwt_load_raw(&fn_bwt).ok_or_else(|| index_input_error(&fn_bwt))?;
                mb_bwt_gen_sa(&mut bwt, shift);
                try_mb_bwt_save(&fn_bwt, &bwt)
                    .map_err(|error| index_output_error(&fn_bwt, error))?;
                drop(bwt);
                if is_meth != 0 {
                    build_low_memory_bwt(&fn_l2b, &fn_meth_bwt, &l2b, block_size as i32, true)?;
                    let mut bwt = mb_bwt_load_raw(&fn_meth_bwt)
                        .ok_or_else(|| index_input_error(&fn_meth_bwt))?;
                    mb_bwt_gen_sa(&mut bwt, shift);
                    try_mb_bwt_save(&fn_meth_bwt, &bwt)
                        .map_err(|error| index_output_error(&fn_meth_bwt, error))?;
                }
            } else {
                try_l2b_save(&fn_l2b, &l2b).map_err(|error| index_output_error(&fn_l2b, error))?;
                if time_index {
                    eprintln!(
                        "[index::main_index] l2b_save {:.3}s",
                        stage_start.elapsed().as_secs_f64()
                    );
                    stage_start = std::time::Instant::now();
                }
                l2b.ctg = Vec::new();
                l2b.ambi = Vec::new();
                l2b.mask = Vec::new();
                l2b.cat_name = Vec::new();
                l2b.cat_comm = Vec::new();
                let bwt =
                    run_with_index_pool(n_thread, || mb_bwt_libsais(&l2b, sa_bit, 1, 0, n_thread))?;
                if time_index {
                    eprintln!(
                        "[index::main_index] mb_bwt_libsais total {:.3}s",
                        stage_start.elapsed().as_secs_f64()
                    );
                    stage_start = std::time::Instant::now();
                }
                try_mb_bwt_save(&fn_bwt, &bwt)
                    .map_err(|error| index_output_error(&fn_bwt, error))?;
                if time_index {
                    eprintln!(
                        "[index::main_index] mb_bwt_save {:.3}s",
                        stage_start.elapsed().as_secs_f64()
                    );
                }
                drop(bwt);
                if is_meth != 0 {
                    let bwt = run_with_index_pool(n_thread, || {
                        mb_bwt_libsais(&l2b, sa_bit, 1, 1, n_thread)
                    })?;
                    try_mb_bwt_save(&fn_meth_bwt, &bwt)
                        .map_err(|error| index_output_error(&fn_meth_bwt, error))?;
                }
            }
            Ok(())
        })(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bwt::{mb_bwt_load, mb_bwt_sa};
    use crate::l2bit::{l2b_add_seq, l2b_format_seq, l2b_load, l2b_t};
    use std::fs;

    #[test]
    fn failed_low_memory_bwt_write_restores_reference() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_failed_bwt_{}_{}",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fasta = dir.join("reference.fa");
        let l2b = dir.join("reference.l2b");
        let blocked_output = dir.join("reference.mbw");
        fs::write(&fasta, b">ref\nACGTACGTACGTACGTACGTACGTACGTACGT\n").unwrap();
        fs::create_dir(&blocked_output).unwrap();
        let reference = try_l2b_import(&fasta, 11).unwrap();
        assert!(build_low_memory_bwt(
            l2b.to_str().unwrap(),
            blocked_output.to_str().unwrap(),
            &reference,
            10_000_000,
            false,
        )
        .is_err());
        assert_eq!(l2b_load(&l2b).unwrap().tot_len, reference.tot_len);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bwt_libsais_builds_loadable_forward_reverse_index() {
        let mut seq = b"ACGTAC".to_vec();
        let mut rng = 11u64;
        l2b_format_seq(seq.len() as u64, &mut seq, &mut rng);
        let mut l2b = l2b_t::default();
        l2b_add_seq(&mut l2b, seq.len() as u64, &seq, "ctg", None, &mut rng);
        let bwt = mb_bwt_libsais(&l2b, 2, 1, 0, 1).unwrap();
        assert_eq!(bwt.seq_len, 12);
        assert_eq!(bwt.sa_bit, 2);
        assert_eq!(bwt.sa[0], u64::MAX);
        assert!(bwt.primary <= bwt.seq_len);
        assert!(mb_bwt_sa(&bwt, 4) <= bwt.seq_len);
    }

    #[test]
    fn fa2bit_and_genbwt_subcommands_roundtrip_small_fasta() {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "minibwa_rs_index_roundtrip_{}_{}",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fa = dir.join("in.fa");
        let l2b = dir.join("out.l2b");
        let mbw = dir.join("out.mbw");
        fs::write(&fa, b">ctg\nACGTACGTACGT\n").unwrap();
        let args = vec![
            "fa2bit".to_string(),
            fa.to_string_lossy().into_owned(),
            l2b.to_string_lossy().into_owned(),
        ];
        assert_eq!(main_fa2bit(&args).0, 0);
        let loaded = l2b_load(&l2b).expect("load generated l2b");
        assert_eq!(loaded.tot_len, 12);
        assert_eq!(loaded.ctg[0].name, b"ctg");

        let args = vec![
            "genbwt".to_string(),
            "-u".to_string(),
            "2".to_string(),
            l2b.to_string_lossy().into_owned(),
            mbw.to_string_lossy().into_owned(),
        ];
        assert_eq!(main_genbwt(&args).0, 0);
        let bwt = mb_bwt_load(&mbw).expect("load generated bwt");
        assert_eq!(bwt.seq_len, 24);
        assert_eq!(bwt.sa_bit, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn main_index_builds_l2b_and_mbw_prefix_files() {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "minibwa_rs_index_main_index_{}_{}",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fa = dir.join("in.fa");
        let prefix = dir.join("idx");
        fs::write(&fa, b">ctg\nACGTACGT\n").unwrap();
        let args = vec![
            "index".to_string(),
            "-u".to_string(),
            "2".to_string(),
            fa.to_string_lossy().into_owned(),
            prefix.to_string_lossy().into_owned(),
        ];
        assert_eq!(main_index(&args).0, 0);
        assert!(l2b_load(format!("{}.l2b", prefix.to_string_lossy())).is_some());
        assert!(mb_bwt_load(format!("{}.mbw", prefix.to_string_lossy())).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lowmem_methylation_index_leaves_loadable_l2b() {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "minibwa_rs_index_lowmem_meth_l2b_{}_{}",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fa = dir.join("in.fa");
        let prefix = dir.join("idx");
        fs::write(&fa, b">ctg\nACGTACGTACGTACGTACGTACGTACGTACGT\n").unwrap();
        let args = vec![
            "index".to_string(),
            "-l".to_string(),
            "--meth".to_string(),
            fa.to_string_lossy().into_owned(),
            prefix.to_string_lossy().into_owned(),
        ];
        assert_eq!(main_index(&args).0, 0);
        assert!(l2b_load(format!("{}.l2b", prefix.to_string_lossy())).is_some());
        assert!(mb_bwt_load(format!("{}.mbw", prefix.to_string_lossy())).is_some());
        assert!(mb_bwt_load(format!("{}.meth.mbw", prefix.to_string_lossy())).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_command_paths_stop_at_embedded_nul_like_c() {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "minibwa_rs_index_nul_paths_{}_{}",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fa = dir.join("in.fa");
        let l2b = dir.join("out.l2b");
        let prefix = dir.join("idx");
        fs::write(&fa, b">ctg\nACGTACGT\n").unwrap();

        let fa_arg = format!("{}\0hidden", fa.to_string_lossy());
        let l2b_arg = format!("{}\0hidden", l2b.to_string_lossy());
        let fa2bit_args = vec!["fa2bit".to_string(), fa_arg, l2b_arg];
        assert_eq!(main_fa2bit(&fa2bit_args).0, 0);
        assert!(l2b_load(&l2b).is_some());

        let prefix_arg = format!("{}\0hidden", prefix.to_string_lossy());
        let index_args = vec![
            "index".to_string(),
            "-u".to_string(),
            "2".to_string(),
            fa.to_string_lossy().into_owned(),
            prefix_arg,
        ];
        assert_eq!(main_index(&index_args).0, 0);
        assert!(l2b_load(format!("{}.l2b", prefix.to_string_lossy())).is_some());
        assert!(mb_bwt_load(format!("{}.mbw", prefix.to_string_lossy())).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn raw2bwt_help_argument_stops_at_embedded_nul_like_strcmp() {
        let args = vec!["raw2bwt".to_string(), "--help\0hidden".to_string()];
        let (ret, out) = main_raw2bwt(&args);
        assert_eq!(ret, 0);
        assert!(out.starts_with("Usage: minibwa raw2bwt <raw.bwt> <recode.bwt>\n"));
    }
}
