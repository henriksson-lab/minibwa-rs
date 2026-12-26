#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::align::mb_align_skeleton_with_scratch;
use crate::bwt::{
    mb_bwt_cache, mb_bwt_data_len, mb_bwt_load, mb_bwt_load_mmap, mb_bwt_t, mb_sai_t,
};
use crate::bwt::{mb_sai_v, mb_sai_v_clear};
use crate::kommon::KOM_NT4_TABLE;
use crate::l2bit::{l2b_load, l2b_load_mmap, l2b_meth_convert, l2b_meth_t, l2b_t};
use crate::lchain::{mb128_t, mb_anchor_t, mb_lchain_dp, radix_sort_mb128x};
use crate::mbpriv::{
    mb_cstr_bytes, mb_hash64, mb_hash_str, mb_is_sr_mode, KOM_DBG_FLAG, MB_DBG_ANCHOR,
    MB_DBG_QNAME, MB_DBG_SEED,
};
use crate::options::{
    mb_opt_adap, mb_opt_t, MB_F_METH, MB_F_NO_ALN, MB_F_NO_PAIRING, MB_F_PE, MB_F_PRIMARY5,
};
use crate::pe::{mb_hit_t, mb_pair, mb_pestat_t};
use crate::seed::{
    mb_anchor_sort, mb_anchor_v, mb_anchor_with_scratch, mb_seed_intv, mb_seed_intv_batch,
};
use std::io;
use std::sync::atomic::Ordering;

pub const MB_PARENT_UNSET: i32 = -1;
pub const MB_PARENT_TMP_PRI: i32 = -2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct mb_idx_s {
    pub is_meth: i32,
    pub l2b: l2b_t,
    pub bwt: mb_bwt_t,
}
pub type mb_idx_t = mb_idx_s;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct mb_tbuf_s {
    pub km: bool,
    pub se_len: Vec<i32>,
    pub se_buf: Vec<u8>,
    pub se_seq_offsets: Vec<usize>,
    pub se_sai: Vec<mb_sai_v>,
    pub anchor_v: mb_anchor_v,
    pub anchor_aux: Vec<(i64, i64)>,
    pub anchor_sa: Vec<u64>,
    pub anchor_sa_batch: Vec<(u64, u64)>,
    pub anchor_batch: Vec<(i64, i64)>,
    pub chain_w: Vec<u64>,
    pub align_tseq: Vec<u8>,
    pub align_qseq0: Vec<u8>,
}
pub type mb_tbuf_t = mb_tbuf_s;

/// `prefix` up to its first NUL, followed by `suffix`, as a file name.
fn idx_file_name(prefix: &[u8], suffix: &str) -> std::path::PathBuf {
    let end = prefix.iter().position(|&c| c == 0).unwrap_or(prefix.len());
    let mut name = prefix[..end].to_vec();
    name.extend_from_slice(suffix.as_bytes());
    crate::kommon::c_bytes_path(&name)
}

fn indices_match(l2b: &l2b_t, bwt: &mb_bwt_t, is_meth: i32) -> bool {
    let copies = if is_meth != 0 { 4 } else { 2 };
    l2b.tot_len > 0 && bwt.sa_bit < 64 && l2b.tot_len.checked_mul(copies) == Some(bwt.seq_len)
}

pub(crate) fn validate_mapping_index(idx: &mb_idx_t) -> io::Result<()> {
    let bwt = &idx.bwt;
    let l2b = &idx.l2b;
    let valid_reference = l2b.n_ctg == l2b.ctg.len() as u64
        && l2b.n_ctg > 0
        && l2b.n_ctg <= i32::MAX as u64
        && l2b.n_ambi == l2b.ambi.len() as u64
        && l2b.n_mask == l2b.mask.len() as u64
        && l2b.pac.len() as u64 >= l2b.tot_len.div_ceil(32);
    let valid_bwt = bwt.seq_len < (1u64 << 56)
        && (1..=bwt.seq_len).contains(&bwt.primary)
        && bwt.L2[0] == 0
        && bwt.L2[4] == bwt.seq_len
        && bwt.L2.windows(2).all(|pair| pair[0] <= pair[1])
        && bwt.data_len == mb_bwt_data_len(bwt.seq_len)
        && bwt.data.len() as u64 >= bwt.data_len;
    let valid_samples = bwt.seq_len.checked_shr(bwt.sa_bit).is_some_and(|last| {
        last.checked_add(1) == Some(bwt.n_sa) && bwt.sa.len() as u64 >= bwt.n_sa
    });
    let valid_cache = bwt.pre.is_empty()
        || bwt
            .pre_len
            .checked_mul(2)
            .and_then(|bits| 1usize.checked_shl(bits))
            == Some(bwt.pre.len());
    if indices_match(l2b, bwt, idx.is_meth)
        && valid_reference
        && valid_bwt
        && valid_samples
        && valid_cache
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inconsistent reference or BWT dimensions",
        ))
    }
}

/// Original C global function `mb_idx_load` from `minibwa/map-algo.c:19`.
///
/// `prefix` may be any OS string; on Unix its bytes are used as given, so
/// prefixes that are not valid UTF-8 work as in C.
pub fn mb_idx_load<P: AsRef<std::ffi::OsStr> + ?Sized>(
    prefix: &P,
    is_meth: i32,
) -> Option<mb_idx_t> {
    let prefix = crate::kommon::os_str_bytes(prefix.as_ref());
    let t0 = std::env::var_os("MINIBWA_RS_LOAD_TIMING").map(|_| std::time::Instant::now());
    let l2b = l2b_load(idx_file_name(&prefix, ".l2b"))?;
    let t_l2b = t0.map(|t0| {
        let t_l2b = std::time::Instant::now();
        eprintln!(
            "[minibwa-rs load] l2b {:.3} ms",
            (t_l2b - t0).as_secs_f64() * 1000.0
        );
        t_l2b
    });
    let bwt_name = idx_file_name(&prefix, if is_meth != 0 { ".meth.mbw" } else { ".mbw" });
    let mut bwt = mb_bwt_load(bwt_name)?;
    if !indices_match(&l2b, &bwt, is_meth) {
        return None;
    }
    let t_bwt = t_l2b.map(|t_l2b| {
        let t_bwt = std::time::Instant::now();
        eprintln!(
            "[minibwa-rs load] bwt {:.3} ms",
            (t_bwt - t_l2b).as_secs_f64() * 1000.0
        );
        t_bwt
    });
    mb_bwt_cache(&mut bwt, 10);
    if let (Some(t0), Some(t_bwt)) = (t0, t_bwt) {
        let t_cache = std::time::Instant::now();
        eprintln!(
            "[minibwa-rs load] cache {:.3} ms",
            (t_cache - t_bwt).as_secs_f64() * 1000.0
        );
        eprintln!(
            "[minibwa-rs load] total {:.3} ms",
            (t_cache - t0).as_secs_f64() * 1000.0
        );
    }
    Some(mb_idx_t {
        is_meth: (is_meth != 0) as i32,
        l2b,
        bwt,
    })
}

/// Original C global function `mb_idx_load_mmap` from `minibwa/map-algo.c`.
///
/// Load an index backed by memory-mapped files where supported.
///
/// The index files must remain unchanged, including their length, for as long
/// as the returned index or any of its clones are in use.
pub fn mb_idx_load_mmap<P: AsRef<std::ffi::OsStr> + ?Sized>(
    prefix: &P,
    is_meth: i32,
    preload: i32,
) -> Option<mb_idx_t> {
    let prefix = crate::kommon::os_str_bytes(prefix.as_ref());
    let l2b = l2b_load_mmap(idx_file_name(&prefix, ".l2b"), preload)?;
    let bwt_name = idx_file_name(&prefix, if is_meth != 0 { ".meth.mbw" } else { ".mbw" });
    let mut bwt = mb_bwt_load_mmap(bwt_name, preload)?;
    if !indices_match(&l2b, &bwt, is_meth) {
        return None;
    }
    mb_bwt_cache(&mut bwt, 10);
    Some(mb_idx_t {
        is_meth: (is_meth != 0) as i32,
        l2b,
        bwt,
    })
}

/// Original C global function `mb_idx_destroy` from `minibwa/map-algo.c:43`.
pub fn mb_idx_destroy(idx: Option<mb_idx_t>) {
    drop(idx);
}

/// Original C global function `mb_idx_ctg_name` from `minibwa/map-algo.c:52`.
pub fn mb_idx_ctg_name(idx: &mb_idx_t, tid: i32) -> Option<&[u8]> {
    if tid >= 0 && tid < idx.l2b.n_ctg as i32 {
        Some(&idx.l2b.ctg[tid as usize].name)
    } else {
        None
    }
}

/// Original C global function `mb_idx_ctg_len` from `minibwa/map-algo.c:57`.
pub fn mb_idx_ctg_len(idx: &mb_idx_t, tid: i32) -> i64 {
    if tid >= 0 && tid < idx.l2b.n_ctg as i32 {
        idx.l2b.ctg[tid as usize].len as i64
    } else {
        -1
    }
}

/// Original C global function `mb_tbuf_init` from `minibwa/map-algo.c:59`.
pub fn mb_tbuf_init(no_kalloc: i32) -> mb_tbuf_t {
    mb_tbuf_t {
        km: no_kalloc == 0,
        se_len: Vec::new(),
        se_buf: Vec::new(),
        se_seq_offsets: Vec::new(),
        se_sai: Vec::new(),
        anchor_v: mb_anchor_v::default(),
        anchor_aux: Vec::new(),
        anchor_sa: Vec::new(),
        anchor_sa_batch: Vec::new(),
        anchor_batch: Vec::new(),
        chain_w: Vec::new(),
        align_tseq: Vec::new(),
        align_qseq0: Vec::new(),
    }
}

/// Original C global function `mb_tbuf_km` from `minibwa/map-algo.c:67`.
pub fn mb_tbuf_km(b: &mut mb_tbuf_t) -> bool {
    b.km
}

/// Original C global function `mb_tbuf_destroy` from `minibwa/map-algo.c:72`.
pub fn mb_tbuf_destroy(b: Option<mb_tbuf_t>) {
    drop(b);
}

