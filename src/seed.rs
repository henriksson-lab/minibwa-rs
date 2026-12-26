#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::bwt::{
    mb_bwt_sa_batch_with_scratch, mb_bwt_smem, mb_bwt_smem_batch_ref_with_queue, mb_bwt_t,
    mb_sai_t, mb_sai_v, mb_sai_v_clear, mb_smem_entry_ref, tiny_queue_t,
};
use crate::l2bit::{l2b_getseq, l2b_intv2cid, l2b_intv2cid_meth, l2b_meth_rev, l2b_meth_t, l2b_t};
use crate::lchain::mb_anchor_t;
use crate::map_algo::mb_idx_t;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct mb_anchor_v {
    pub n: i64,
    pub m: i64,
    pub a: Vec<mb_anchor_t>,
}

/// Original C global function `mb_seed_intv` from `minibwa/seed.c:24`.
pub fn mb_seed_intv(
    km: (),
    bwt: &mb_bwt_t,
    len: i32,
    seq: &[u8],
    min_len: i32,
    max_sub_occ: i32,
    v: &mut mb_sai_v,
) {
    let mut x = 0i64;
    let mut p = mb_sai_t::default();
    mb_sai_v_clear(v);
    loop {
        x = mb_bwt_smem(bwt, len as u32, seq, x, min_len as i64, 1, &mut p);
        if p.size > 0 {
            v.a.push(p);
            v.n += 1;
        }
        if x >= len as i64 {
            break;
        }
    }

    let n_a0 = v.n;
    for i in 0..n_a0 {
        let st = (v.a[i].info >> 32) as u32;
        let en = v.a[i].info as u32;
        if en - st < (min_len * 2) as u32 || v.a[i].size > max_sub_occ as u64 {
            continue;
        }
        x = st as i64;
        let sub_min_len = (((en - st) / 2) as i32).max(min_len);
        loop {
            x = mb_bwt_smem(
                bwt,
                en,
                seq,
                x,
                sub_min_len as i64,
                v.a[i].size as i64 + 1,
                &mut p,
            );
            if p.size > v.a[i].size {
                v.a.push(p);
                v.n += 1;
            }
            if x >= en as i64 {
                break;
            }
        }
    }
    v.m = v.a.capacity();
}

/// Original C global function `mb_seed_intv_batch` from `minibwa/seed.c:56`.
///
/// # Safety
///
/// `min_len` must be positive and the first `n_seq` entries of `len`, `seq`
/// and `v` must exist. Each query pointer must be readable for its entire
/// nonnegative declared length. The query and output storage must remain
/// valid and must not overlap throughout the call.
pub unsafe fn mb_seed_intv_batch(
    km: (),
    bwt: &mb_bwt_t,
    n_seq: i32,
    len: &[i32],
    seq: &[*const u8],
    min_len: i32,
    max_sub_occ: i32,
    v: &mut [mb_sai_v],
) {
    // SAFETY: the caller supplies the lengths and coverage for each pointer.
    unsafe { seed_intv_batch_with(km, bwt, n_seq, len, |i| seq[i], min_len, max_sub_occ, v) };
}

/// # Safety
///
/// As for [`mb_seed_intv_batch`], with `query_ptr(i)` supplying the pointer.
pub(crate) unsafe fn seed_intv_batch_with(
    km: (),
    bwt: &mb_bwt_t,
    n_seq: i32,
    len: &[i32],
    query_ptr: impl Fn(usize) -> *const u8,
    min_len: i32,
    max_sub_occ: i32,
    v: &mut [mb_sai_v],
) {
    const MAX_BATCH_SIZE: usize = 50;
    // `v_ptr.add(j)` below needs `j < v.len()`; check once per batch.
    let n_seq = n_seq.max(0);
    assert!(
        v.len() >= n_seq as usize && len.len() >= n_seq as usize,
        "seed_intv_batch: n_seq exceeds the length/output slices"
    );
    for vi in v.iter_mut().take(n_seq as usize) {
        mb_sai_v_clear(vi);
    }
    let mut tq = tiny_queue_t::default();
    let mut s = Vec::with_capacity(MAX_BATCH_SIZE);
    let mut i = 0usize;
    while i < n_seq as usize {
        let en = (i + MAX_BATCH_SIZE).min(n_seq as usize);
        s.clear();
        let v_ptr = v.as_mut_ptr();
        for j in i..en {
            s.push(mb_smem_entry_ref {
                min_len,
                min_occ: 1,
                st: 0,
                en: len[j],
                q: query_ptr(j),
                v: unsafe { v_ptr.add(j) },
                stage: 0,
                x: 0,
                i: 0,
                kmer: 0,
                p: mb_sai_t::default(),
            });
        }
        unsafe { mb_bwt_smem_batch_ref_with_queue(km, bwt, (en - i) as i32, &mut s, &mut tq) };
        i = en;
    }

    let nv: Vec<usize> = v.iter().take(n_seq as usize).map(|x| x.n).collect();
    s.clear();
    let v_ptr = v.as_mut_ptr();
    for i in 0..n_seq as usize {
        for j in 0..nv[i] {
            let st = (v[i].a[j].info >> 32) as u32;
            let en = v[i].a[j].info as u32;
            if en - st < (min_len * 2) as u32 || v[i].a[j].size > max_sub_occ as u64 {
                continue;
            }
            s.push(mb_smem_entry_ref {
                min_len: (((en - st) / 2) as i32).max(min_len),
                min_occ: v[i].a[j].size as i32 + 1,
                st: st as i32,
                en: en as i32,
                q: query_ptr(i),
                v: unsafe { v_ptr.add(i) },
                stage: 0,
                x: 0,
                i: 0,
                kmer: 0,
                p: mb_sai_t::default(),
            });
            if s.len() == MAX_BATCH_SIZE {
                unsafe {
                    mb_bwt_smem_batch_ref_with_queue(km, bwt, s.len() as i32, &mut s, &mut tq)
                };
                s.clear();
            }
        }
    }
    if !s.is_empty() {
        unsafe { mb_bwt_smem_batch_ref_with_queue(km, bwt, s.len() as i32, &mut s, &mut tq) };
    }
    for vi in v.iter_mut().take(n_seq as usize) {
        vi.m = vi.a.capacity();
    }
}

