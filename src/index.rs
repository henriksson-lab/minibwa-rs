#![allow(unused_variables, dead_code, non_snake_case)]

use crate::bwt::{
    try_mb_bwt_gen_sa, mb_bwt_init_from_raw, mb_bwt_load, mb_bwt_load_raw, mb_bwt_t, try_mb_bwt_save,
};
use crate::bwtgen::mb_bwtgen;
use crate::ketopt::{ketopt, ketopt_t, ko_longopt_t};
use crate::kommon::{c_bytes_path, kom_atoi, kom_atol, kom_parse_num};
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

fn c_arg(s: &[u8]) -> &[u8] {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    &s[..end]
}

fn arg_bytes<A: AsRef<[u8]>>(argv: &[A]) -> Vec<Vec<u8>> {
    argv.iter().map(|arg| arg.as_ref().to_vec()).collect()
}

fn arg_text(arg: Option<&[u8]>) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(arg.unwrap_or(b"0"))
}

/// An index command error message. Kept as raw bytes so file names that are
/// not valid UTF-8 are reported unchanged.
struct IndexError(Vec<u8>);

impl From<io::Error> for IndexError {
    fn from(error: io::Error) -> Self {
        IndexError(error.to_string().into_bytes())
    }
}

fn index_message(parts: &[&[u8]]) -> IndexError {
    IndexError(parts.concat())
}

fn index_input_error(path: &[u8]) -> IndexError {
    index_message(&[b"could not read input '", path, b"'"])
}

fn import_reference(path: &[u8], seed: u64) -> Result<l2b_t, IndexError> {
    try_l2b_import(c_bytes_path(path), seed).map_err(|error| {
        index_message(&[
            b"could not read input '",
            path,
            b"': ",
            error.to_string().as_bytes(),
        ])
    })
}

fn index_output_error(path: &[u8], error: io::Error) -> IndexError {
    index_message(&[b"could not write '", path, b"': ", error.to_string().as_bytes()])
}

fn index_command_result(command: &str, result: Result<(), IndexError>) -> (i32, Vec<u8>) {
    match result {
        Ok(()) => (0, Vec::new()),
        Err(IndexError(message)) => {
            let mut out = format!("[E::{command}] ").into_bytes();
            out.extend_from_slice(&message);
            out.push(b'\n');
            (1, out)
        }
    }
}

fn usage_bytes((ret, text): (i32, String)) -> (i32, Vec<u8>) {
    (ret, text.into_bytes())
}