/// Original C global function `mb_tbuf_reset` from `minibwa/map-algo.c:78`.
pub fn mb_tbuf_reset(b: &mut mb_tbuf_t, max_blk_sz: i64) -> i32 {
    if !b.km {
        return 0;
    }
    let max_sz = max_blk_sz.clamp(1, 1 << 28) as usize;
    let mut largest = 0usize;
    let mut capacity = 0usize;
    macro_rules! account_typed {
        ($vec:expr, $ty:ty) => {{
            let bytes = $vec.capacity() * std::mem::size_of::<$ty>();
            largest = largest.max(bytes);
            capacity = capacity.saturating_add(bytes);
        }};
    }

    account_typed!(b.se_len, i32);
    account_typed!(b.se_buf, u8);
    account_typed!(b.se_seq_offsets, usize);
    account_typed!(b.se_sai, mb_sai_v);
    for sai in &b.se_sai {
        let bytes = sai.a.capacity() * std::mem::size_of::<mb_sai_t>();
        largest = largest.max(bytes);
        capacity = capacity.saturating_add(bytes);
    }
    account_typed!(b.anchor_v.a, mb_anchor_t);
    account_typed!(b.anchor_aux, (i64, i64));
    account_typed!(b.anchor_sa, u64);
    account_typed!(b.anchor_sa_batch, (u64, u64));
    account_typed!(b.anchor_batch, (i64, i64));
    account_typed!(b.chain_w, u64);
    account_typed!(b.align_tseq, u8);
    account_typed!(b.align_qseq0, u8);

    if largest > max_sz || capacity > max_sz.saturating_mul(2) {
        b.se_len = Vec::new();
        b.se_buf = Vec::new();
        b.se_seq_offsets = Vec::new();
        b.se_sai = Vec::new();
        b.anchor_v = mb_anchor_v::default();
        b.anchor_aux = Vec::new();
        b.anchor_sa = Vec::new();
        b.anchor_sa_batch = Vec::new();
        b.anchor_batch = Vec::new();
        b.chain_w = Vec::new();
        b.align_tseq = Vec::new();
        b.align_qseq0 = Vec::new();
        1
    } else {
        0
    }
}

/// Original C global function `mb_cal_mblen` from `minibwa/map-algo.c:97`.
pub fn mb_cal_mblen(n: i32, a: &[mb_anchor_t], blen_: &mut i32) -> i32 {
    *blen_ = 0;
    if n <= 0 {
        return 0;
    }
    let mut mlen = a[0].len as i64;
    let mut blen = a[0].len as i64;
    for i in 1..n as usize {
        let span = i64::from(a[i].len);
        let tl = a[i].tpos - a[i - 1].tpos;
        let ql = i64::from(a[i].qpos) - i64::from(a[i - 1].qpos);
        blen += tl.max(ql);
        mlen += if tl > span && ql > span {
            span
        } else {
            tl.min(ql)
        };
    }
    *blen_ = blen as i32;
    mlen as i32
}

/// Original C static function `mb_cal_fuzzy_len` from `minibwa/map-algo.c:115`.
pub fn mb_cal_fuzzy_len(r: &mut mb_hit_t, a: &[mb_anchor_t]) {
    r.mlen = mb_cal_mblen(r.cnt, &a[r.as_ as usize..], &mut r.blen);
}

/// Original C static function `mb_hit_set_coor` from `minibwa/map-algo.c:120`.
pub fn mb_hit_set_coor(r: &mut mb_hit_t, qlen: i32, l2b: &l2b_t, a: &[mb_anchor_t]) {
    let k = r.as_ as usize;
    let ak0 = &a[k];
    let ak1 = &a[k + r.cnt as usize - 1];
    r.tid = (ak0.sid >> 1) as i64;
    r.set_rev((ak0.sid & 1) as u8);
    r.ts = ak0.tpos + 1 - ak0.len as i64;
    r.te = ak1.tpos + 1;
    if r.rev() == 0 {
        r.qs = ak0.qpos + 1 - ak0.len;
        r.qe = ak1.qpos + 1;
    } else {
        r.qs = qlen - (ak1.qpos + 1);
        r.qe = qlen - (ak0.qpos + 1 - ak0.len);
    }
    mb_cal_fuzzy_len(r, a);
}

/// Original C global function `mb_cal_high_cov` from `minibwa/map-algo.c:139`.
pub fn mb_cal_high_cov(km: (), n: i32, sai: &[mb_sai_t], max_occ: i32) -> i32 {
    let mut b = Vec::new();
    for x in sai.iter().take(n as usize) {
        if x.size > max_occ as u64 {
            b.push(x.info);
        }
    }
    if b.is_empty() {
        return 0;
    }
    b.sort_unstable();
    let mut hi_st = (b[0] >> 32) as i32;
    let mut hi_en = b[0] as u32 as i32;
    let mut hi_cov = 0;
    for &x in b.iter().skip(1) {
        let st = (x >> 32) as i32;
        let en = x as u32 as i32;
        if st > hi_en {
            hi_cov += hi_en - hi_st;
            hi_st = st;
            hi_en = en;
        } else {
            hi_en = hi_en.max(en);
        }
    }
    hi_cov + hi_en - hi_st
}