/// Original C static function `mb_seed_sort_dedup` from `minibwa/seed.c:109`.
pub fn mb_seed_sort_dedup(u: &mut mb_sai_v) {
    if u.n <= 1 {
        return;
    }
    radix_sort_mb_sai_by_key::<0>(&mut u.a[..u.n]);
    let mut i0 = 0usize;
    let mut i = 1usize;
    while i <= u.n {
        if i == u.n || u.a[i].x[0] != u.a[i0].x[0] {
            if i - i0 > 1 {
                radix_sort_mb_sai_by_key::<1>(&mut u.a[i0..i]);
                u.a[i0..i].reverse();
                let mut k0 = i0;
                let mut k = i0 + 1;
                while k <= i {
                    if k == i || u.a[k0].size != u.a[k].size {
                        if k - k0 > 1 {
                            radix_sort_mb_sai_by_key::<2>(&mut u.a[k0..k]);
                        }
                        k0 = k;
                    }
                    k += 1;
                }
            }
            i0 = i;
        }
        i += 1;
    }
    let mut j = 0usize;
    for i in 1..u.n {
        if !(u.a[i].x[0] == u.a[j].x[0] && u.a[i].size == u.a[j].size && u.a[i].info == u.a[j].info)
        {
            j += 1;
            u.a[j] = u.a[i];
        }
    }
    u.n = j + 1;
    u.a.truncate(u.n);
    u.m = u.a.capacity();
}

fn radix_sort_mb_sai_by_key<const KEY: u8>(a: &mut [mb_sai_t]) {
    const RS_MIN_SIZE: usize = 64;
    const RS_MAX_BITS: u32 = 8;
    const RS_BUCKETS: usize = 1usize << RS_MAX_BITS;

    #[inline(always)]
    fn key<const KEY: u8>(x: &mb_sai_t) -> u64 {
        match KEY {
            0 => x.x[0],
            1 => x.size,
            2 => x.info,
            _ => unreachable!(),
        }
    }

    fn insertion_sort<const KEY: u8>(a: &mut [mb_sai_t]) {
        for i in 1..a.len() {
            if key::<KEY>(&a[i]) < key::<KEY>(&a[i - 1]) {
                let tmp = a[i];
                let mut j = i;
                while j > 0 && key::<KEY>(&tmp) < key::<KEY>(&a[j - 1]) {
                    a[j] = a[j - 1];
                    j -= 1;
                }
                a[j] = tmp;
            }
        }
    }

    fn sort_rec<const KEY: u8>(a: &mut [mb_sai_t], n_bits: u32, s: u32) {
        debug_assert_eq!(n_bits, RS_MAX_BITS);
        let size = RS_BUCKETS;
        let mask = RS_BUCKETS - 1;
        let mut b = [0usize; RS_BUCKETS];
        let mut e = [0usize; RS_BUCKETS];
        for x in a.iter() {
            e[((key::<KEY>(x) >> s) as usize) & mask] += 1;
        }
        let mut sum = 0usize;
        for k in 0..size {
            let count = e[k];
            b[k] = sum;
            sum += count;
            e[k] = sum;
        }
        let bucket_end = e;

        let mut k = 0usize;
        while k < size {
            if b[k] != e[k] {
                let mut l = ((key::<KEY>(&a[b[k]]) >> s) as usize) & mask;
                if l != k {
                    let mut tmp = a[b[k]];
                    loop {
                        std::mem::swap(&mut tmp, &mut a[b[l]]);
                        b[l] += 1;
                        l = ((key::<KEY>(&tmp) >> s) as usize) & mask;
                        if l == k {
                            break;
                        }
                    }
                    a[b[k]] = tmp;
                    b[k] += 1;
                } else {
                    b[k] += 1;
                }
            } else {
                k += 1;
            }
        }

        if s != 0 {
            let next_s = s.saturating_sub(n_bits);
            for k in 0..size {
                let start = if k == 0 { 0 } else { bucket_end[k - 1] };
                let end = bucket_end[k];
                let len = end - start;
                if len > RS_MIN_SIZE {
                    sort_rec::<KEY>(&mut a[start..end], n_bits, next_s);
                } else if len > 1 {
                    insertion_sort::<KEY>(&mut a[start..end]);
                }
            }
        }
    }

    if a.len() <= RS_MIN_SIZE {
        insertion_sort::<KEY>(a);
    } else {
        sort_rec::<KEY>(a, RS_MAX_BITS, 7 * RS_MAX_BITS);
    }
}