/// Validates `-t`: 0 means "use the available parallelism" (as libsais/OpenMP
/// treat 0), a negative count is an error, and a count above the available
/// parallelism is clamped to it. Upstream passes the value straight to
/// OpenMP/libsais, so `-t -1` fails inside libsais and a huge `-t` spawns that
/// many threads; the BWT does not depend on the thread count, so clamping
/// changes nothing but resource use.
fn index_thread_count(n_thread: i32) -> Result<i32, IndexError> {
    if n_thread < 0 {
        return Err(index_message(&[b"thread count must be positive"]));
    }
    let max = std::thread::available_parallelism()
        .map_or(1, |n| i32::try_from(n.get()).unwrap_or(i32::MAX));
    Ok(if n_thread == 0 { max } else { n_thread.min(max) })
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
    reference_path: &[u8],
    output_path: &[u8],
    reference: &l2b_t,
    block_size: i64,
    methylation: bool,
) -> Result<(), IndexError> {
    let reference_file = c_bytes_path(reference_path);
    let pac = if methylation {
        try_l2b_save_pac_meth(&reference_file, reference, 1)
    } else {
        try_l2b_save_pac(&reference_file, reference, 1)
    };
    let build = pac
        .map_err(|error| index_output_error(reference_path, error))
        .and_then(|()| {
            mb_bwtgen(&reference_file, &c_bytes_path(output_path), block_size)
                .map_err(IndexError::from)
        });
    // The low-memory builder temporarily uses the .l2b path for its PAC input.
    // Restore the reference even when construction of the BWT fails.
    let restore = try_l2b_save(&reference_file, reference)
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
pub fn main_fa2bit<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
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
    let mut args = arg_bytes(argv);
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut out_pac = 0;
    let mut both_strand = 0;
    let mut seed = 11u64;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "s:p2", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 's' as i32 {
            seed = kom_atol(&arg_text(o.arg.as_deref())) as u64;
        } else if c == 'p' as i32 {
            out_pac = 1;
        } else if c == '2' as i32 {
            both_strand = 1;
        } else if c == 901 {
            return usage_bytes(usage_fa2bit(true, seed));
        }
    }
    if argc - o.ind < 2 {
        return usage_bytes(usage_fa2bit(false, seed));
    }
    let input = c_arg(&args[o.ind as usize]);
    let output = c_arg(&args[o.ind as usize + 1]);
    index_command_result(
        "main_fa2bit",
        (|| -> Result<(), IndexError> {
            let l2b = import_reference(input, seed)?;
            let result = if out_pac != 0 {
                try_l2b_save_pac(c_bytes_path(output), &l2b, both_strand)
            } else {
                try_l2b_save(c_bytes_path(output), &l2b)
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
pub fn main_genraw<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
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
    let mut args = arg_bytes(argv);
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut block_size = 10_000_000i64;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "b:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 'b' as i32 {
            block_size = kom_parse_num(&arg_text(o.arg.as_deref())).0;
        } else if c == 901 {
            return usage_bytes(usage_genraw(true));
        }
    }
    if argc - o.ind < 2 {
        return usage_bytes(usage_genraw(false));
    }
    match mb_bwtgen(
        &c_bytes_path(&args[o.ind as usize]),
        &c_bytes_path(&args[o.ind as usize + 1]),
        block_size,
    ) {
        Ok(()) => (0, Vec::new()),
        Err(error) => (1, format!("{error}\n").into_bytes()),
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
pub fn main_raw2bwt<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
    let argv = arg_bytes(argv);
    if argv.iter().skip(1).any(|s| c_arg(s) == b"--help") {
        return usage_bytes(usage_raw2bwt(true));
    }
    if argv.len() < 3 {
        return usage_bytes(usage_raw2bwt(false));
    }
    let input = c_arg(&argv[1]);
    let output = c_arg(&argv[2]);
    index_command_result(
        "main_raw2bwt",
        (|| -> Result<(), IndexError> {
            let bwt = mb_bwt_load_raw(c_bytes_path(input)).ok_or_else(|| index_input_error(input))?;
            try_mb_bwt_save(c_bytes_path(output), &bwt)
                .map_err(|error| index_output_error(output, error))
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
pub fn main_genbwt<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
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
    let mut args = arg_bytes(argv);
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut n_thread = 4;
    let mut both_strand = 1;
    let mut sa_bit = 4;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "1u:t:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 't' as i32 {
            n_thread = kom_atoi(&arg_text(o.arg.as_deref()));
        } else if c == '1' as i32 {
            both_strand = 0;
        } else if c == 'u' as i32 {
            sa_bit = kom_atoi(&arg_text(o.arg.as_deref()));
        } else if c == 901 {
            return usage_bytes(usage_genbwt(true, sa_bit, n_thread));
        }
    }
    if argc - o.ind < 2 {
        return usage_bytes(usage_genbwt(false, sa_bit, n_thread));
    }
    let input = c_arg(&args[o.ind as usize]);
    let output = c_arg(&args[o.ind as usize + 1]);
    index_command_result(
        "main_genbwt",
        (|| -> Result<(), IndexError> {
            let n_thread = index_thread_count(n_thread)?;
            let l2b = l2b_load(c_bytes_path(input)).ok_or_else(|| index_input_error(input))?;
            let bwt = run_with_index_pool(n_thread, || {
                mb_bwt_libsais(&l2b, sa_bit, both_strand, 0, n_thread)
            })?;
            try_mb_bwt_save(c_bytes_path(output), &bwt)
                .map_err(|error| index_output_error(output, error))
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
pub fn main_gensa<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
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
    let mut args = arg_bytes(argv);
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut sa_bit = 4;
    let mut is_raw = 0;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "ru:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 'u' as i32 {
            sa_bit = kom_atoi(&arg_text(o.arg.as_deref()));
        } else if c == 'r' as i32 {
            is_raw = 1;
        } else if c == 901 {
            return usage_bytes(usage_gensa(true, sa_bit));
        }
    }
    if argc - o.ind < 2 {
        return usage_bytes(usage_gensa(false, sa_bit));
    }
    let input = c_arg(&args[o.ind as usize]);
    let output = c_arg(&args[o.ind as usize + 1]);
    index_command_result(
        "main_gensa",
        (|| -> Result<(), IndexError> {
            let shift = sa_sample_shift(sa_bit)?;
            let mut bwt = if is_raw != 0 {
                mb_bwt_load_raw(c_bytes_path(input))
            } else {
                mb_bwt_load(c_bytes_path(input))
            }
            .ok_or_else(|| index_input_error(input))?;
            try_mb_bwt_gen_sa(&mut bwt, shift)
                .map_err(|e| index_message(&[b"'", input, format!("': {e}").as_bytes()]))?;
            try_mb_bwt_save(c_bytes_path(output), &bwt)
                .map_err(|error| index_output_error(output, error))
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
pub fn main_index<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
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
    let mut args = arg_bytes(argv);
    let mut o = ketopt_t::<Vec<u8>>::init();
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
            n_thread = kom_atoi(&arg_text(o.arg.as_deref()));
        } else if c == 'l' as i32 {
            low_mem = 1;
        } else if c == 'b' as i32 {
            block_size = kom_parse_num(&arg_text(o.arg.as_deref())).0;
        } else if c == 'u' as i32 {
            sa_bit = kom_atoi(&arg_text(o.arg.as_deref()));
        } else if c == 's' as i32 {
            seed = kom_atol(&arg_text(o.arg.as_deref())) as u64;
        } else if c == 901 {
            return usage_bytes(usage_index(true, seed, sa_bit, n_thread));
        } else if c == 902 {
            is_meth = 1;
        }
    }
    if argc - o.ind == 0 {
        return usage_bytes(usage_index(false, seed, sa_bit, n_thread));
    }
    let prefix = if o.ind + 1 < argc {
        c_arg(&args[o.ind as usize + 1])
    } else {
        c_arg(&args[o.ind as usize])
    };
    let fn_l2b = [prefix, b".l2b"].concat();
    let fn_bwt = [prefix, b".mbw"].concat();
    let fn_meth_bwt = [prefix, b".meth.mbw"].concat();
    let time_index = std::env::var_os("MINIBWA_RS_INDEX_TIMING").is_some();
    let mut stage_start = std::time::Instant::now();
    index_command_result(
        "main_index",
        (|| -> Result<(), IndexError> {
            let input = c_arg(&args[o.ind as usize]);
            let shift = sa_sample_shift(sa_bit)?;
            // `-t` only matters without `-l`; upstream ignores it otherwise.
            let n_thread = if low_mem == 0 {
                index_thread_count(n_thread)?
            } else {
                n_thread
            };
            let mut l2b = import_reference(input, seed)?;
            if l2b.tot_len == 0 {
                return Err(index_message(&[
                    b"reference '",
                    input,
                    b"' contains no bases",
                ]));
            }
            if time_index {
                eprintln!(
                    "[index::main_index] l2b_import {:.3}s",
                    stage_start.elapsed().as_secs_f64()
                );
                stage_start = std::time::Instant::now();
            }
            if low_mem != 0 {
                build_low_memory_bwt(&fn_l2b, &fn_bwt, &l2b, block_size, false)?;
                if is_meth == 0 {
                    l2b.ctg = Vec::new();
                    l2b.ambi = Vec::new();
                    l2b.mask = Vec::new();
                    l2b.cat_name = Vec::new();
                    l2b.cat_comm = Vec::new();
                }
                let mut bwt = mb_bwt_load_raw(c_bytes_path(&fn_bwt))
                    .ok_or_else(|| index_input_error(&fn_bwt))?;
                crate::bwtgen::release_freed_memory();
                try_mb_bwt_gen_sa(&mut bwt, shift)
                    .map_err(|e| index_message(&[b"'", &fn_bwt, format!("': {e}").as_bytes()]))?;
                try_mb_bwt_save(c_bytes_path(&fn_bwt), &bwt)
                    .map_err(|error| index_output_error(&fn_bwt, error))?;
                drop(bwt);
                if is_meth != 0 {
                    build_low_memory_bwt(&fn_l2b, &fn_meth_bwt, &l2b, block_size, true)?;
                    let mut bwt = mb_bwt_load_raw(c_bytes_path(&fn_meth_bwt))
                        .ok_or_else(|| index_input_error(&fn_meth_bwt))?;
                    crate::bwtgen::release_freed_memory();
                    try_mb_bwt_gen_sa(&mut bwt, shift).map_err(|e| {
                        index_message(&[b"'", &fn_meth_bwt, format!("': {e}").as_bytes()])
                    })?;
                    try_mb_bwt_save(c_bytes_path(&fn_meth_bwt), &bwt)
                        .map_err(|error| index_output_error(&fn_meth_bwt, error))?;
                }
            } else {
                try_l2b_save(c_bytes_path(&fn_l2b), &l2b).map_err(|error| index_output_error(&fn_l2b, error))?;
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
                try_mb_bwt_save(c_bytes_path(&fn_bwt), &bwt)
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
                    try_mb_bwt_save(c_bytes_path(&fn_meth_bwt), &bwt)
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
            l2b.to_str().unwrap().as_bytes(),
            blocked_output.to_str().unwrap().as_bytes(),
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
        assert!(out.starts_with(b"Usage: minibwa raw2bwt <raw.bwt> <recode.bwt>\n"));
    }

    #[test]
    fn index_commands_report_non_utf8_paths_unchanged() {
        let missing = b"/nonexistent-minibwa-rs-dir/in\xff";
        let (ret, out) = main_index(&[&b"index"[..], missing]);
        assert_eq!(ret, 1);
        assert!(out.starts_with(
            b"[E::main_index] could not read input '/nonexistent-minibwa-rs-dir/in\xff': "
        ));
        let (ret, out) = main_fa2bit(&[&b"fa2bit"[..], missing, b"out.l2b"]);
        assert_eq!(ret, 1);
        assert!(out.starts_with(b"[E::main_fa2bit] could not read input '/nonexistent-minibwa-rs-dir/in\xff': "));
        type Command = fn(&[&'static [u8]]) -> (i32, Vec<u8>);
        let commands: [(&'static [u8], &str, Command); 3] = [
            (b"genbwt", "main_genbwt", main_genbwt),
            (b"gensa", "main_gensa", main_gensa),
            (b"raw2bwt", "main_raw2bwt", main_raw2bwt),
        ];
        for (command, name, run) in commands {
            let (ret, out) = run(&[command, missing, b"out"]);
            assert_eq!(ret, 1);
            let mut expected = format!("[E::{name}] could not read input '").into_bytes();
            expected.extend_from_slice(missing);
            expected.extend_from_slice(b"'\n");
            assert_eq!(out, expected);
        }
        let (ret, _) = main_genraw(&[&b"genraw"[..], missing, b"out"]);
        assert_eq!(ret, 1);
    }

    #[cfg(unix)]
    #[test]
    fn index_commands_accept_non_utf8_file_names() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_index_raw_paths_{}_{}",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fa = dir.join(OsStr::from_bytes(b"in\xe9.fa"));
        match fs::write(&fa, b">ctg\nACGTACGTTTGACCAGTACGATCGA\n") {
            Ok(()) => {}
            // macOS APFS refuses file names that are not valid UTF-8.
            Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {
                eprintln!("skipping: the file system rejects non-UTF-8 file names ({error})");
                let _ = fs::remove_dir_all(&dir);
                return;
            }
            Err(error) => panic!("write FASTA: {error}"),
        }
        let dir_bytes = dir.as_os_str().as_bytes();
        let path = |name: &[u8]| [dir_bytes, b"/", name].concat();
        let fa_arg = path(b"in\xe9.fa");
        let prefix = path(b"idx\xfe");
        assert_eq!(main_index(&[&b"index"[..], b"-u", b"2", &fa_arg, &prefix]), (0, Vec::new()));
        let l2b = [&prefix[..], b".l2b"].concat();
        let mbw = [&prefix[..], b".mbw"].concat();
        assert!(l2b_load(OsStr::from_bytes(&l2b)).is_some());
        assert!(mb_bwt_load(OsStr::from_bytes(&mbw)).is_some());

        let pac = path(b"ref\xfd.pac");
        let raw = path(b"ref\xfd.raw");
        let recoded = path(b"ref\xfd.bwt");
        let sampled = path(b"ref\xfd.sa.bwt");
        let genbwt = path(b"gen\xfc.mbw");
        assert_eq!(main_fa2bit(&[&b"fa2bit"[..], b"-p", &fa_arg, &pac]).0, 0);
        assert_eq!(main_genraw(&[&b"genraw"[..], &pac, &raw]).0, 0);
        assert_eq!(main_raw2bwt(&[&b"raw2bwt"[..], &raw, &recoded]).0, 0);
        assert_eq!(main_gensa(&[&b"gensa"[..], b"-r", &raw, &sampled]).0, 0);
        assert_eq!(main_genbwt(&[&b"genbwt"[..], &l2b, &genbwt]).0, 0);
        for output in [&recoded, &sampled, &genbwt] {
            assert!(mb_bwt_load(OsStr::from_bytes(output)).is_some());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