/// Original C global function `mb_sync_high_cov` from `minibwa/map-algo.c:165`.
pub fn mb_sync_high_cov(n: i32, h: &mut [mb_hit_t]) {
    let mut max_frac = 0u8;
    for x in h.iter().take(n as usize) {
        max_frac = max_frac.max(x.frac_high());
    }
    for x in h.iter_mut().take(n as usize) {
        x.set_frac_high(max_frac);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l2bit::{l2b_ctg_t, l2b_t};
    use crate::options::{mb_opt_init, mb_opt_t, MB_F_NO_ALN, MB_F_PE};
    use crate::pe::mb_extra_t;

    #[test]
    fn map_sai_rejects_qlen_inconsistent_with_sequence() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let seq = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT".as_slice();
        let mut b = mb_tbuf_init(1);
        for qlen in [seq.len() as i64 + 1, -1, i64::from(i32::MAX) + 1] {
            let mut u = mb_sai_v::default();
            u.a.push(crate::bwt::mb_sai_t {
                x: [1, 0],
                size: 1,
                info: 19,
            });
            u.n = 1;
            let mut n_hit = -1;
            let hits = mb_map_sai(
                &opt,
                &idx,
                qlen,
                seq,
                crate::l2bit::l2b_meth_t::L2B_METH_NONE,
                &mut u,
                &mut n_hit,
                &mut b,
                None,
            );
            assert!(hits.is_empty(), "qlen {qlen}");
            assert_eq!((n_hit, u.n), (0, 0), "qlen {qlen}");
        }
    }

    #[test]
    fn match_length_uses_the_distance_between_large_reference_positions() {
        let boundary = i64::from(i32::MAX);
        let anchors = [
            mb_anchor_t {
                len: 20,
                qpos: 19,
                tpos: boundary - 10,
                ..Default::default()
            },
            mb_anchor_t {
                len: 20,
                qpos: 39,
                tpos: boundary + 10,
                ..Default::default()
            },
        ];
        let mut blen = 0;
        assert_eq!(mb_cal_mblen(2, &anchors, &mut blen), 40);
        assert_eq!(blen, 40);
    }

    #[test]
    fn debug_qname_helpers_use_c_string_boundaries() {
        assert_eq!(dbg_qname_or_star(Some(b"read\0hidden")), b"read");
        assert_eq!(dbg_qname_or_star(None), b"*");
        assert_eq!(dbg_qname_printf(Some(b"read\0hidden")), b"read");
        assert_eq!(dbg_qname_printf(None), b"(null)");
        // Non-UTF-8 bytes are kept, not replaced with U+FFFD.
        assert_eq!(dbg_qname_or_star(Some(b"r\xff\0x")), b"r\xff");
    }

    #[test]
    fn idx_load_reads_real_chrm_index() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        assert_eq!(idx.is_meth, 0);
        assert_eq!(mb_idx_ctg_name(&idx, 0), Some(&b"chrM"[..]));
        assert_eq!(mb_idx_ctg_len(&idx, 0), 16569);
        assert_eq!(mb_idx_ctg_name(&idx, 1), None);
        assert_eq!(mb_idx_ctg_len(&idx, -1), -1);
        assert_eq!(idx.bwt.pre_len, 10);
    }

    #[test]
    fn idx_load_mmap_matches_owned_loader() {
        let owned = mb_idx_load("minibwa/chrM-human", 0).expect("load owned index");
        let mapped = mb_idx_load_mmap("minibwa/chrM-human", 0, 0).expect("load mmap index");
        assert_eq!(mapped.is_meth, owned.is_meth);
        assert_eq!(mapped.l2b, owned.l2b);
        assert_eq!(mapped.bwt.primary, owned.bwt.primary);
        assert_eq!(mapped.bwt.L2, owned.bwt.L2);
        assert_eq!(mapped.bwt.seq_len, owned.bwt.seq_len);
        assert_eq!(mapped.bwt.data, owned.bwt.data);
        assert_eq!(mapped.bwt.n_sa, owned.bwt.n_sa);
        assert_eq!(mapped.bwt.sa, owned.bwt.sa);
        assert_eq!(mapped.bwt.pre_len, owned.bwt.pre_len);
        assert_eq!(mapped.bwt.pre, owned.bwt.pre);
    }

    #[test]
    fn idx_load_prefix_stops_at_embedded_nul_like_c() {
        let idx = mb_idx_load("minibwa/chrM-human\0hidden", 0).expect("load index");
        assert_eq!(idx.is_meth, 0);
        assert_eq!(mb_idx_ctg_name(&idx, 0), Some(&b"chrM"[..]));
        assert_eq!(mb_idx_ctg_len(&idx, 0), 16569);
    }

    #[test]
    fn idx_load_rejects_mismatched_component_lengths_and_missing_sa() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_incompatible_index_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let prefix = dir.join("chrM");
        let prefix_str = prefix.to_str().unwrap();
        std::fs::copy("minibwa/chrM-human.l2b", prefix.with_extension("l2b")).unwrap();
        std::fs::copy("minibwa/chrM-human.mbw", prefix.with_extension("meth.mbw")).unwrap();
        assert!(mb_idx_load(prefix_str, 1).is_none());
        assert!(mb_idx_load_mmap(prefix_str, 1, 0).is_none());

        let mut bwt = mb_bwt_load("minibwa/chrM-human.mbw").unwrap();
        bwt.sa_bit = u32::MAX;
        bwt.sa = Default::default();
        bwt.n_sa = 0;
        crate::bwt::try_mb_bwt_save(prefix.with_extension("mbw"), &bwt).unwrap();
        assert!(mb_bwt_load(prefix.with_extension("mbw")).is_some());
        assert!(mb_idx_load(prefix_str, 0).is_none());
        assert!(mb_idx_load_mmap(prefix_str, 0, 0).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn idx_load_rejects_legacy_empty_index() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_legacy_empty_index_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let prefix = dir.join("empty");
        crate::l2bit::try_l2b_save(prefix.with_extension("l2b"), &l2b_t::default()).unwrap();
        let mut bwt = crate::bwt::mb_bwt_init_from_raw(1, &[], 0, 0);
        crate::bwt::try_mb_bwt_save(prefix.with_extension("mbw"), &bwt).unwrap();
        crate::bwt::mb_bwt_cache(&mut bwt, 10);
        assert!(bwt.pre.is_empty());
        assert!(mb_idx_load(prefix.to_str().unwrap(), 0).is_none());
        assert!(mb_idx_load_mmap(prefix.to_str().unwrap(), 0, 0).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_spanning_adjacent_contigs_is_mapped_with_clipping() {
        // Upstream leaves such reads unmapped: the read matches the
        // concatenated text uniquely in full, and that occurrence crosses the
        // contig boundary and was dropped (DECISIONS.md).
        let dir = std::env::temp_dir().join(format!("minibwa_rs_junction_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut x = 12345u64;
        let mut base = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ACGT"[(x >> 33) as usize & 3]
        };
        let c1: Vec<u8> = (0..3000).map(|_| base()).collect();
        let c2: Vec<u8> = (0..3000).map(|_| base()).collect();
        let mut fa = b">c1\n".to_vec();
        fa.extend_from_slice(&c1);
        fa.extend_from_slice(b"\n>c2\n");
        fa.extend_from_slice(&c2);
        fa.push(b'\n');
        let fa_path = dir.join("two.fa");
        let prefix = dir.join("two");
        std::fs::write(&fa_path, fa).unwrap();
        let args = [
            "index".to_string(),
            fa_path.to_string_lossy().into_owned(),
            prefix.to_string_lossy().into_owned(),
        ];
        assert_eq!(crate::index::main_index(&args).0, 0);
        let idx = mb_idx_load(prefix.to_str().unwrap(), 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let rc = |s: &[u8]| -> Vec<u8> {
            s.iter()
                .rev()
                .map(|&c| match c {
                    b'A' => b'T',
                    b'C' => b'G',
                    b'G' => b'C',
                    _ => b'A',
                })
                .collect()
        };
        for (k, rev) in [(120usize, false), (75, false), (30, false), (120, true)] {
            let mut read = c1[c1.len() - k..].to_vec();
            read.extend_from_slice(&c2[..150 - k]);
            if rev {
                read = rc(&read);
            }
            let mut n_hit = 0;
            let hits = mb_map(&opt, &idx, 150, &read, 0, &mut n_hit, None, Some(b"j"));
            let hits = &hits[..n_hit as usize];
            // Each part is found on its own contig with its exact extent.
            let part = |tid: i64, ts: i64, len: i64| {
                hits.iter()
                    .any(|h| h.tid == tid && h.ts == ts && h.te == ts + len && (h.qe - h.qs) as i64 == len)
            };
            assert!(part(0, 3000 - k as i64, k as i64), "k={k} rev={rev} {hits:?}");
            assert!(part(1, 0, 150 - k as i64), "k={k} rev={rev} {hits:?}");
            let primary = hits.iter().find(|h| h.id == h.parent).unwrap();
            assert_eq!(primary.tid, if k >= 75 { 0 } else { 1 }, "k={k}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_gap_penalty_preserves_upstream_double_intermediate() {
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        assert_eq!(chain_gap_penalty(&opt), 0.152_f32);
    }

    #[test]
    fn map_no_aln_finds_real_chrm_hits() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_NO_ALN;
        let seq: &[u8] = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT";
        let mut n_hit = 0;
        let hits = mb_map(
            &opt,
            &idx,
            seq.len() as i32,
            seq,
            0,
            &mut n_hit,
            None,
            Some(b"chrM_prefix"),
        );
        assert_eq!(n_hit as usize, hits.len());
        assert!(n_hit > 0);
        assert!(hits.iter().all(|h| h.tid == 0));
        assert!(hits.iter().any(|h| h.qs == 0 && h.qe >= 19));
    }

    #[test]
    fn map_batch_no_aln_matches_single_read_counts() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_NO_ALN;
        opt.flag &= !MB_F_PE;
        opt.sb_seq = 2;
        opt.sb_len = 1000;
        let seqs: [&[u8]; 2] = [
            b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT",
            b"ATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT",
        ];
        let qlen = seqs.iter().map(|s| s.len() as i32).collect::<Vec<_>>();
        let mut n_hit = vec![0i32; seqs.len()];
        let names: [&[u8]; 2] = [b"r0", b"r1"];
        let hits = mb_map_batch(
            &opt,
            &idx,
            seqs.len() as i32,
            &qlen,
            &seqs,
            &mut n_hit,
            None,
            Some(&names),
        );
        assert_eq!(hits.len(), seqs.len());
        for i in 0..seqs.len() {
            let mut n_single = 0;
            let single = mb_map(
                &opt,
                &idx,
                qlen[i],
                seqs[i],
                0,
                &mut n_single,
                None,
                Some(names[i]),
            );
            assert_eq!(n_hit[i], n_single);
            assert_eq!(hits[i].len(), single.len());
        }
    }

    #[test]
    fn mapping_api_rejects_query_lengths_beyond_the_buffers() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let mut n_hit = [0];
        let error = try_mb_map(&opt, &idx, 20, b"A", 0, &mut n_hit[0], None, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let error =
            try_mb_map_batch(&opt, &idx, 1, &[20], &[b"A"], &mut n_hit, None, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let error =
            try_mb_map_batch(&opt, &idx, 2, &[1], &[b"A"], &mut n_hit, None, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let mut n_hit = [3, 5];
        let error = try_mb_map_batch(
            &opt,
            &idx,
            2,
            &[i32::MIN, -1],
            &[b"A", b"A"],
            &mut n_hit,
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(n_hit, [0, 0]);
    }

    #[test]
    fn mapping_apis_reject_an_incomplete_suffix_array() {
        let mut idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
        idx.bwt.sa = Default::default();
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let mut n_hit = [0];
        let error = try_mb_map(&opt, &idx, 1, b"A", 0, &mut n_hit[0], None, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let error =
            try_mb_map_batch(&opt, &idx, 1, &[1], &[b"A"], &mut n_hit, None, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let mut out = Vec::new();
        let error = crate::map_main::try_mb_map_file_write(
            &opt,
            &idx,
            &["minibwa/test/chrM-read_1.fa.gz"],
            &mut out,
            Some("@HD\tVN:1.6\n"),
            None,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(out.is_empty());
    }

    #[test]
    fn methylation_api_calls_require_methylation_index() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_METH | MB_F_NO_ALN;
        opt.flag &= !MB_F_PE;
        let seq: &[u8] = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT";

        let mut n_single = -1;
        let single = mb_map(
            &opt,
            &idx,
            seq.len() as i32,
            seq,
            1,
            &mut n_single,
            None,
            Some(b"meth-single"),
        );
        assert!(single.is_empty());
        assert_eq!(n_single, 0);

        let mut n_hit = [123];
        let batch = mb_map_batch(
            &opt,
            &idx,
            1,
            &[seq.len() as i32],
            &[seq],
            &mut n_hit,
            None,
            Some(&[b"meth-batch"]),
        );
        assert!(batch.is_empty());
        assert_eq!(n_hit[0], 123);
    }

    #[test]
    fn thread_buffer_flags_follow_no_kalloc() {
        let mut with_km = mb_tbuf_init(0);
        let mut without_km = mb_tbuf_init(1);
        assert!(mb_tbuf_km(&mut with_km));
        assert!(!mb_tbuf_km(&mut without_km));
        assert_eq!(mb_tbuf_reset(&mut with_km, 1024), 0);
        mb_tbuf_destroy(Some(without_km));
    }

    #[test]
    fn mblen_and_hit_coordinates_match_anchor_chain() {
        let anchors = vec![
            mb_anchor_t {
                sid: 0,
                len: 10,
                qpos: 19,
                tpos: 109,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                len: 8,
                qpos: 39,
                tpos: 129,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                len: 12,
                qpos: 59,
                tpos: 149,
                ..Default::default()
            },
        ];
        let mut blen = 0;
        assert_eq!(mb_cal_mblen(anchors.len() as i32, &anchors, &mut blen), 30);
        assert_eq!(blen, 50);

        let l2b = l2b_t {
            tot_len: 1000,
            n_ctg: 1,
            m_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"ctg"[..].into(),
                comm: None,
                len: 1000,
                off: 0,
            }],
            ..Default::default()
        };
        let mut hit = mb_hit_t {
            cnt: anchors.len() as i32,
            as_: 0,
            ..Default::default()
        };
        mb_hit_set_coor(&mut hit, 100, &l2b, &anchors);
        assert_eq!((hit.tid, hit.rev(), hit.ts, hit.te), (0, 0, 100, 150));
        assert_eq!((hit.qs, hit.qe, hit.mlen, hit.blen), (10, 60, 30, 50));

        let mut rev = hit.clone();
        let mut rev_anchors = anchors.clone();
        for a in &mut rev_anchors {
            a.sid = 1;
        }
        mb_hit_set_coor(&mut rev, 100, &l2b, &rev_anchors);
        assert_eq!((rev.rev(), rev.qs, rev.qe), (1, 40, 90));
    }

    #[test]
    fn high_cov_intervals_are_merged_and_synced() {
        let sai = vec![
            mb_sai_t {
                size: 20,
                info: (10u64 << 32) | 30,
                ..Default::default()
            },
            mb_sai_t {
                size: 5,
                info: (100u64 << 32) | 110,
                ..Default::default()
            },
            mb_sai_t {
                size: 30,
                info: (25u64 << 32) | 40,
                ..Default::default()
            },
            mb_sai_t {
                size: 40,
                info: (50u64 << 32) | 60,
                ..Default::default()
            },
        ];
        assert_eq!(mb_cal_high_cov((), sai.len() as i32, &sai, 10), 40);

        let mut hits = vec![
            mb_hit_t {
                flags: mb_hit_t::flags_with(0, 0, 0, 0, 0, 0, 0, 0, 3),
                ..Default::default()
            },
            mb_hit_t {
                flags: mb_hit_t::flags_with(0, 0, 0, 0, 0, 0, 0, 0, 9),
                ..Default::default()
            },
            mb_hit_t {
                flags: mb_hit_t::flags_with(0, 0, 0, 0, 0, 0, 0, 0, 1),
                ..Default::default()
            },
        ];
        mb_sync_high_cov(hits.len() as i32, &mut hits);
        assert_eq!(
            hits.iter().map(|h| h.frac_high()).collect::<Vec<_>>(),
            vec![9, 9, 9]
        );
    }

    #[test]
    fn generated_hits_are_sorted_and_coordinate_filled() {
        let l2b = l2b_t {
            tot_len: 1000,
            n_ctg: 1,
            m_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"ctg"[..].into(),
                comm: None,
                len: 1000,
                off: 0,
            }],
            ..Default::default()
        };
        let anchors = vec![
            mb_anchor_t {
                sid: 0,
                len: 10,
                qpos: 19,
                tpos: 109,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                len: 8,
                qpos: 39,
                tpos: 129,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                len: 12,
                qpos: 79,
                tpos: 179,
                ..Default::default()
            },
        ];
        let u = vec![(50u64 << 32) | 2, (80u64 << 32) | 1];
        let hits = mb_gen_hit((), 17, 100, &l2b, u.len() as i32, &u, &anchors);
        assert_eq!(hits.len(), 2);
        assert!(hits[0].score >= hits[1].score);
        assert_eq!((hits[0].id, hits[0].parent), (0, MB_PARENT_UNSET));
        assert_eq!((hits[0].score, hits[0].score0, hits[0].cnt), (80, 80, 1));
        assert_eq!(
            (hits[0].as_, hits[0].qs, hits[0].qe, hits[0].ts, hits[0].te),
            (2, 68, 80, 168, 180)
        );
        assert_eq!((hits[1].score, hits[1].cnt, hits[1].as_), (50, 2, 0));
    }

    #[test]
    fn split_hit_recalculates_both_halves() {
        let l2b = l2b_t {
            tot_len: 1000,
            n_ctg: 1,
            m_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"ctg"[..].into(),
                comm: None,
                len: 1000,
                off: 0,
            }],
            ..Default::default()
        };
        let anchors = vec![
            mb_anchor_t {
                sid: 0,
                len: 10,
                qpos: 19,
                tpos: 109,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                len: 8,
                qpos: 39,
                tpos: 129,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                len: 12,
                qpos: 59,
                tpos: 149,
                ..Default::default()
            },
        ];
        let mut left = mb_hit_t {
            id: 7,
            parent: 7,
            cnt: 3,
            score: 99,
            as_: 0,
            flags: mb_hit_t::flags_with(0, 0, 1, 0, 0, 0, 0, 0, 0),
            p: Some(mb_extra_t::default().boxed()),
            ..Default::default()
        };
        mb_hit_set_coor(&mut left, 100, &l2b, &anchors);
        let mut right = mb_hit_t::default();
        mb_split_hit(&mut left, &mut right, 1, 100, &anchors, &l2b);
        assert_eq!(
            (left.cnt, left.score, left.qs, left.qe, left.split()),
            (1, 33, 10, 20, 1)
        );
        assert_eq!(
            (right.id, right.parent, right.cnt, right.score, right.as_),
            (-1, MB_PARENT_TMP_PRI, 2, 66, 1)
        );
        assert_eq!(
            (
                right.sam_pri(),
                right.p.is_none(),
                right.qs,
                right.qe,
                right.split()
            ),
            (0, true, 32, 60, 2)
        );

        // C adds the double .499 to the float product: 4000001 * (2/3) is
        // 2666667.5f; in f32, 2666667.5 + 0.499 rounds up to 2666668.
        let mut big = mb_hit_t {
            cnt: 3,
            score: 4_000_001,
            ..Default::default()
        };
        let mut big2 = mb_hit_t::default();
        mb_split_hit(&mut big, &mut big2, 1, 100, &anchors, &l2b);
        assert_eq!((big2.score, big.score), (2_666_667, 1_333_334));
    }

    #[test]
    fn parent_and_sync_logic_matches_primary_selection() {
        let mut hits = vec![
            mb_hit_t {
                id: 5,
                parent: 5,
                qs: 0,
                qe: 100,
                score: 100,
                ..Default::default()
            },
            mb_hit_t {
                id: 8,
                parent: 5,
                qs: 10,
                qe: 90,
                score: 80,
                ..Default::default()
            },
            mb_hit_t {
                id: 9,
                parent: MB_PARENT_TMP_PRI,
                qs: 120,
                qe: 160,
                score: 40,
                ..Default::default()
            },
        ];
        mb_sync_hits((), hits.len() as i32, &mut hits);
        assert_eq!(
            hits.iter().map(|h| (h.id, h.parent)).collect::<Vec<_>>(),
            vec![(0, 0), (1, 0), (2, 2)]
        );
        assert_eq!(
            hits.iter().map(|h| h.sam_pri()).collect::<Vec<_>>(),
            vec![1, 0, 0]
        );

        mb_set_sam_pri(hits.len() as i32, &mut hits, 1);
        assert_eq!(
            hits.iter().map(|h| h.sam_pri()).collect::<Vec<_>>(),
            vec![1, 0, 0]
        );

        let mut parent_hits = vec![
            mb_hit_t {
                qs: 0,
                qe: 100,
                score: 100,
                parent: MB_PARENT_UNSET,
                ..Default::default()
            },
            mb_hit_t {
                qs: 20,
                qe: 80,
                score: 60,
                parent: MB_PARENT_UNSET,
                ..Default::default()
            },
            mb_hit_t {
                qs: 130,
                qe: 170,
                score: 30,
                parent: MB_PARENT_UNSET,
                ..Default::default()
            },
        ];
        mb_set_parent(
            (),
            0.5,
            10,
            parent_hits.len() as i32,
            &mut parent_hits,
            0,
            0,
        );
        assert_eq!(
            parent_hits
                .iter()
                .map(|h| (h.id, h.parent))
                .collect::<Vec<_>>(),
            vec![(0, 0), (1, 0), (2, 2)]
        );
    }

    #[test]
    fn select_sub_sort_and_filter_compact_hits() {
        let mut hits = vec![
            mb_hit_t {
                id: 0,
                parent: 0,
                qs: 0,
                qe: 100,
                tid: 0,
                ts: 0,
                te: 100,
                score: 100,
                hash: 3,
                ..Default::default()
            },
            mb_hit_t {
                id: 1,
                parent: 0,
                qs: 10,
                qe: 90,
                tid: 0,
                ts: 10,
                te: 90,
                score: 80,
                hash: 1,
                p: Some(
                    mb_extra_t {
                        dp_max: 90,
                        ..Default::default()
                    }
                    .boxed(),
                ),
                ..Default::default()
            },
            mb_hit_t {
                id: 2,
                parent: 0,
                qs: 0,
                qe: 100,
                tid: 0,
                ts: 0,
                te: 100,
                score: 70,
                hash: 9,
                ..Default::default()
            },
        ];
        let mut n = hits.len() as i32;
        mb_select_sub((), 0.5, 0, 1, &mut n, &mut hits);
        assert_eq!(n, 2);
        assert_eq!(
            hits.iter().map(|h| (h.id, h.parent)).collect::<Vec<_>>(),
            vec![(0, 0), (1, 0)]
        );

        hits[0].score = 30;
        hits[1].score = 20;
        hits[1].p = Some(
            mb_extra_t {
                dp_max: 120,
                ..Default::default()
            }
            .boxed(),
        );
        mb_hit_sort((), &mut n, &mut hits);
        assert_eq!(hits.iter().map(|h| h.hash).collect::<Vec<_>>(), vec![1, 3]);

        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.min_chain_score = 40;
        opt.min_dp_max = 50;
        opt.a = 2;
        hits[0].mlen = 100;
        hits[1].mlen = 10;
        hits[1].p = Some(
            mb_extra_t {
                dp_max: 200,
                ..Default::default()
            }
            .boxed(),
        );
        mb_filter_hits(&opt, 100, &mut n, &mut hits);
        assert_eq!(n, 1);
        assert_eq!(hits[0].hash, 1);
    }

    #[test]
    fn squeeze_anchors_updates_hit_offsets_in_offset_order() {
        let mut anchors = vec![
            mb_anchor_t {
                qpos: 0,
                ..Default::default()
            },
            mb_anchor_t {
                qpos: 1,
                ..Default::default()
            },
            mb_anchor_t {
                qpos: 20,
                ..Default::default()
            },
            mb_anchor_t {
                qpos: 21,
                ..Default::default()
            },
            mb_anchor_t {
                qpos: 40,
                ..Default::default()
            },
        ];
        let mut hits = vec![
            mb_hit_t {
                as_: 4,
                cnt: 1,
                ..Default::default()
            },
            mb_hit_t {
                as_: 2,
                cnt: 2,
                ..Default::default()
            },
        ];
        let n = mb_squeeze_a((), hits.len() as i32, &mut hits, &mut anchors);
        assert_eq!(n, 3);
        assert_eq!(hits.iter().map(|h| h.as_).collect::<Vec<_>>(), vec![2, 0]);
        assert_eq!(
            anchors.iter().take(3).map(|a| a.qpos).collect::<Vec<_>>(),
            vec![20, 21, 40]
        );
    }

    #[test]
    fn mapq_sets_primary_secondary_and_inversion_neighbor_quality() {
        let mut hits = vec![
            mb_hit_t {
                id: 0,
                parent: 0,
                score: 100,
                score0: 100,
                subsc: 40,
                mlen: 90,
                blen: 100,
                p: Some(
                    mb_extra_t {
                        dp_max: 120,
                        dp_max2: 60,
                        ..Default::default()
                    }
                    .boxed(),
                ),
                tid: 0,
                ts: 10,
                ..Default::default()
            },
            mb_hit_t {
                id: 1,
                parent: 0,
                score: 70,
                score0: 70,
                tid: 0,
                ts: 30,
                ..Default::default()
            },
            mb_hit_t {
                id: 2,
                parent: 2,
                flags: mb_hit_t::flags_with(0, 0, 0, 0, 1, 0, 0, 0, 0),
                tid: 0,
                ts: 20,
                ..Default::default()
            },
            mb_hit_t {
                id: 3,
                parent: 3,
                score: 90,
                score0: 90,
                subsc: 40,
                mlen: 85,
                blen: 100,
                p: Some(
                    mb_extra_t {
                        dp_max: 100,
                        dp_max2: 40,
                        ..Default::default()
                    }
                    .boxed(),
                ),
                tid: 0,
                ts: 40,
                ..Default::default()
            },
        ];
        mb_set_mapq((), 150, hits.len() as i32, &mut hits, 40, 2, 1, 325);
        assert!(hits[0].mapq > 0);
        assert_eq!(hits[1].mapq, 0);
        assert_eq!(hits[2].mapq, hits[0].mapq.min(hits[3].mapq));
    }

    #[test]
    fn short_read_mapq_uses_c_rounding_constant() {
        let mut hits = [mb_hit_t {
            id: 0,
            parent: 0,
            score: 50,
            score0: 50,
            mlen: 36,
            blen: 50,
            p: Some(
                mb_extra_t {
                    dp_max: 2000,
                    dp_max2: 468,
                    ..Default::default()
                }
                .boxed(),
            ),
            ..Default::default()
        }];
        hits[0].set_seed_ratio(50);
        mb_set_mapq((), 50, 1, &mut hits, 40, 55, 1, 325);
        assert_eq!(hits[0].mapq, 27);
    }
}

/// Original C global function `mb_gen_hit` from `minibwa/map-algo.c:174`.
pub fn mb_gen_hit(
    km: (),
    hash: u32,
    qlen: i32,
    l2b: &l2b_t,
    n_u: i32,
    u: &[u64],
    a: &[mb_anchor_t],
) -> Vec<mb_hit_t> {
    if n_u <= 0 {
        return Vec::new();
    }
    let mut z = Vec::with_capacity(n_u as usize);
    let mut k = 0usize;
    for &ui in u.iter().take(n_u as usize) {
        let h = (mb_hash64(
            (mb_hash64(a[k].tpos as u64).wrapping_add(mb_hash64(a[k].qpos as u64))) ^ hash as u64,
        ) & 0xffff_ffff) as u32;
        let x = ui ^ h as u64;
        let y = ((k as u64) << 32) | (ui as u32 as u64);
        z.push(mb128_t { x, y });
        k += ui as u32 as usize;
    }
    radix_sort_mb128x(&mut z);
    z.reverse();

    let mut r = Vec::with_capacity(n_u as usize);
    for (i, zy) in z.iter().enumerate() {
        let mut ri = mb_hit_t {
            id: i as i32,
            parent: MB_PARENT_UNSET,
            score: (zy.x >> 32) as i32,
            score0: (zy.x >> 32) as i32,
            hash: zy.x as u32,
            cnt: zy.y as u32 as i32,
            as_: (zy.y >> 32) as i32,
            ..Default::default()
        };
        mb_hit_set_coor(&mut ri, qlen, l2b, a);
        r.push(ri);
    }
    r
}

/// Original C global function `mb_split_hit` from `minibwa/map-algo.c:211`.
pub fn mb_split_hit(
    r: &mut mb_hit_t,
    r2: &mut mb_hit_t,
    n: i32,
    qlen: i32,
    a: &[mb_anchor_t],
    l2b: &l2b_t,
) {
    if n <= 0 || n >= r.cnt {
        return;
    }
    *r2 = r.clone();
    r2.id = -1;
    r2.set_sam_pri(0);
    r2.p = None;
    r2.set_split_inv(0);
    r2.cnt = r.cnt - n;
    // C: `(int32_t)(r->score * ((float)r2->cnt / r->cnt) + .499)` -- float
    // product, double addition.
    r2.score = (f64::from(r.score as f32 * (r2.cnt as f32 / r.cnt as f32)) + 0.499) as i32;
    r2.as_ = r.as_ + n;
    if r.parent == r.id {
        r2.parent = MB_PARENT_TMP_PRI;
    }
    mb_hit_set_coor(r2, qlen, l2b, a);
    r.cnt -= r2.cnt;
    r.score -= r2.score;
    mb_hit_set_coor(r, qlen, l2b, a);
    r.set_split(r.split() | 1);
    r2.set_split(r2.split() | 2);
}

/// Original C global function `mb_sync_hits` from `minibwa/map-algo.c:230`.
pub fn mb_sync_hits(km: (), n_regs: i32, regs: &mut [mb_hit_t]) {
    if n_regs <= 0 {
        return;
    }
    let n = n_regs as usize;
    let mut max_id = -1;
    for r in regs.iter().take(n) {
        max_id = max_id.max(r.id);
    }
    let n_tmp = max_id + 1;
    let mut tmp = vec![-1i32; n_tmp.max(0) as usize];
    for (i, r) in regs.iter().take(n).enumerate() {
        if r.id >= 0 {
            tmp[r.id as usize] = i as i32;
        }
    }
    for i in 0..n {
        let old_parent = regs[i].parent;
        regs[i].id = i as i32;
        if old_parent == MB_PARENT_TMP_PRI {
            regs[i].parent = i as i32;
        } else if old_parent >= 0
            && (old_parent as usize) < tmp.len()
            && tmp[old_parent as usize] >= 0
        {
            regs[i].parent = tmp[old_parent as usize];
        } else {
            regs[i].parent = MB_PARENT_UNSET;
        }
    }
    mb_set_sam_pri(n_regs, regs, 0);
}

/// Original C static function `update_sub` from `minibwa/map-algo.c:258`.
pub fn update_sub(
    ri: &mut mb_hit_t,
    rp: &mut mb_hit_t,
    mask_level: f32,
    mask_len: i32,
    sub_diff: i32,
    uncov_len: i32,
) -> i32 {
    let si = ri.qs;
    let ei = ri.qe;
    let sj = rp.qs;
    let ej = rp.qe;
    if ej <= si || sj >= ei {
        return 0;
    }
    let min = (ej - sj).min(ei - si);
    let max = (ej - sj).max(ei - si);
    let ol = ei.min(ej) - si.max(sj);
    if ol as f64 / min as f64 - uncov_len as f64 / max as f64 > mask_level as f64
        && uncov_len <= mask_len
    {
        let mut cnt_sub = 0;
        let mut sci = ri.score;
        ri.parent = rp.parent;
        rp.subsc = rp.subsc.max(sci);
        if rp.p.is_some()
            && ri.p.is_some()
            && (rp.tid != ri.tid || rp.ts != ri.ts || rp.te != ri.te || ol != min)
        {
            let ri_dp_max = ri.p.as_ref().unwrap().dp_max;
            let rp_extra = rp.p.as_mut().unwrap();
            sci = ri_dp_max;
            rp_extra.header_mut().dp_max2 = rp_extra.dp_max2.max(sci);
            if rp_extra.dp_max - ri_dp_max <= sub_diff {
                cnt_sub = 1;
            }
        }
        if cnt_sub != 0 {
            rp.n_sub += 1;
        }
        1
    } else {
        0
    }
}

/// Original C global function `mb_set_parent` from `minibwa/map-algo.c:279`.
pub fn mb_set_parent(
    km: (),
    mask_level: f32,
    mask_len: i32,
    n: i32,
    r: &mut [mb_hit_t],
    sub_diff: i32,
    hard_mask_level: i32,
) {
    if n <= 0 {
        return;
    }
    let n = n as usize;
    for (i, ri) in r.iter_mut().take(n).enumerate() {
        ri.id = i as i32;
    }
    let mut w = vec![0i32; n];
    let mut k = 1usize;
    r[0].parent = 0;
    for i in 1..n {
        let si = r[i].qs;
        let ei = r[i].qe;
        let mut cov = Vec::new();
        let mut uncov_len = 0i32;
        if hard_mask_level == 0 {
            for &wj in w.iter().take(k) {
                let rp = &r[wj as usize];
                let mut sj = rp.qs;
                let mut ej = rp.qe;
                if ej <= si || sj >= ei {
                    continue;
                }
                if sj < si {
                    sj = si;
                }
                if ej > ei {
                    ej = ei;
                }
                cov.push((sj as u64) << 32 | ej as u32 as u64);
            }
            if cov.is_empty() {
                w[k] = i as i32;
                k += 1;
                r[i].parent = i as i32;
                r[i].n_sub = 0;
                continue;
            }
            cov.sort_unstable();
            let mut x = si;
            for &cv in &cov {
                let st = (cv >> 32) as i32;
                let en = cv as u32 as i32;
                if st > x {
                    uncov_len += st - x;
                }
                x = x.max(en);
            }
            if ei > x {
                uncov_len += ei - x;
            }
        }

        let mut max_ol = 0;
        let mut max_j = -1i32;
        for (j, &wj) in w.iter().take(k).enumerate() {
            let rp = &r[wj as usize];
            let sj = rp.qs;
            let ej = rp.qe;
            let ol = if ej <= si || sj >= ei {
                0
            } else {
                ei.min(ej) - si.max(sj)
            };
            if max_ol < ol {
                max_ol = ol;
                max_j = j as i32;
            }
        }
        let mut n_par = 0;
        if max_j >= 0 {
            let wi = w[max_j as usize] as usize;
            if wi < i {
                let (left, right) = r.split_at_mut(i);
                n_par += update_sub(
                    &mut right[0],
                    &mut left[wi],
                    mask_level,
                    mask_len,
                    sub_diff,
                    uncov_len,
                );
            } else {
                let (left, right) = r.split_at_mut(wi);
                n_par += update_sub(
                    &mut left[i],
                    &mut right[0],
                    mask_level,
                    mask_len,
                    sub_diff,
                    uncov_len,
                );
            }
            let mut j = 0usize;
            while j < k && n_par == 0 {
                let wi = w[j] as usize;
                if wi < i {
                    let (left, right) = r.split_at_mut(i);
                    n_par += update_sub(
                        &mut right[0],
                        &mut left[wi],
                        mask_level,
                        mask_len,
                        sub_diff,
                        uncov_len,
                    );
                } else {
                    let (left, right) = r.split_at_mut(wi);
                    n_par += update_sub(
                        &mut left[i],
                        &mut right[0],
                        mask_level,
                        mask_len,
                        sub_diff,
                        uncov_len,
                    );
                }
                j += 1;
            }
        }
        if n_par == 0 {
            w[k] = i as i32;
            k += 1;
            r[i].parent = i as i32;
            r[i].n_sub = 0;
        }
    }
}

/// Original C global function `mb_set_sam_pri` from `minibwa/map-algo.c:330`.
pub fn mb_set_sam_pri(n: i32, r: &mut [mb_hit_t], is_primary5: i32) -> i32 {
    if n <= 0 {
        return -1;
    }
    let mut n_pri = 0;
    let mut min_i = -1;
    let mut min_qs = -1;
    let mut first_i = -1;
    for (i, ri) in r.iter_mut().take(n as usize).enumerate() {
        ri.set_sam_pri(0);
        if ri.id != ri.parent {
            continue;
        }
        n_pri += 1;
        if n_pri == 1 {
            first_i = i as i32;
        }
        if min_qs < 0 || ri.qs < min_qs {
            min_i = i as i32;
            min_qs = ri.qs;
        }
    }
    debug_assert!(n_pri > 0);
    let primary = if is_primary5 != 0 { min_i } else { first_i };
    r[primary as usize].set_sam_pri(1);
    primary
}

/// Original C global function `mb_select_sub` from `minibwa/map-algo.c:346`.
pub fn mb_select_sub(
    km: (),
    pri_ratio: f32,
    min_diff: i32,
    best_n: i32,
    n_: &mut i32,
    r: &mut Vec<mb_hit_t>,
) {
    if pri_ratio > 0.0 && *n_ > 0 {
        let n = *n_ as usize;
        let mut keep = vec![0u8; n];
        let mut n_2nd = 0;
        for i in 0..n {
            let p = r[i].parent;
            if p == i as i32 || r[i].inv() != 0 {
                keep[i] = 1;
            } else if p >= 0
                && (p as usize) < r.len()
                && ((r[i].score as f32) >= r[p as usize].score as f32 * pri_ratio
                    || r[i].score + min_diff >= r[p as usize].score)
                && n_2nd < best_n
                && !(r[i].qs == r[p as usize].qs
                    && r[i].qe == r[p as usize].qe
                    && r[i].tid == r[p as usize].tid
                    && r[i].ts == r[p as usize].ts
                    && r[i].te == r[p as usize].te)
            {
                keep[i] = 1;
                n_2nd += 1;
            }
        }
        let mut k = 0usize;
        for i in 0..n {
            if keep[i] != 0 {
                if k < i {
                    r[k] = std::mem::take(&mut r[i]);
                }
                k += 1;
            } else if r[i].p.is_some() {
                r[i].p = None;
            }
        }
        if k != n {
            r.truncate(k);
            mb_sync_hits(km, k as i32, r);
        }
        *n_ = k as i32;
    }
}

/// Original C global function `mb_hit_sort` from `minibwa/map-algo.c:366`.
pub fn mb_hit_sort(km: (), n_regs: &mut i32, r: &mut Vec<mb_hit_t>) {
    let n = *n_regs as usize;
    if n <= 1 {
        return;
    }
    let mut aux = Vec::new();
    for i in 0..n {
        if r[i].inv() != 0 || r[i].cnt >= 0 {
            let score = r[i].p.as_ref().map(|p| p.dp_max).unwrap_or(r[i].score);
            aux.push(mb128_t {
                x: ((score as u64) << 32) | r[i].hash as u64,
                y: i as u64,
            });
        } else if r[i].p.is_some() {
            r[i].p = None;
        }
    }
    radix_sort_mb128x(&mut aux);
    let mut old = std::mem::take(r);
    let mut t = Vec::with_capacity(aux.len());
    for zy in aux.iter().rev() {
        t.push(std::mem::take(&mut old[zy.y as usize]));
    }
    *n_regs = t.len() as i32;
    *r = t;
}

/// Original C global function `mb_filter_hits` from `minibwa/map-algo.c:394`.
pub fn mb_filter_hits(opt: &mb_opt_t, qlen: i32, n_regs: &mut i32, regs: &mut Vec<mb_hit_t>) {
    let mut k = 0usize;
    for i in 0..*n_regs as usize {
        let mut flt = regs[i].flt() != 0;
        if regs[i].p.is_some() {
            let dp_max = regs[i].p.as_ref().unwrap().dp_max;
            if regs[i].mlen < opt.min_chain_score {
                flt = true;
            } else if i64::from(dp_max) < i64::from(opt.min_dp_max) * i64::from(opt.a) {
                flt = true;
            }
            if flt {
                regs[i].p = None;
            }
        }
        if !flt {
            if k < i {
                regs[k] = std::mem::take(&mut regs[i]);
            }
            k += 1;
        }
    }
    regs.truncate(k);
    *n_regs = k as i32;
}

/// Original C global function `mb_squeeze_a` from `minibwa/map-algo.c:413`.
pub fn mb_squeeze_a(km: (), n_regs: i32, regs: &mut [mb_hit_t], a: &mut [mb_anchor_t]) -> i32 {
    let mut aux = Vec::with_capacity(n_regs as usize);
    for (i, r) in regs.iter().take(n_regs as usize).enumerate() {
        aux.push(((r.as_ as u64) << 32) | i as u32 as u64);
    }
    aux.sort_unstable();
    let mut as_ = 0usize;
    for &x in &aux {
        let i = x as u32 as usize;
        let r = &mut regs[i];
        if r.as_ as usize != as_ {
            let src = r.as_ as usize;
            let cnt = r.cnt as usize;
            a.copy_within(src..src + cnt, as_);
            r.as_ = as_ as i32;
        }
        as_ += r.cnt as usize;
    }
    as_ as i32
}

/// Original C static function `mb_set_inv_mapq` from `minibwa/map-algo.c:437`.
pub fn mb_set_inv_mapq(km: (), n_regs: i32, regs: &mut [mb_hit_t]) {
    let n = n_regs as usize;
    if n_regs < 3 {
        return;
    }
    if !regs.iter().take(n).any(|r| r.inv() != 0) {
        return;
    }
    let mut aux = Vec::new();
    for (i, r) in regs.iter().take(n).enumerate() {
        if r.parent == i as i32 || r.parent < 0 {
            aux.push(mb128_t {
                x: ((r.tid as u64) << 32) | r.ts as u64,
                y: i as u64,
            });
        }
    }
    radix_sort_mb128x(&mut aux);
    for i in 1..aux.len().saturating_sub(1) {
        let inv_i = aux[i].y as usize;
        if regs[inv_i].inv() != 0 {
            let l_mapq = regs[aux[i - 1].y as usize].mapq;
            let r_mapq = regs[aux[i + 1].y as usize].mapq;
            regs[inv_i].mapq = l_mapq.min(r_mapq);
        }
    }
}

/// Original C global function `mb_set_mapq` from `minibwa/map-algo.c:463`.
pub fn mb_set_mapq(
    km: (),
    qlen: i32,
    n_regs: i32,
    regs: &mut [mb_hit_t],
    min_chain_sc: i32,
    match_sc: i32,
    is_sr: i32,
    max_sr_len: i32,
) {
    const MAPQ_COEF_LEN: i32 = 50;
    const MAPQ_COEF_FAC: f64 = 3.0;
    const Q_COEF: f64 = 40.0;
    if n_regs == 0 {
        return;
    }
    for r in regs.iter_mut().take(n_regs as usize) {
        if r.inv() != 0 {
            r.mapq = 0;
        } else if r.parent == r.id {
            let subsc = r.subsc.max(min_chain_sc);
            let pen_chn = if (r.score as f64) > qlen as f64 * 0.1 {
                1.0
            } else {
                10.0 * r.score as f64 / qlen as f64
            };
            let mut mapq;
            if let Some(p) = &r.p {
                if p.dp_max2 > 0 && p.dp_max > 0 {
                    let identity = r.mlen as f64 / r.blen as f64;
                    let mut x = if r.blen < MAPQ_COEF_LEN {
                        1.0
                    } else {
                        MAPQ_COEF_FAC / (r.blen as f64).ln()
                    };
                    x *= identity * identity;
                    let mapq_sr = (6.02 * x * x * (p.dp_max - p.dp_max2) as f64 / match_sc as f64
                        + f64::from(0.499_f32)) as i32;
                    x = p.dp_max2 as f64 / p.dp_max as f64;
                    if subsc > r.score0 {
                        x *= subsc as f64 / r.score0 as f64;
                    }
                    let mapq_lr = (pen_chn
                        * identity
                        * Q_COEF
                        * (1.0 - x * x)
                        * (p.dp_max as f64 / match_sc as f64).ln())
                        as i32;
                    if is_sr != 0 {
                        mapq = mapq_sr;
                    } else if max_sr_len < 0 {
                        mapq = mapq_lr;
                    } else {
                        mapq = if qlen < max_sr_len {
                            mapq_sr
                        } else {
                            (mapq_lr as f64
                                - (mapq_lr - mapq_sr) as f64
                                    * 2.0f64.powf(1.0 - qlen as f64 / max_sr_len as f64)
                                + 0.499) as i32
                        };
                    }
                } else {
                    let x = subsc as f64 / r.score0 as f64;
                    let identity = r.mlen as f64 / r.blen as f64;
                    mapq = (pen_chn
                        * identity
                        * Q_COEF
                        * (1.0 - x)
                        * (p.dp_max as f64 / match_sc as f64).ln())
                        as i32;
                }
            } else {
                let x = subsc as f64 / r.score0 as f64;
                mapq = (pen_chn * Q_COEF * (1.0 - x) * (r.score as f64).ln()) as i32;
            }
            mapq -=
                (f64::from(4.343_f32) * ((r.n_sub + 1) as f64).ln() + f64::from(0.499_f32)) as i32;
            mapq = mapq.max(0);
            if r.seed_ratio() < 50 {
                let sr = r.seed_ratio() as f64;
                mapq = (mapq as f64 * sr * sr / 2500.0) as i32;
            }
            r.mapq = mapq.min(60);
            if let Some(p) = &r.p {
                if p.dp_max > p.dp_max2 && r.mapq == 0 {
                    r.mapq = 1;
                }
            }
        } else {
            r.mapq = 0;
        }
    }
    mb_set_inv_mapq(km, n_regs, regs);
}

/// Original C static function `mb_dbg_seed` from `minibwa/map-algo.c:513`.
fn dbg_qname_or_star(qname: Option<&[u8]>) -> &[u8] {
    qname.map_or(b"*", mb_cstr_bytes)
}

fn dbg_qname_printf(qname: Option<&[u8]>) -> &[u8] {
    qname.map_or(b"(null)", mb_cstr_bytes)
}

/// Writes one debug line to stderr; names are raw bytes (up to a NUL) like
/// C's `%s`, not lossily converted to UTF-8. Write errors are ignored like
/// C's unchecked `fprintf(stderr, ...)`.
fn dbg_write(line: &[u8]) {
    use std::io::Write;
    let _ = io::stderr().lock().write_all(line);
}

pub fn mb_dbg_seed(n: i64, u: &[mb_sai_t], qname: Option<&[u8]>) {
    use std::io::Write;
    let name = dbg_qname_or_star(qname);
    for p in u.iter().take(n as usize) {
        let mut l = b"SD\t".to_vec();
        l.extend_from_slice(name);
        let _ = writeln!(
            l,
            "\t{}\t{}\t{}",
            (p.info >> 32) as i32,
            p.info as u32 as i32,
            p.size as i64
        );
        dbg_write(&l);
    }
}

/// Original C static function `mb_dbg_anchor` from `minibwa/map-algo.c:522`.
pub fn mb_dbg_anchor(idx: &mb_idx_t, qlen: i32, n: i64, a: &[mb_anchor_t], qname: Option<&[u8]>) {
    use std::io::Write;
    let name = dbg_qname_or_star(qname);
    for ai in a.iter().take(n as usize) {
        let rid = (ai.sid >> 1) as usize;
        let rev = ai.sid & 1;
        let qs = if rev != 0 {
            qlen - 1 - ai.qpos
        } else {
            ai.qpos + 1 - ai.len
        };
        let ts = ai.tpos + 1 - ai.len as i64;
        let strand = if rev != 0 { '-' } else { '+' };
        let mut l = b"AC\t".to_vec();
        l.extend_from_slice(name);
        let _ = write!(l, "\t{qs}\t{strand}\t");
        l.extend_from_slice(mb_cstr_bytes(&idx.l2b.ctg[rid].name));
        let _ = writeln!(l, "\t{}\t{}", ts, ai.len);
        dbg_write(&l);
    }
}

/// Original C global function `mb_map_sai` from `minibwa/map-algo.c:535`.
pub fn mb_map_sai(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    qlen: i64,
    seq0: &[u8],
    mt: l2b_meth_t,
    u: &mut mb_sai_v,
    n_hit_: &mut i32,
    b: &mut mb_tbuf_t,
    qname: Option<&[u8]>,
) -> Vec<mb_hit_t> {
    const MIN_RECHAIN_LEN: i32 = 1000;
    const MIN_RECHAIN_RATIO: f64 = 0.1;
    if (KOM_DBG_FLAG.load(Ordering::Relaxed) & MB_DBG_QNAME) != 0 {
        let mut l = b"QN\t".to_vec();
        l.extend_from_slice(dbg_qname_printf(qname));
        l.push(b'\n');
        dbg_write(&l);
    }
    *n_hit_ = 0;
    // Public entry point: reject an inconsistent query length up front
    // instead of panicking deep inside seeding/alignment.
    let bad_qlen = qlen < 0 || qlen > i64::from(i32::MAX) || (seq0.len() as u64) < qlen as u64;
    if u.n == 0 || bad_qlen {
        mb_sai_v_clear(u);
        return Vec::new();
    }
    let mut hash = qname.map(mb_hash_str).unwrap_or(0);
    hash ^= (mb_hash64(qlen as u64).wrapping_add(mb_hash64(opt.seed as u64))) as u32;
    hash = mb_hash64(hash as u64) as u32;
    let seq: Vec<u8> = seq0
        .iter()
        .take(qlen as usize)
        .map(|&c| crate::kommon::KOM_NT4_TABLE[c as usize])
        .collect();
    let hi_cov = mb_cal_high_cov((), u.n as i32, &u.a, opt.max_occ);
    let is_sr = mb_is_sr_mode(opt, qlen as i32);
    let sub_diff = opt.a.saturating_add(opt.b).max(opt.q.saturating_add(opt.e));
    let chn_pen_gap = chain_gap_penalty(opt);

    let mut v = std::mem::take(&mut b.anchor_v);
    if (KOM_DBG_FLAG.load(Ordering::Relaxed) & MB_DBG_SEED) != 0 {
        mb_dbg_seed(u.n as i64, &u.a, qname);
    }
    let seed_ratio = crate::stage_time::measure(crate::stage_time::Bucket::Anchor, || {
        mb_anchor_with_scratch(
            (),
            idx,
            u,
            opt.min_len,
            qlen as i32,
            &seq,
            mt,
            opt.max_occ,
            &mut v,
            &mut b.anchor_aux,
            &mut b.anchor_sa,
            &mut b.anchor_sa_batch,
            &mut b.anchor_batch,
        )
    });
    mb_sai_v_clear(u);

    let mut n_hit = 0;
    let mut w = std::mem::take(&mut b.chain_w);
    w.clear();
    if (KOM_DBG_FLAG.load(Ordering::Relaxed) & MB_DBG_ANCHOR) != 0 {
        mb_dbg_anchor(idx, qlen as i32, v.n, &v.a, qname);
    }
    let anchors = std::mem::take(&mut v.a);
    let mut a = crate::stage_time::measure(crate::stage_time::Bucket::Chain, || {
        mb_lchain_dp(
            (),
            &idx.l2b,
            opt.max_gap,
            opt.max_gap,
            opt.bw,
            opt.max_chain_skip,
            opt.max_chain_iter,
            opt.min_chain_score,
            chn_pen_gap,
            v.n,
            anchors,
            &mut n_hit,
            &mut w,
        )
    });

    if i64::from(opt.bw_long) > i64::from(opt.bw) * 2 && is_sr == 0 && n_hit > 0 {
        let mut best = 0usize;
        for i in 1..n_hit as usize {
            if (w[i] >> 32) > (w[best] >> 32) {
                best = i;
            }
        }
        let mut as_ = 0usize;
        for x in w.iter().take(best) {
            as_ += *x as u32 as usize;
        }
        let cnt = w[best] as u32 as usize;
        let st = a[as_].qpos + 1 - a[as_].len;
        let en = a[as_ + cnt - 1].qpos + 1;
        if qlen as i32 - (en - st) > MIN_RECHAIN_LEN
            && (en - st) as f64 > qlen as f64 * MIN_RECHAIN_RATIO
        {
            let n_a = w
                .iter()
                .take(n_hit as usize)
                .map(|x| *x as u32 as i64)
                .sum::<i64>();
            mb_anchor_sort(&idx.l2b, n_a, &mut a);
            w.clear();
            a = crate::stage_time::measure(crate::stage_time::Bucket::Chain, || {
                mb_lchain_dp(
                    (),
                    &idx.l2b,
                    opt.max_gap,
                    opt.max_gap,
                    opt.bw_long,
                    opt.max_chain_skip,
                    opt.max_chain_iter,
                    opt.min_chain_score,
                    chn_pen_gap,
                    n_a,
                    a,
                    &mut n_hit,
                    &mut w,
                )
            });
        }
    }

    let mut hit = mb_gen_hit((), hash, qlen as i32, &idx.l2b, n_hit, &w, &a);
    mb_set_parent(
        (),
        opt.mask_level,
        opt.mask_len,
        n_hit,
        &mut hit,
        sub_diff,
        0,
    );
    mb_select_sub(
        (),
        opt.pri_ratio,
        opt.min_len * 2,
        opt.best_n,
        &mut n_hit,
        &mut hit,
    );

    if (opt.flag & MB_F_NO_ALN) == 0 {
        crate::stage_time::measure(crate::stage_time::Bucket::Align, || {
            mb_align_skeleton_with_scratch(
                (),
                opt,
                idx,
                qlen as i32,
                &seq,
                mt,
                &mut n_hit,
                &mut hit,
                &mut a,
                &mut b.align_tseq,
                &mut b.align_qseq0,
            );
        });
        mb_set_parent(
            (),
            opt.mask_level,
            opt.mask_len,
            n_hit,
            &mut hit,
            sub_diff,
            0,
        );
        mb_select_sub(
            (),
            opt.pri_ratio,
            opt.min_len * 2,
            opt.best_n,
            &mut n_hit,
            &mut hit,
        );
        mb_set_sam_pri(n_hit, &mut hit, ((opt.flag & MB_F_PRIMARY5) != 0) as i32);
    }
    crate::stage_time::measure(crate::stage_time::Bucket::MapqPost, || {
        for h in hit.iter_mut().take(n_hit as usize) {
            h.set_frac_high((255.0 * hi_cov as f64 / qlen as f64) as u8);
            let sr = (255.0 * seed_ratio + 0.499) as u8;
            h.set_seed_ratio(sr.max(1));
        }
        mb_set_mapq(
            (),
            qlen as i32,
            n_hit,
            &mut hit,
            opt.min_chain_score,
            opt.a,
            is_sr,
            opt.max_sr_len,
        );
    });
    *n_hit_ = n_hit;
    v.n = 0;
    v.m = a.capacity() as i64;
    v.a = a;
    b.anchor_v = v;
    b.chain_w = w;
    hit
}

fn chain_gap_penalty(opt: &mb_opt_t) -> f32 {
    // The C expression uses double precision before passing the result as float.
    (f64::from(opt.chain_gap_scale) * 0.01 * f64::from(opt.min_len)) as f32
}

/// Align one sequence.
///
/// # Arguments
/// - `opt`: options, typically initialized by `mb_opt_init()`
/// - `idx`: index
/// - `qlen`: query length
/// - `seq`: query sequence, ASCII or 0/1/2/3 encoded
/// - `mt`: methylation type: 0 for unmethylated, 1 for read1 (C-to-T) and 2 for read2 (G-to-A)
/// - `n_hit`: (out) number of hits
/// - `b`: thread buffer; can be `NULL`
/// - `qname`: query name
///
/// # Returns
/// hit array
///
/// Original C global function `mb_map` from `minibwa/map-algo.c:615`.
pub fn mb_map(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    qlen: i32,
    seq0: &[u8],
    mt0: i32,
    n_hit_: &mut i32,
    b0: Option<&mut mb_tbuf_t>,
    qname: Option<&[u8]>,
) -> Vec<mb_hit_t> {
    try_mb_map(opt, idx, qlen, seq0, mt0, n_hit_, b0, qname).unwrap_or_default()
}

/// Align one sequence and report incompatible index or query length errors.
pub fn try_mb_map(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    qlen: i32,
    seq0: &[u8],
    mt0: i32,
    n_hit_: &mut i32,
    b0: Option<&mut mb_tbuf_t>,
    qname: Option<&[u8]>,
) -> io::Result<Vec<mb_hit_t>> {
    *n_hit_ = 0;
    opt.validate_mapping_options()?;
    validate_mapping_index(idx)?;
    let seq_bytes = seq0
        .get(..qlen as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid query length"))?;
    let mt = if mt0 == 0 {
        l2b_meth_t::L2B_METH_NONE
    } else if mt0 == 1 {
        l2b_meth_t::L2B_METH_C2T
    } else {
        l2b_meth_t::L2B_METH_G2A
    };
    if mt != l2b_meth_t::L2B_METH_NONE && idx.is_meth == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "methylation mapping requires a methylation index",
        ));
    }
    let mut owned;
    let b = if let Some(b) = b0 {
        b
    } else {
        owned = mb_tbuf_init(1);
        &mut owned
    };
    let mut opt_adap = mb_opt_t::default();
    mb_opt_adap(opt, qlen, &mut opt_adap);
    if mt != l2b_meth_t::L2B_METH_NONE {
        opt_adap.flag |= MB_F_METH;
    }
    let mut seq = seq_bytes
        .iter()
        .map(|&c| crate::kommon::KOM_NT4_TABLE[c as usize])
        .collect::<Vec<_>>();
    if mt != l2b_meth_t::L2B_METH_NONE {
        l2b_meth_convert(mt, qlen as i64, &mut seq);
    }
    let mut u = mb_sai_v::default();
    mb_seed_intv(
        (),
        &idx.bwt,
        qlen,
        &seq,
        opt.min_len,
        opt.max_sub_occ,
        &mut u,
    );
    drop(seq);
    Ok(mb_map_sai(
        &opt_adap,
        idx,
        qlen as i64,
        seq0,
        mt,
        &mut u,
        n_hit_,
        b,
        qname,
    ))
}