/// Remove duplicated anchors. The two-round seeding algorithm may lead an
/// anchor precisely contained in a longer anchor. This routine filters out the
/// shorter anchor. This wouldn't happen to minimap2.
///
/// NB: assuming sorted by `tpos`.
///
/// Original C static function `mb_anchor_dedup` from `minibwa/seed.c:142`.
pub fn mb_anchor_dedup(v: &mut mb_anchor_v) {
    const MAX_BACK: usize = 100;
    for i in 1..v.n as usize {
        let ai = v.a[i];
        let tsi = ai.tpos + 1 - ai.len as i64;
        let qsi = ai.qpos + 1 - ai.len;
        let mut k = 0usize;
        let mut j = i;
        while j > 0 && k < MAX_BACK {
            j -= 1;
            let aj = v.a[j];
            if aj.sid != ai.sid || aj.tpos < tsi {
                break;
            }
            let tsj = aj.tpos + 1 - aj.len as i64;
            let qsj = aj.qpos + 1 - aj.len;
            if tsj >= tsi {
                if tsj - tsi == (qsj - qsi) as i64 {
                    v.a[j].flt = 1;
                }
            } else if ai.tpos == aj.tpos && ai.qpos == aj.qpos {
                v.a[i].flt = 1;
            }
            k += 1;
        }
    }
    let mut j = 0usize;
    for i in 0..v.n as usize {
        if v.a[i].flt == 0 {
            if j < i {
                v.a[j] = v.a[i];
            }
            j += 1;
        }
    }
    v.n = j as i64;
    v.a.truncate(j);
}

fn radix_sort_mb_anchor_by_tpos(a: &mut [mb_anchor_t]) {
    const RS_MIN_SIZE: usize = 64;
    const RS_MAX_BITS: u32 = 8;
    const RS_BUCKETS: usize = 1usize << RS_MAX_BITS;

    fn key(x: &mb_anchor_t) -> u64 {
        x.tpos as u64
    }

    fn insertion_sort(a: &mut [mb_anchor_t]) {
        for i in 1..a.len() {
            if key(&a[i]) < key(&a[i - 1]) {
                let tmp = a[i];
                let mut j = i;
                while j > 0 && key(&tmp) < key(&a[j - 1]) {
                    a[j] = a[j - 1];
                    j -= 1;
                }
                a[j] = tmp;
            }
        }
    }

    fn sort_rec(a: &mut [mb_anchor_t], n_bits: u32, s: u32) {
        debug_assert_eq!(n_bits, RS_MAX_BITS);
        let size = RS_BUCKETS;
        let mask = RS_BUCKETS - 1;
        let mut b = [0usize; RS_BUCKETS];
        let mut e = [0usize; RS_BUCKETS];
        for x in a.iter() {
            e[((key(x) >> s) as usize) & mask] += 1;
        }
        let mut sum = 0usize;
        for k in 0..size {
            let count = e[k];
            b[k] = sum;
            sum += count;
            e[k] = sum;
        }
        let bucket_end = e;

        let mut k = 0usize;
        while k < size {
            if b[k] != e[k] {
                let mut l = ((key(&a[b[k]]) >> s) as usize) & mask;
                if l != k {
                    let mut tmp = a[b[k]];
                    loop {
                        std::mem::swap(&mut tmp, &mut a[b[l]]);
                        b[l] += 1;
                        l = ((key(&tmp) >> s) as usize) & mask;
                        if l == k {
                            break;
                        }
                    }
                    a[b[k]] = tmp;
                    b[k] += 1;
                } else {
                    b[k] += 1;
                }
            } else {
                k += 1;
            }
        }

        if s != 0 {
            let next_s = s.saturating_sub(n_bits);
            for k in 0..size {
                let start = if k == 0 { 0 } else { bucket_end[k - 1] };
                let end = bucket_end[k];
                let len = end - start;
                if len > RS_MIN_SIZE {
                    sort_rec(&mut a[start..end], n_bits, next_s);
                } else if len > 1 {
                    insertion_sort(&mut a[start..end]);
                }
            }
        }
    }

    if a.len() <= RS_MIN_SIZE {
        insertion_sort(a);
    } else {
        sort_rec(a, RS_MAX_BITS, 7 * RS_MAX_BITS);
    }
}

/// End (exclusive) of the contig run containing text position `x` in the
/// BWT text: forward strand then reverse complement (`2 * tot_len`), or the
/// four bisulfite copies (`4 * tot_len`) when `meth`. Every contig, strand and
/// copy boundary of the text is the end of one such run. `None` if `x` is
/// outside the text.
fn text_ctg_end(l2b: &l2b_t, x: u64, meth: bool) -> Option<u64> {
    let t = l2b.tot_len;
    if t == 0 || x >= t.checked_mul(if meth { 4 } else { 2 })? {
        return None;
    }
    let (copy, local, rev) = if meth {
        let copy = x / t;
        (copy, x - copy * t, copy >= 2)
    } else {
        (0, x % t, x >= t)
    };
    let base = if meth { copy * t } else if rev { t } else { 0 };
    // Forward-strand position of the base at `x`.
    let s = if rev { t - 1 - local } else { local };
    let ctg = &l2b.ctg[..(l2b.n_ctg as usize).min(l2b.ctg.len())];
    let i = ctg.partition_point(|c| c.off <= s).checked_sub(1)?;
    let c = &ctg[i];
    if s >= c.off + c.len {
        return None;
    }
    Some(base + if rev { t - c.off } else { c.off + c.len })
}

/// Original C static function `process_batch` from `minibwa/seed.c:175`.
///
/// Divergence (DECISIONS.md): upstream drops an occurrence whose text interval
/// crosses a contig (or strand/copy) boundary. A read spanning the junction of
/// two contigs adjacent in the FASTA then matches the concatenated text as one
/// unique SMEM, which is never re-seeded, so the read is left with no anchors
/// and is unmapped. Here such an occurrence is clipped at the boundaries into
/// per-contig exact matches, each kept if at least `min_len` long. Occurrences
/// inside one contig are handled exactly as upstream.
pub fn process_batch(
    km: (),
    idx: &mb_idx_t,
    aux: &[(i64, i64)],
    m: i32,
    b: &[(i64, i64)],
    a: &mut [u64],
    sa_batch: &mut Vec<(u64, u64)>,
    min_len: i32,
    qlen: i32,
    mt: l2b_meth_t,
    u: &mb_sai_v,
    v: &mut mb_anchor_v,
) {
    // Adds the anchor for text interval [st, st+len) matching the query at
    // [qs, qs+len). Returns false if the interval is not within one contig.
    let push = |v: &mut mb_anchor_v, st: u64, qs: i32, len: i32| -> bool {
        let mut rev = 0;
        let mut cst = 0i64;
        let tid = if mt != l2b_meth_t::L2B_METH_NONE {
            let mut mt_anchor = l2b_meth_t::L2B_METH_NONE;
            let tid = l2b_intv2cid_meth(
                &idx.l2b,
                st,
                st + len as u64,
                &mut mt_anchor,
                &mut cst,
                &mut rev,
            );
            if tid < 0 {
                return false;
            }
            // R1(C2T): keep c2t_f(copy0) and g2a_r(copy2); R2(G2A): keep
            // g2a_f(copy1) and c2t_r(copy3)
            if (mt_anchor == mt) != (rev == 0) {
                return true;
            }
            tid
        } else {
            let tid = l2b_intv2cid(&idx.l2b, st, st + len as u64, &mut cst, &mut rev);
            if tid < 0 {
                return false;
            }
            tid
        };
        rev = (rev != 0) as i32;
        let ctg = &idx.l2b.ctg[tid as usize];
        v.a.push(mb_anchor_t {
            sid: ((tid as i32) << 1) | rev,
            len,
            qpos: if rev != 0 {
                qlen - 1 - qs
            } else {
                qs + len - 1
            },
            flag: 0,
            flt: 0,
            tpos: (ctg.off * 2 + ctg.len * rev as u64) as i64 + cst + len as i64 - 1,
        });
        v.n += 1;
        true
    };
    for k in 0..m as usize {
        a[k] = b[k].0 as u64;
    }
    mb_bwt_sa_batch_with_scratch(km, &idx.bwt, m as i64, a, sa_batch);
    let meth = mt != l2b_meth_t::L2B_METH_NONE;
    for k in 0..m as usize {
        let p = aux[b[k].1 as usize];
        for j in p.0..p.1 {
            let qs = (u.a[j as usize].info >> 32) as i32;
            let qe = u.a[j as usize].info as u32 as i32;
            let len = qe - qs;
            if len <= 0 || push(v, a[k], qs, len) {
                continue;
            }
            // Crosses a boundary: clip into per-contig pieces.
            let (st, en) = (a[k], a[k] + len as u64);
            let mut x = st;
            while x < en {
                let Some(e) = text_ctg_end(&idx.l2b, x, meth) else {
                    break;
                };
                let e = e.min(en);
                let piece = (e - x) as i32;
                if piece >= min_len.max(1) {
                    push(v, x, qs + (x - st) as i32, piece);
                }
                x = e;
            }
        }
    }
    v.m = v.a.capacity() as i64;
}