/// Align a set of sequences in batch.
///
/// # Arguments
/// - `opt`: options, typically initialized by `mb_opt_init()`
/// - `idx`: index
/// - `n_seq`: number of sequences
/// - `qlen`: query lengths, of size `n_seq`
/// - `seq`: query sequences, ASCII or 0/1/2/3 encoded, of size `n_seq`
/// - `n_hit`: (out) number of hits, of size `n_seq`
/// - `b`: thread buffer; can be `NULL`
/// - `qname`: query name, of size `n_seq`
///
/// # Returns
/// hits, of size `n_seq`
///
/// Original C global function `mb_map_batch` from `minibwa/map-algo.c:656`.
pub fn mb_map_batch(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    n_seq: i32,
    qlen: &[i32],
    seq: &[&[u8]],
    n_hit: &mut [i32],
    b0: Option<&mut mb_tbuf_t>,
    qname: Option<&[&[u8]]>,
) -> Vec<Vec<mb_hit_t>> {
    try_mb_map_batch(opt, idx, n_seq, qlen, seq, n_hit, b0, qname).unwrap_or_default()
}

/// Align a batch and report inconsistent query buffers or index mode.
pub fn try_mb_map_batch(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    n_seq: i32,
    qlen: &[i32],
    seq: &[&[u8]],
    n_hit: &mut [i32],
    b0: Option<&mut mb_tbuf_t>,
    qname: Option<&[&[u8]]>,
) -> io::Result<Vec<Vec<mb_hit_t>>> {
    if n_seq < 0 || n_seq as usize > qlen.len().min(seq.len()).min(n_hit.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "query batch size exceeds the supplied buffers",
        ));
    }
    if n_seq == 0 {
        return Ok(Vec::new());
    }
    opt.validate_mapping_options()?;
    validate_mapping_index(idx)?;
    if opt.sb_seq <= 0 || opt.sb_len <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid batch size",
        ));
    }
    let is_meth = ((opt.flag & MB_F_METH) != 0) as i32;
    if is_meth != 0 && idx.is_meth == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "methylation mapping requires a methylation index",
        ));
    }
    let mut owned;
    let b = if let Some(b) = b0 {
        b
    } else {
        owned = mb_tbuf_init(0);
        &mut owned
    };
    let is_pe = ((opt.flag & MB_F_PE) != 0) as i32;
    let mut hit = vec![Vec::new(); n_seq as usize];
    let sb_max = opt.sb_seq.min(n_seq).max(0) as usize;
    let mut sai = vec![mb_sai_v::default(); sb_max.max(1)];
    let mut seq4 = vec![Vec::<u8>::new(); sb_max.max(1)];
    let mut sb_st = 0i32;
    let mut sb_len = 0i64;
    for i in 0..=n_seq {
        if i == n_seq || sb_len >= i64::from(opt.sb_len) || i - sb_st >= opt.sb_seq {
            let sb_n = i - sb_st;
            if sb_n == 0 {
                sb_st = i;
                sb_len = 0;
                continue;
            }
            for k in 0..sb_n as usize {
                let idx_k = sb_st as usize + k;
                let mt = if is_meth == 0 {
                    l2b_meth_t::L2B_METH_NONE
                } else if is_pe == 0 || (idx_k & 1) == 0 {
                    l2b_meth_t::L2B_METH_C2T
                } else {
                    l2b_meth_t::L2B_METH_G2A
                };
                let query = &seq[idx_k][..qlen[idx_k] as usize];
                seq4[k].clear();
                seq4[k].extend(query.iter().map(|&c| KOM_NT4_TABLE[c as usize]));
                if mt != l2b_meth_t::L2B_METH_NONE {
                    l2b_meth_convert(mt, qlen[idx_k] as i64, &mut seq4[k]);
                }
                sai[k] = mb_sai_v::default();
            }
            let mut seq4_refs = seq4[..sb_n as usize]
                .iter()
                .map(|s| s.as_ptr())
                .collect::<Vec<_>>();
            // SAFETY: each query buffer was populated to its checked
            // length above and remains valid until seeding returns.
            unsafe {
                mb_seed_intv_batch(
                    (),
                    &idx.bwt,
                    sb_n,
                    &qlen[sb_st as usize..],
                    &seq4_refs,
                    opt.min_len,
                    opt.max_sub_occ,
                    &mut sai[..sb_n as usize],
                );
            }
            seq4_refs.clear();
            for s in seq4.iter_mut().take(sb_n as usize) {
                *s = Vec::new();
            }
            for k in 0..sb_n as usize {
                let idx_k = sb_st as usize + k;
                let mut opt_adap = mb_opt_t::default();
                mb_opt_adap(opt, qlen[idx_k], &mut opt_adap);
                let mt = if is_meth == 0 {
                    l2b_meth_t::L2B_METH_NONE
                } else if is_pe == 0 || (idx_k & 1) == 0 {
                    l2b_meth_t::L2B_METH_C2T
                } else {
                    l2b_meth_t::L2B_METH_G2A
                };
                let name = qname.and_then(|names| names.get(idx_k).copied());
                hit[idx_k] = mb_map_sai(
                    &opt_adap,
                    idx,
                    qlen[idx_k] as i64,
                    seq[idx_k],
                    mt,
                    &mut sai[k],
                    &mut n_hit[idx_k],
                    b,
                    name,
                );
            }
            sb_st = i;
            sb_len = 0;
        }
        if i < n_seq {
            let offset = i as usize;
            let len = qlen[offset];
            if len < 0 || len as usize > seq[offset].len() {
                n_hit[..n_seq as usize].fill(0);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid query length at batch offset {offset}"),
                ));
            }
            sb_len += i64::from(len);
        }
    }
    if is_pe != 0 && n_seq >= 2 && (opt.flag & (MB_F_NO_PAIRING | MB_F_NO_ALN)) == 0 {
        let mut pes = [mb_pestat_t {
            failed: 1,
            ..Default::default()
        }; 4];
        pes[1].failed = 0;
        pes[1].avg = opt.pe_avg as f64;
        pes[1].std = opt.pe_std as f64;
        pes[1].lo = opt.pe_lo;
        pes[1].hi = opt.pe_hi;
        let mut i = 0usize;
        while i + 1 < n_seq as usize {
            let len2 = [qlen[i], qlen[i + 1]];
            let seq2 = [seq[i], seq[i + 1]];
            let (left, right) = hit.split_at_mut(i + 1);
            let mut pair_hit = [std::mem::take(&mut left[i]), std::mem::take(&mut right[0])];
            let mut pair_n_hit = [n_hit[i], n_hit[i + 1]];
            mb_pair(
                (),
                opt,
                &idx.l2b,
                &mut pair_n_hit,
                &mut pair_hit,
                &pes,
                len2,
                seq2,
            );
            n_hit[i] = pair_n_hit[0];
            n_hit[i + 1] = pair_n_hit[1];
            let (left, right) = hit.split_at_mut(i + 1);
            left[i] = std::mem::take(&mut pair_hit[0]);
            right[0] = std::mem::take(&mut pair_hit[1]);
            i += 2;
        }
    }
    Ok(hit)
}