pub fn mb_anchor_split_meth(
    km: (),
    l2b: &l2b_t,
    min_len: i32,
    qlen: i32,
    qseq0: &[u8],
    mt0: l2b_meth_t,
    v: &mut mb_anchor_v,
) {
    if v.n == 0 {
        return;
    }
    let max_len =
        v.a.iter()
            .take(v.n as usize)
            .map(|a| a.len)
            .max()
            .unwrap_or(0);
    let mut tseq = vec![0u8; max_len.max(0) as usize];
    let mut qseq2 = [
        vec![0u8; qlen.max(0) as usize],
        vec![0u8; qlen.max(0) as usize],
    ];
    qseq2[0].copy_from_slice(&qseq0[..qlen.max(0) as usize]);
    for i in 0..qlen.max(0) as usize {
        let c = qseq0[i];
        qseq2[1][qlen as usize - 1 - i] = if c > 3 { 4 } else { 3 - c };
    }

    let mut out = Vec::with_capacity((v.n * 2).max(1) as usize);
    for q in v.a.iter().take(v.n as usize) {
        let ctg = &l2b.ctg[(q.sid >> 1) as usize];
        let rev = q.sid & 1;
        let tpos = q.tpos - (ctg.off * 2 + ctg.len * rev as u64) as i64;
        let ts = tpos + 1 - q.len as i64;
        let qs = q.qpos + 1 - q.len;
        if qs < 0 || qs + q.len > qlen || ts < 0 {
            continue;
        }
        l2b_getseq(
            l2b,
            (q.sid >> 1) as i64,
            ts,
            ts + q.len as i64,
            &mut tseq[..q.len as usize],
        );
        let mt = if rev != 0 { l2b_meth_rev(mt0) } else { mt0 };
        let t_allow = if mt == l2b_meth_t::L2B_METH_C2T { 1 } else { 2 };
        let q_allow = if mt == l2b_meth_t::L2B_METH_C2T { 3 } else { 0 };
        let qseq = &qseq2[rev as usize][qs as usize..(qs + q.len) as usize];
        let mut j0 = 0i32;
        for j in 0..=q.len {
            let split = if j == q.len {
                true
            } else {
                let tb = tseq[j as usize];
                let qb = qseq[j as usize];
                tb == 4 || qb == 4 || (tb != qb && !(tb == t_allow && qb == q_allow))
            };
            if split {
                if j - j0 >= min_len {
                    let mut p = *q;
                    p.len = j - j0;
                    p.qpos = q.qpos - (q.len - j);
                    p.tpos = q.tpos - (q.len - j) as i64;
                    out.push(p);
                }
                j0 = j + 1;
            }
        }
    }
    v.a = out;
    v.n = v.a.len() as i64;
    v.m = v.a.capacity() as i64;
    let _ = km;
}

/// Converting seed intervals to anchors. This function batches small SA
/// intervals and calls `mb_bwt_sa_batch()` in `process_batch()`. With prefetch,
/// the strategy noticeably improves the performance.
///
/// Original C global function `mb_anchor` from `minibwa/seed.c:206`.
pub fn mb_anchor(
    km: (),
    idx: &mb_idx_t,
    u: &mut mb_sai_v,
    min_len: i32,
    qlen: i32,
    qseq: &[u8],
    mt: l2b_meth_t,
    max_occ: i32,
    v: &mut mb_anchor_v,
) -> f64 {
    let mut aux = Vec::new();
    let mut a = Vec::new();
    let mut sa_batch = Vec::new();
    let mut b = Vec::new();
    mb_anchor_with_scratch(
        km,
        idx,
        u,
        min_len,
        qlen,
        qseq,
        mt,
        max_occ,
        v,
        &mut aux,
        &mut a,
        &mut sa_batch,
        &mut b,
    )
}

pub fn mb_anchor_with_scratch(
    km: (),
    idx: &mb_idx_t,
    u: &mut mb_sai_v,
    min_len: i32,
    qlen: i32,
    qseq: &[u8],
    mt: l2b_meth_t,
    max_occ: i32,
    v: &mut mb_anchor_v,
    aux: &mut Vec<(i64, i64)>,
    a: &mut Vec<u64>,
    sa_batch: &mut Vec<(u64, u64)>,
    b: &mut Vec<(i64, i64)>,
) -> f64 {
    const BATCH_SIZE: i32 = 20;
    v.n = 0;
    v.a.clear();
    if u.n == 0 {
        return 1.0;
    }
    mb_seed_sort_dedup(u);
    let max_occ_u = max_occ.max(0) as u64;
    let n_anchor_cap =
        u.a.iter()
            .take(u.n)
            .map(|q| q.size.min(max_occ_u) as usize)
            .sum::<usize>();
    v.a.reserve(n_anchor_cap.saturating_sub(v.a.capacity()));
    aux.clear();
    let mut i0 = 0usize;
    let mut i = 1usize;
    while i <= u.n {
        if i == u.n || u.a[i].x[0] != u.a[i0].x[0] || u.a[i].size != u.a[i0].size {
            aux.push((i0 as i64, i as i64));
            i0 = i;
        }
        i += 1;
    }
    // A batch holds at most max(BATCH_SIZE, min(size, max_occ)) entries: it is
    // flushed before an interval that would overflow BATCH_SIZE is added.
    // Upstream allocates max(max_occ, BATCH_SIZE) words, which with a huge
    // `-c` (e.g. 1g) costs gigabytes of untouched-in-C but zeroed-in-Rust
    // memory; size from the intervals actually present instead.
    let m_a = aux
        .iter()
        .map(|p| u.a[p.0 as usize].size.min(max_occ_u) as usize)
        .max()
        .unwrap_or(0)
        .max(BATCH_SIZE as usize);
    // Grow-only: `process_batch` writes `a[..m]` before reading it, so stale
    // contents never leak and there is no need to zero-fill per read.
    if a.len() < m_a {
        a.resize(m_a, 0);
    }
    b.clear();
    b.reserve(m_a.max(1).saturating_sub(b.capacity()));
    for (i, p) in aux.iter().enumerate() {
        let q = &u.a[p.0 as usize];
        if q.size as usize + b.len() > BATCH_SIZE as usize {
            process_batch(km, idx, aux, b.len() as i32, b, a, sa_batch, min_len, qlen, mt, u, v);
            b.clear();
        }
        if q.size <= max_occ as u64 {
            for j in 0..q.size {
                b.push((q.x[0].wrapping_add(j) as i64, i as i64));
            }
        } else {
            let mut n = 0i32;
            let mut j = 0u64;
            while j < q.size && n < max_occ {
                let mut step = (q.size - j) / (max_occ - n) as u64;
                if step < 1 {
                    step = 1;
                }
                b.push((q.x[0].wrapping_add(j) as i64, i as i64));
                j += step;
                n += 1;
            }
        }
        assert!(b.len() <= m_a);
    }
    process_batch(km, idx, aux, b.len() as i32, b, a, sa_batch, min_len, qlen, mt, u, v);

    let mut seed_ratio = 1.0f64;
    if mt != l2b_meth_t::L2B_METH_NONE && v.n > 0 {
        let t0 =
            v.a.iter()
                .take(v.n as usize)
                .map(|a| a.len as i64)
                .sum::<i64>();
        mb_anchor_split_meth(km, &idx.l2b, min_len, qlen, qseq, mt, v);
        let t1 =
            v.a.iter()
                .take(v.n as usize)
                .map(|a| a.len as i64)
                .sum::<i64>();
        if t0 > 0 {
            seed_ratio = t1 as f64 / t0 as f64;
        }
    }

    radix_sort_mb_anchor_by_tpos(&mut v.a);
    for q in &mut v.a {
        let ctg = &idx.l2b.ctg[(q.sid >> 1) as usize];
        q.tpos -= (ctg.off * 2 + ctg.len * (q.sid & 1) as u64) as i64;
    }
    v.n = v.a.len() as i64;
    mb_anchor_dedup(v);
    seed_ratio
}

/// Original C global function `mb_anchor_sort` from `minibwa/seed.c:269`.
pub fn mb_anchor_sort(l2b: &l2b_t, n_a: i64, a: &mut [mb_anchor_t]) {
    if n_a <= 1 {
        return;
    }
    for x in a.iter_mut().take(n_a as usize) {
        let ctg = &l2b.ctg[(x.sid >> 1) as usize];
        x.tpos += (ctg.off * 2 + ctg.len * (x.sid & 1) as u64) as i64;
    }
    radix_sort_mb_anchor_by_tpos(&mut a[..n_a as usize]);
    for x in a.iter_mut().take(n_a as usize) {
        let ctg = &l2b.ctg[(x.sid >> 1) as usize];
        x.tpos -= (ctg.off * 2 + ctg.len * (x.sid & 1) as u64) as i64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bwt::mb_bwt_load;
    use crate::map_algo::mb_idx_load;

    #[test]
    fn seed_intervals_are_found_on_real_chrm_bwt() {
        let bwt = mb_bwt_load("minibwa/chrM-human.mbw").expect("load bwt");
        let seq = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT"
            .iter()
            .map(|&c| match c {
                b'A' | b'a' => 0,
                b'C' | b'c' => 1,
                b'G' | b'g' => 2,
                b'T' | b't' => 3,
                _ => 4,
            })
            .collect::<Vec<_>>();
        let mut v = mb_sai_v::default();
        mb_seed_intv((), &bwt, seq.len() as i32, &seq, 19, 10, &mut v);
        assert!(v.n > 0);
        assert!(v.a.iter().take(v.n).all(|x| x.size > 0));
        assert!(v
            .a
            .iter()
            .take(v.n)
            .any(|x| (x.info as u32) - (x.info >> 32) as u32 >= 19));
    }

    #[test]
    fn seed_batch_matches_single_seed_sets() {
        let bwt = mb_bwt_load("minibwa/chrM-human.mbw").expect("load bwt");
        let seqs = [
            "GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT",
            "ATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT",
        ]
        .iter()
        .map(|s| {
            s.bytes()
                .map(|c| match c {
                    b'A' | b'a' => 0,
                    b'C' | b'c' => 1,
                    b'G' | b'g' => 2,
                    b'T' | b't' => 3,
                    _ => 4,
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
        let lens = seqs.iter().map(|s| s.len() as i32).collect::<Vec<_>>();
        let seq_refs = seqs.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
        let mut batch = vec![mb_sai_v::default(); seqs.len()];
        unsafe {
            mb_seed_intv_batch(
                (),
                &bwt,
                seqs.len() as i32,
                &lens,
                &seq_refs,
                19,
                10,
                &mut batch,
            );
        }
        for i in 0..seqs.len() {
            let mut single = mb_sai_v::default();
            mb_seed_intv((), &bwt, lens[i], &seqs[i], 19, 10, &mut single);
            let mut a = single.a[..single.n].to_vec();
            let mut b = batch[i].a[..batch[i].n].to_vec();
            a.sort_by_key(|x| (x.x[0], x.size, x.info));
            b.sort_by_key(|x| (x.x[0], x.size, x.info));
            assert_eq!(b, a);
        }
    }

    #[test]
    fn seed_sort_dedup_reverses_only_current_x0_group() {
        let mut u = mb_sai_v {
            n: 5,
            m: 5,
            a: vec![
                mb_sai_t {
                    x: [2, 0],
                    size: 2,
                    info: 20,
                },
                mb_sai_t {
                    x: [1, 0],
                    size: 1,
                    info: 10,
                },
                mb_sai_t {
                    x: [2, 0],
                    size: 5,
                    info: 50,
                },
                mb_sai_t {
                    x: [1, 0],
                    size: 3,
                    info: 30,
                },
                mb_sai_t {
                    x: [1, 0],
                    size: 3,
                    info: 25,
                },
            ],
        };
        mb_seed_sort_dedup(&mut u);
        let keys =
            u.a.iter()
                .take(u.n)
                .map(|x| (x.x[0], x.size, x.info))
                .collect::<Vec<_>>();
        assert_eq!(
            keys,
            vec![(1, 3, 25), (1, 3, 30), (1, 1, 10), (2, 5, 50), (2, 2, 20)]
        );
    }

    #[test]
    #[ignore = "requires .tmp/large-real/yeast fixtures prepared from the real yeast conformance data"]
    fn seed_batch_matches_single_on_yeast_poly_t_read() {
        let bwt = mb_bwt_load(".tmp/large-real/yeast/ref.orig.mbw").expect("load yeast bwt");
        let seq = b"GGTTCCGATCTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTC"
            .iter()
            .map(|&c| match c {
                b'A' | b'a' => 0,
                b'C' | b'c' => 1,
                b'G' | b'g' => 2,
                b'T' | b't' => 3,
                _ => 4,
            })
            .collect::<Vec<_>>();
        let seqs = [seq.clone()];
        let lens = [seq.len() as i32];
        let mut single = mb_sai_v::default();
        mb_seed_intv((), &bwt, lens[0], &seq, 19, 10, &mut single);
        let seq_refs = seqs.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
        let mut batch = vec![mb_sai_v::default()];
        unsafe { mb_seed_intv_batch((), &bwt, 1, &lens, &seq_refs, 19, 10, &mut batch) };

        let mut a = single.a[..single.n].to_vec();
        let mut b = batch[0].a[..batch[0].n].to_vec();
        a.sort_by_key(|x| (x.x[0], x.size, x.info));
        b.sort_by_key(|x| (x.x[0], x.size, x.info));
        assert_eq!(b, a);
    }

    #[test]
    fn anchors_are_generated_on_real_chrm_index() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load idx");
        let seq = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT"
            .iter()
            .map(|&c| match c {
                b'A' | b'a' => 0,
                b'C' | b'c' => 1,
                b'G' | b'g' => 2,
                b'T' | b't' => 3,
                _ => 4,
            })
            .collect::<Vec<_>>();
        let mut u = mb_sai_v::default();
        mb_seed_intv((), &idx.bwt, seq.len() as i32, &seq, 19, 10, &mut u);
        let mut v = mb_anchor_v::default();
        mb_anchor(
            (),
            &idx,
            &mut u,
            19,
            seq.len() as i32,
            &seq,
            l2b_meth_t::L2B_METH_NONE,
            250,
            &mut v,
        );
        assert!(v.n > 0);
        assert!(v.a.iter().all(|a| a.sid >> 1 == 0));
        assert!(v.a.iter().all(|a| a.len >= 19));
    }

    #[test]
    fn anchor_scratch_is_grow_only_and_stale_contents_are_ignored() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load idx");
        let seq = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT"
            .iter()
            .map(|&c| match c {
                b'A' => 0,
                b'C' => 1,
                b'G' => 2,
                _ => 3,
            })
            .collect::<Vec<_>>();
        let run = |a: &mut Vec<u64>| {
            let mut u = mb_sai_v::default();
            mb_seed_intv((), &idx.bwt, seq.len() as i32, &seq, 19, 10, &mut u);
            let mut v = mb_anchor_v::default();
            let (mut aux, mut sa, mut b) = (Vec::new(), Vec::new(), Vec::new());
            mb_anchor_with_scratch(
                (),
                &idx,
                &mut u,
                19,
                seq.len() as i32,
                &seq,
                l2b_meth_t::L2B_METH_NONE,
                250,
                &mut v,
                &mut aux,
                a,
                &mut sa,
                &mut b,
            );
            v.a
        };
        let fresh = run(&mut Vec::new());
        assert!(!fresh.is_empty());
        // Larger, garbage-filled scratch: kept as is (no shrink, no refill)
        // and the result is unchanged.
        let mut a = vec![u64::MAX; 1000];
        assert_eq!(run(&mut a), fresh);
        assert_eq!(a.len(), 1000);
    }

    #[test]
    fn anchor_scratch_is_sized_from_intervals_not_max_occ() {
        // `-c 1g` used to zero-fill a gigaword buffer per thread.
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load idx");
        let seq = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT"
            .iter()
            .map(|&c| match c {
                b'A' => 0,
                b'C' => 1,
                b'G' => 2,
                _ => 3,
            })
            .collect::<Vec<_>>();
        let run = |max_occ: i32, a: &mut Vec<u64>| {
            let mut u = mb_sai_v::default();
            mb_seed_intv((), &idx.bwt, seq.len() as i32, &seq, 19, 10, &mut u);
            let max_size = u.a[..u.n].iter().map(|q| q.size).max().unwrap();
            let mut v = mb_anchor_v::default();
            let (mut aux, mut sa, mut b) = (Vec::new(), Vec::new(), Vec::new());
            mb_anchor_with_scratch(
                (),
                &idx,
                &mut u,
                19,
                seq.len() as i32,
                &seq,
                l2b_meth_t::L2B_METH_NONE,
                max_occ,
                &mut v,
                &mut aux,
                a,
                &mut sa,
                &mut b,
            );
            (v.a, max_size)
        };
        let mut a = Vec::new();
        let (huge, max_size) = run(i32::MAX, &mut a);
        assert_eq!(a.len(), (max_size as usize).max(20));
        let (normal, _) = run(250, &mut Vec::new());
        assert_eq!(huge, normal);
    }

    #[test]
    fn text_contig_runs_cover_strands_and_bisulfite_copies() {
        use crate::l2bit::l2b_ctg_t;
        let ctg = |off, len| l2b_ctg_t {
            name: b"c".to_vec().into(),
            comm: None,
            len,
            off,
        };
        // An empty contig between the two must not create a run.
        let l2b = l2b_t {
            tot_len: 15,
            n_ctg: 3,
            ctg: vec![ctg(0, 10), ctg(10, 0), ctg(10, 5)],
            ..Default::default()
        };
        let plain = [(0, 10), (9, 10), (10, 15), (14, 15), (15, 20), (19, 20), (20, 30), (29, 30)];
        for (x, e) in plain {
            assert_eq!(text_ctg_end(&l2b, x, false), Some(e), "x={x}");
        }
        assert_eq!(text_ctg_end(&l2b, 30, false), None);
        let meth = [(0, 10), (10, 15), (15, 25), (25, 30), (30, 35), (35, 45), (45, 50), (50, 60)];
        for (x, e) in meth {
            assert_eq!(text_ctg_end(&l2b, x, true), Some(e), "x={x}");
        }
        assert_eq!(text_ctg_end(&l2b, 60, true), None);
        // Every run lies in one contig, so clipped pieces always resolve.
        let (mut cst, mut rev, mut mt) = (0, 0, l2b_meth_t::L2B_METH_NONE);
        let mut x = 0;
        while let Some(e) = text_ctg_end(&l2b, x, false) {
            assert!(l2b_intv2cid(&l2b, x, e, &mut cst, &mut rev) >= 0, "x={x}");
            x = e;
        }
        assert_eq!(x, 30);
        x = 0;
        while let Some(e) = text_ctg_end(&l2b, x, true) {
            assert!(l2b_intv2cid_meth(&l2b, x, e, &mut mt, &mut cst, &mut rev) >= 0, "x={x}");
            x = e;
        }
        assert_eq!(x, 60);
        assert_eq!(text_ctg_end(&l2b_t::default(), 0, false), None);
    }

    #[test]
    #[should_panic(expected = "n_seq exceeds")]
    fn seed_batch_rejects_short_output_slice() {
        let bwt = crate::bwt::mb_bwt_init();
        let q = [0u8; 4];
        let lens = [4, 4];
        let seqs = [q.as_ptr(), q.as_ptr()];
        let mut v = vec![mb_sai_v::default(); 1];
        unsafe { mb_seed_intv_batch((), &bwt, 2, &lens, &seqs, 19, 10, &mut v) };
    }

    #[test]
    fn anchor_sort_uses_absolute_contig_order_then_restores_local_tpos() {
        let mut l2b = l2b_t::default();
        l2b.n_ctg = 2;
        l2b.ctg = vec![
            crate::l2bit::l2b_ctg_t {
                name: "a".into(),
                len: 100,
                off: 0,
                comm: None,
            },
            crate::l2bit::l2b_ctg_t {
                name: "b".into(),
                len: 100,
                off: 100,
                comm: None,
            },
        ];
        let mut a = vec![
            mb_anchor_t {
                sid: 2,
                tpos: 1,
                ..Default::default()
            },
            mb_anchor_t {
                sid: 0,
                tpos: 90,
                ..Default::default()
            },
        ];
        mb_anchor_sort(&l2b, a.len() as i64, &mut a);
        assert_eq!(
            a.iter().map(|x| (x.sid, x.tpos)).collect::<Vec<_>>(),
            vec![(0, 90), (2, 1)]
        );
    }
}
