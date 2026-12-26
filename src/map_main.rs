#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::bseq::{
    mb_bseq1_t, mb_bseq_file_t, mb_qname_same, try_mb_bseq_open_bytes, try_mb_bseq_read,
    try_mb_bseq_read_frag,
};
use crate::bwt::mb_sai_v;
use crate::diag::{diagln, Diag, LEVEL_ALWAYS, LEVEL_ERROR, LEVEL_MESSAGE, LEVEL_WARNING};
use crate::format::{mb_escape, mb_fmt_sam_hdr_with_rg, mb_format_with_rg};
use crate::gzip::{open_maybe_gzip, DEFAULT_INPUT_BUFFER};
use crate::ketopt::{ketopt, ketopt_t, ko_longopt_t};
use crate::kommon::c_bytes_path;
use crate::kommon::{
    kom_atof, kom_atoi, kom_parse_num, kom_percent_cpu, kom_realtime, kom_strtod, kom_strtol,
    kstring_t, KOM_NT4_TABLE,
};
use crate::kthread::kt_for_rayon;
use crate::l2bit::l2b_meth_t;
use crate::main::MB_VERSION;
use crate::map_algo::{
    mb_idx_load, mb_idx_load_mmap, mb_idx_t, mb_map_sai, mb_tbuf_destroy, mb_tbuf_init,
    mb_tbuf_reset, mb_tbuf_t, validate_mapping_index,
};
use crate::mbpriv::{
    mb_cstr_bytes, KOM_DBG_FLAG, MB_DBG_ALN_PE, MB_DBG_ALN_SEQ, MB_DBG_ANCHOR, MB_DBG_AN_POS,
    MB_DBG_QNAME, MB_DBG_SEED,
};
use crate::options::{
    mb_opt_adap, mb_opt_init, mb_opt_preset, mb_opt_t, MB_F_ADAP, MB_F_COPY_COMMENT, MB_F_EQX,
    MB_F_LONG, MB_F_METH, MB_F_NO_ALN, MB_F_NO_KALLOC, MB_F_NO_PAIRING, MB_F_NO_UNMAP, MB_F_PAF,
    MB_F_PE, MB_F_PE_PREDEF, MB_F_PRIMARY5, MB_F_SUPP_SOFT, MB_F_WRITE_CS, MB_F_WRITE_DS,
    MB_F_WRITE_MD,
};
use crate::pe::{mb_hit_buf_t, mb_hit_t, mb_pair, mb_pestat_t, pestat};
use crate::seed::seed_intv_batch_with;
use rayon::ThreadPool;
use std::io;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::{fs, io::BufWriter, io::Write};

fn c_strerror(errno: i32) -> String {
    std::io::Error::from_raw_os_error(errno)
        .to_string()
        .trim_end_matches(&format!(" (os error {errno})"))
        .to_string()
}

fn c_bytes(s: &[u8]) -> &[u8] {
    &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]
}

fn args_to_bytes<A: AsRef<[u8]>>(argv: &[A]) -> Vec<Vec<u8>> {
    argv.iter().map(|arg| arg.as_ref().to_vec()).collect()
}

fn c_str(s: &str) -> &str {
    let end = s.as_bytes().iter().position(|&c| c == 0).unwrap_or(s.len());
    &s[..end]
}

fn c_str_eq(s: &str, expected: &str) -> bool {
    c_str(s).as_bytes() == expected.as_bytes()
}

#[derive(Clone, Copy)]
struct MappingHeader<'a> {
    text: Option<&'a [u8]>,
    read_group: Option<&'a [u8]>,
}

impl<'a> MappingHeader<'a> {
    fn from_text(text: Option<&'a [u8]>) -> Self {
        let read_group = text.and_then(|text| {
            let mut groups = text.split(|&c| c == b'\n').filter_map(|line| {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                let fields = line.strip_prefix(b"@RG\t")?;
                fields
                    .split(|&c| c == b'\t')
                    .find_map(|field| field.strip_prefix(b"ID:"))
            });
            let id = groups.next()?;
            (groups.next().is_none() && !id.is_empty()).then_some(id)
        });
        Self { text, read_group }
    }
}

pub struct pipeline_t<'a, 'w, 'p> {
    pub n_fp: i32,
    pub n_threads: i32,
    pub n_base: i64,
    pub n_seq: i64,
    pub mb_size: i64,
    pub opt: &'a mb_opt_t,
    pub fp: Vec<mb_bseq_file_t>,
    pub idx: &'a mb_idx_t,
    pub worker_pool: Option<&'p ThreadPool>,
    pub output: Vec<u8>,
    pub output_writer: Option<&'w mut dyn Write>,
    pub(crate) diag: Diag,
}

#[derive(Debug)]
pub struct step_t<'a> {
    pub opt: &'a mb_opt_t,
    pub idx: &'a mb_idx_t,
    pub n_seq: i32,
    pub n_frag: i32,
    pub n_sb: i32,
    pub n_pe: i32,
    pub n_hit: Vec<i32>,
    pub seg_off: Vec<i32>,
    pub seg_cnt: Vec<i32>,
    pub sb_off: Vec<i32>,
    pub sb_cnt: Vec<i32>,
    pub pes: [mb_pestat_t; 4],
    pub seq: Vec<mb_bseq1_t>,
    pub hit: Vec<mb_hit_buf_t>,
    pub tbuf: Vec<mb_tbuf_t>,
}

#[derive(Clone, Copy)]
struct SeBatchView<'a> {
    opt: &'a mb_opt_t,
    idx: &'a mb_idx_t,
    seq: &'a [mb_bseq1_t],
    seg_off: &'a [i32],
    seg_cnt: &'a [i32],
    sb_off: &'a [i32],
    sb_cnt: &'a [i32],
}

#[derive(Clone, Copy)]
struct SeBatchOutputs {
    n_hit: *mut i32,
    hit: *mut mb_hit_buf_t,
}

unsafe impl Send for SeBatchOutputs {}
unsafe impl Sync for SeBatchOutputs {}

impl SeBatchOutputs {
    unsafe fn write(self, idx: usize, n_hit: i32, hit: Vec<mb_hit_t>) {
        // SAFETY: callers partition work by non-overlapping sub-batches,
        // so each read slot is written by at most one worker.
        unsafe {
            *self.n_hit.add(idx) = n_hit;
            *self.hit.add(idx) = mb_hit_buf_t::from_vec(hit);
        }
    }
}

#[derive(Clone, Copy)]
struct SeBatchScratch {
    tbuf: *mut mb_tbuf_t,
    len: usize,
}

unsafe impl Send for SeBatchScratch {}
unsafe impl Sync for SeBatchScratch {}

impl SeBatchScratch {
    unsafe fn with(self, tid: usize, f: impl FnOnce(&mut mb_tbuf_t)) {
        // Checked in release too: this guards the unsafe pointer offset below
        // and runs once per task, so the cost is negligible.
        assert!(
            tid < self.len,
            "worker id {tid} out of range for {} scratch buffers",
            self.len
        );
        // SAFETY: Each logical worker exclusively uses the scratch buffer
        // at its ID, and the scoped tasks finish before scratch is released.
        unsafe { f(&mut *self.tbuf.add(tid)) }
    }
}

#[derive(Clone, Copy)]
struct PePairView<'a> {
    opt: &'a mb_opt_t,
    idx: &'a mb_idx_t,
    seq: &'a [mb_bseq1_t],
    seg_off: &'a [i32],
    seg_cnt: &'a [i32],
    pes: &'a [mb_pestat_t; 4],
}

#[derive(Clone, Copy)]
struct PePairOutputs {
    n_hit: *mut i32,
    hit: *mut mb_hit_buf_t,
}

unsafe impl Send for PePairOutputs {}
unsafe impl Sync for PePairOutputs {}

impl PePairOutputs {
    unsafe fn pair_in_place(self, view: PePairView<'_>, frag: usize, tid: i32) {
        if view.seg_cnt[frag] != 2 {
            return;
        }
        let off = view.seg_off[frag] as usize;
        if (KOM_DBG_FLAG.load(Ordering::Relaxed) & MB_DBG_QNAME) != 0 {
            write_qname_debug(&view.seq[off].name, tid);
        }
        let len = [view.seq[off].l_seq as i32, view.seq[off + 1].l_seq as i32];
        let seq = [&*view.seq[off].seq, &*view.seq[off + 1].seq];
        // SAFETY: paired-end work is partitioned by fragment. Each
        // two-read hit slot is owned by exactly one fragment.
        unsafe {
            let mut n_pair = [*self.n_hit.add(off), *self.n_hit.add(off + 1)];
            let mut hit_pair = [
                std::mem::take(&mut *self.hit.add(off)).into_vec(),
                std::mem::take(&mut *self.hit.add(off + 1)).into_vec(),
            ];
            mb_pair(
                (),
                view.opt,
                &view.idx.l2b,
                &mut n_pair,
                &mut hit_pair,
                view.pes,
                len,
                seq,
            );
            *self.n_hit.add(off) = n_pair[0];
            *self.n_hit.add(off + 1) = n_pair[1];
            *self.hit.add(off) = mb_hit_buf_t::from_vec(std::mem::take(&mut hit_pair[0]));
            *self.hit.add(off + 1) = mb_hit_buf_t::from_vec(std::mem::take(&mut hit_pair[1]));
        }
    }
}

/// The `--dbg-qname` line `QP\t<name>\t<tid>` of `worker_for_pe`. Like C's
/// `fprintf("%s")`, the name is written as raw bytes up to its first NUL.
fn qname_debug_line(name: &[u8], tid: i32) -> Vec<u8> {
    let name = mb_cstr_bytes(name);
    let mut line = Vec::with_capacity(name.len() + 16);
    line.extend_from_slice(b"QP\t");
    line.extend_from_slice(name);
    line.extend_from_slice(format!("\t{tid}\n").as_bytes());
    line
}

fn write_qname_debug(name: &[u8], tid: i32) {
    // A debug line that cannot be written is dropped, like an unchecked fprintf.
    let _ = io::stderr().lock().write_all(&qname_debug_line(name, tid));
}

fn release_step_tbuf(s: &mut step_t<'_>) {
    for b in std::mem::take(&mut s.tbuf) {
        mb_tbuf_destroy(Some(b));
    }
}

/// Original C static function `worker_for_se_batch` from `minibwa/map-main.c:33`.
fn worker_for_se_batch_collect_view(
    view: SeBatchView<'_>,
    i: i64,
    tid: i32,
    b: &mut mb_tbuf_t,
    outputs: Option<SeBatchOutputs>,
) -> Vec<(usize, i32, Vec<mb_hit_t>)> {
    let opt = view.opt;
    let idx = view.idx;
    let sb_i = i.max(0) as usize;
    let mut n = 0usize;
    let mut tot = 0usize;
    for k in 0..view.sb_cnt[sb_i] as usize {
        let frag = view.sb_off[sb_i] as usize + k;
        let off = view.seg_off[frag] as usize;
        let cnt = view.seg_cnt[frag] as usize;
        n += cnt;
        for j in 0..cnt {
            tot += view.seq[off + j].l_seq as usize;
        }
    }
    let mut out = if outputs.is_some() {
        Vec::new()
    } else {
        Vec::with_capacity(n)
    };
    let mut len = std::mem::take(&mut b.se_len);
    len.clear();
    len.resize(n, 0);
    let mut buf = std::mem::take(&mut b.se_buf);
    buf.clear();
    buf.reserve(tot.saturating_sub(buf.capacity()));
    let mut sai = std::mem::take(&mut b.se_sai);
    sai.clear();
    sai.resize(n, mb_sai_v::default());
    let mut p = 0usize;
    crate::stage_time::measure(crate::stage_time::Bucket::Encode, || {
        for k in 0..view.sb_cnt[sb_i] as usize {
            let frag = view.sb_off[sb_i] as usize + k;
            let off = view.seg_off[frag] as usize;
            let cnt = view.seg_cnt[frag] as usize;
            for j in 0..cnt {
                let t = &view.seq[off + j];
                len[p] = t.l_seq as i32;
                let range_st = buf.len();
                buf.extend(
                    t.seq
                        .iter()
                        .take(t.l_seq as usize)
                        .map(|&c| KOM_NT4_TABLE[c as usize]),
                );
                if idx.is_meth != 0 {
                    if (j & 1) == 0 {
                        for x in &mut buf[range_st..] {
                            if *x == 1 {
                                *x = 3;
                            }
                        }
                    } else {
                        for x in &mut buf[range_st..] {
                            if *x == 2 {
                                *x = 0;
                            }
                        }
                    }
                }
                p += 1;
            }
        }
    });
    debug_assert_eq!(p, n);
    let mut offsets = std::mem::take(&mut b.se_seq_offsets);
    offsets.clear();
    offsets.reserve(n.saturating_sub(offsets.capacity()));
    let mut range_st = 0usize;
    for &l in &len {
        offsets.push(range_st);
        range_st += l as usize;
    }
    crate::stage_time::measure(crate::stage_time::Bucket::Seed, || {
        // SAFETY: the encoder appended each query's length in bytes in
        // order. The offsets and lengths describe disjoint slices of buf.
        unsafe {
            seed_intv_batch_with(
                (),
                &idx.bwt,
                n as i32,
                &len,
                |i| buf.as_ptr().add(offsets[i]),
                opt.min_len,
                opt.max_sub_occ,
                &mut sai,
            );
        }
    });
    p = 0;
    for k in 0..view.sb_cnt[sb_i] as usize {
        let frag = view.sb_off[sb_i] as usize + k;
        let off = view.seg_off[frag] as usize;
        let cnt = view.seg_cnt[frag] as usize;
        for j in 0..cnt {
            let t = &view.seq[off + j];
            let mt = if idx.is_meth == 0 {
                l2b_meth_t::L2B_METH_NONE
            } else if (j & 1) == 0 {
                l2b_meth_t::L2B_METH_C2T
            } else {
                l2b_meth_t::L2B_METH_G2A
            };
            let mut opt_adap = mb_opt_t::default();
            mb_opt_adap(opt, t.l_seq as i32, &mut opt_adap);
            let mut n_hit = 0;
            let hit = mb_map_sai(
                &opt_adap,
                idx,
                t.l_seq as i64,
                &t.seq,
                mt,
                &mut sai[p],
                &mut n_hit,
                b,
                Some(&t.name),
            );
            if let Some(outputs) = outputs {
                unsafe { outputs.write(off + j, n_hit, hit) };
            } else {
                out.push((off + j, n_hit, hit));
            }
            p += 1;
        }
    }
    let _ = tot;
    let _ = tid;
    b.se_len = len;
    b.se_buf = buf;
    b.se_seq_offsets = offsets;
    b.se_sai = sai;
    mb_tbuf_reset(b, opt.cap_kalloc);
    crate::stage_time::flush_local();
    out
}

fn worker_for_se_batch_collect(
    s: &mut step_t<'_>,
    i: i64,
    tid: i32,
) -> Vec<(usize, i32, Vec<mb_hit_t>)> {
    let tid_idx = tid.max(0) as usize;
    let mut b = mb_tbuf_init(((s.opt.flag & MB_F_NO_KALLOC) != 0) as i32);
    let b = if tid_idx < s.tbuf.len() {
        &mut s.tbuf[tid_idx]
    } else {
        &mut b
    };
    worker_for_se_batch_collect_view(
        SeBatchView {
            opt: s.opt,
            idx: s.idx,
            seq: &s.seq,
            seg_off: &s.seg_off,
            seg_cnt: &s.seg_cnt,
            sb_off: &s.sb_off,
            sb_cnt: &s.sb_cnt,
        },
        i,
        tid,
        b,
        None,
    )
}

/// Original C static function `worker_for_se_batch` from `minibwa/map-main.c:33`.
fn worker_for_se_batch(s: &mut step_t<'_>, i: i64, tid: i32) {
    for (idx, n_hit, hit) in worker_for_se_batch_collect(s, i, tid) {
        s.n_hit[idx] = n_hit;
        s.hit[idx] = mb_hit_buf_t::from_vec(hit);
    }
}

fn worker_for_pe_collect(
    s: &step_t<'_>,
    i: i64,
    tid: i32,
) -> Option<(usize, [i32; 2], [Vec<mb_hit_t>; 2])> {
    let frag = i.max(0) as usize;
    if s.seg_cnt[frag] != 2 {
        return None;
    }
    let off = s.seg_off[frag] as usize;
    if (KOM_DBG_FLAG.load(Ordering::Relaxed) & MB_DBG_QNAME) != 0 {
        write_qname_debug(&s.seq[off].name, tid);
    }
    let len = [s.seq[off].l_seq as i32, s.seq[off + 1].l_seq as i32];
    let seq = [&*s.seq[off].seq, &*s.seq[off + 1].seq];
    let mut n_pair = [s.n_hit[off], s.n_hit[off + 1]];
    let mut hit_pair = [
        s.hit[off].as_slice().to_vec(),
        s.hit[off + 1].as_slice().to_vec(),
    ];
    mb_pair(
        (),
        s.opt,
        &s.idx.l2b,
        &mut n_pair,
        &mut hit_pair,
        &s.pes,
        len,
        seq,
    );
    Some((off, n_pair, hit_pair))
}

/// Original C static function `worker_for_pe` from `minibwa/map-main.c:82`.
fn worker_for_pe(s: &mut step_t<'_>, i: i64, tid: i32) {
    let frag = i.max(0) as usize;
    if s.seg_cnt[frag] != 2 {
        return;
    }
    let off = s.seg_off[frag] as usize;
    if (KOM_DBG_FLAG.load(Ordering::Relaxed) & MB_DBG_QNAME) != 0 {
        write_qname_debug(&s.seq[off].name, tid);
    }
    let len = [s.seq[off].l_seq as i32, s.seq[off + 1].l_seq as i32];
    let seq = [&*s.seq[off].seq, &*s.seq[off + 1].seq];
    let mut n_pair = [s.n_hit[off], s.n_hit[off + 1]];
    let mut hit_pair = [
        std::mem::take(&mut s.hit[off]).into_vec(),
        std::mem::take(&mut s.hit[off + 1]).into_vec(),
    ];
    mb_pair(
        (),
        s.opt,
        &s.idx.l2b,
        &mut n_pair,
        &mut hit_pair,
        &s.pes,
        len,
        seq,
    );
    s.n_hit[off] = n_pair[0];
    s.n_hit[off + 1] = n_pair[1];
    s.hit[off] = mb_hit_buf_t::from_vec(std::mem::take(&mut hit_pair[0]));
    s.hit[off + 1] = mb_hit_buf_t::from_vec(std::mem::take(&mut hit_pair[1]));
    let _ = tid;
}

/// Original C static function `worker_pipeline` from `minibwa/map-main.c:98`.
type BatchReader<'a> = dyn FnMut() -> io::Result<Vec<mb_bseq1_t>> + Send + 'a;

fn read_mapping_step<'a>(
    p: &mut pipeline_t<'a, '_, '_>,
    read_batch: Option<&mut BatchReader<'_>>,
) -> io::Result<Option<step_t<'a>>> {
    const MIN_READ_CNT: i32 = 40000;
    let opt = p.opt;
    let with_qual = ((opt.flag & MB_F_PAF) == 0) as i32;
    let with_comment = ((opt.flag & MB_F_COPY_COMMENT) != 0) as i32;
    let frag_mode = (p.n_fp > 1 || (opt.flag & MB_F_PE) != 0) as i32;
    let validate_batch = read_batch.is_some();
    let mut seq = crate::stage_time::measure(crate::stage_time::Bucket::ReadIo, || {
        if let Some(read_batch) = read_batch {
            read_batch()
        } else if p.n_fp > 1 {
            try_mb_bseq_read_frag(&mut p.fp, p.mb_size, with_qual, with_comment)
        } else {
            try_mb_bseq_read(
                &mut p.fp[0],
                p.mb_size,
                with_qual,
                with_comment,
                frag_mode,
                MIN_READ_CNT,
                opt.max_mb_size,
            )
        }
    })?;
    if seq.is_empty() {
        return Ok(None);
    }
    let n_seq = i32::try_from(seq.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "too many reads in a batch"))?;
    let n_workers = p.worker_pool.map_or(1, |pool| {
        pool.current_num_threads().min(opt.n_thread as usize)
    });
    let mut s = step_t {
        opt,
        idx: p.idx,
        n_seq,
        n_frag: 0,
        n_sb: 0,
        n_pe: 0,
        n_hit: vec![0; n_seq as usize],
        seg_off: vec![0; n_seq as usize],
        seg_cnt: vec![0; n_seq as usize],
        sb_off: vec![0; n_seq as usize + 1],
        sb_cnt: vec![0; n_seq as usize + 1],
        pes: [mb_pestat_t {
            failed: 1,
            ..Default::default()
        }; 4],
        hit: vec![mb_hit_buf_t::default(); n_seq as usize],
        tbuf: Vec::with_capacity(n_workers),
        seq: Vec::new(),
    };
    for t in &mut seq {
        if validate_batch
            && (t.l_seq != t.seq.len() as u64
                || t.qual
                    .as_ref()
                    .is_some_and(|quality| quality.as_bytes().len() != t.seq.len()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inconsistent read sequence or quality length",
            ));
        }
        if t.l_seq > i32::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "read length exceeds the mapper's supported range",
            ));
        }
        t.id = p.n_seq as u64;
        p.n_seq += 1;
    }
    for _ in 0..n_workers {
        s.tbuf
            .push(mb_tbuf_init(((opt.flag & MB_F_NO_KALLOC) != 0) as i32));
    }
    s.seq = seq;
    let mut j = 0usize;
    for i in 1..=s.n_seq as usize {
        if i == s.n_seq as usize
            || frag_mode == 0
            || mb_qname_same(&s.seq[i - 1].name, &s.seq[i].name) == 0
        {
            if i - j > 2 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "query '{}' has more than two segments",
                        String::from_utf8_lossy(&s.seq[j].name)
                    ),
                ));
            }
            s.seg_cnt[s.n_frag as usize] = (i - j) as i32;
            s.seg_off[s.n_frag as usize] = j as i32;
            s.n_frag += 1;
            if i - j == 2 {
                s.n_pe += 1;
            }
            j = i;
        }
    }
    if s.n_pe > 0 {
        for i in 0..s.n_frag as usize {
            if s.seg_cnt[i] != 2 {
                continue;
            }
            let j0 = s.seg_off[i] as usize;
            let j1 = j0 + 1;
            // C measures the names with strlen(), so stop at an embedded NUL.
            let l0 = mb_cstr_bytes(&s.seq[j0].name).len();
            let l1 = mb_cstr_bytes(&s.seq[j1].name).len();
            if l0 >= 3
                && l0 == l1
                && s.seq[j0].name[l0 - 1] != s.seq[j1].name[l1 - 1]
                && s.seq[j0].name[l0 - 2] == b'/'
            {
                s.seq[j0].name = s.seq[j0].name[..l0 - 2].into();
                s.seq[j1].name = s.seq[j1].name[..l1 - 2].into();
            }
        }
    }
    let mut sb_len = 0i64;
    let mut sb_off = 0usize;
    for i in 0..s.n_frag as usize {
        if sb_len >= i64::from(opt.sb_len) || i - sb_off >= opt.sb_seq as usize {
            s.sb_off[s.n_sb as usize] = sb_off as i32;
            s.sb_cnt[s.n_sb as usize] = (i - sb_off) as i32;
            s.n_sb += 1;
            sb_len = 0;
            sb_off = i;
        }
        for j in 0..s.seg_cnt[i] as usize {
            sb_len += s.seq[s.seg_off[i] as usize + j].l_seq as i64;
        }
    }
    s.sb_off[s.n_sb as usize] = sb_off as i32;
    s.sb_cnt[s.n_sb as usize] = (s.n_frag as usize - sb_off) as i32;
    s.n_sb += 1;
    Ok(Some(s))
}

fn worker_pipeline<'a, 'w, 'p>(
    p: &mut pipeline_t<'a, 'w, 'p>,
    step: i32,
    input: Option<step_t<'a>>,
    read_group: Option<&[u8]>,
) -> io::Result<Option<step_t<'a>>> {
    let opt = p.opt;
    if step == 1 {
        let Some(mut s) = input else {
            return Ok(None);
        };
        if let Some(pool) = p.worker_pool {
            let view = SeBatchView {
                opt: s.opt,
                idx: s.idx,
                seq: &s.seq,
                seg_off: &s.seg_off,
                seg_cnt: &s.seg_cnt,
                sb_off: &s.sb_off,
                sb_cnt: &s.sb_cnt,
            };
            let outputs = SeBatchOutputs {
                n_hit: s.n_hit.as_mut_ptr(),
                hit: s.hit.as_mut_ptr(),
            };
            let scratch = SeBatchScratch {
                tbuf: s.tbuf.as_mut_ptr(),
                len: s.tbuf.len(),
            };
            kt_for_rayon(
                pool,
                opt.n_thread,
                |i, tid| unsafe {
                    scratch.with(tid as usize, |b| {
                        worker_for_se_batch_collect_view(view, i, tid, b, Some(outputs));
                    });
                },
                s.n_sb as i64,
            );
        } else {
            for i in 0..s.n_sb {
                worker_for_se_batch(&mut s, i as i64, 0);
            }
        }
        if (opt.flag & MB_F_PE) != 0
            && s.n_frag < s.n_seq
            && (opt.flag & (MB_F_NO_PAIRING | MB_F_NO_ALN)) == 0
        {
            if (opt.flag & MB_F_PE_PREDEF) != 0 || s.n_pe < 20 {
                s.pes[1].failed = 0;
                s.pes[1].avg = opt.pe_avg as f64;
                s.pes[1].std = opt.pe_std as f64;
                s.pes[1].lo = opt.pe_lo;
                s.pes[1].hi = opt.pe_hi;
            } else {
                pestat(
                    opt, s.n_frag, &s.seg_off, &s.seg_cnt, &s.n_hit, &s.hit, &mut s.pes, &p.diag,
                );
            }
            let _pair_t0 = if crate::stage_time::enabled() {
                Some(std::time::Instant::now())
            } else {
                None
            };
            if let Some(pool) = p.worker_pool {
                let view = PePairView {
                    opt: s.opt,
                    idx: s.idx,
                    seq: &s.seq,
                    seg_off: &s.seg_off,
                    seg_cnt: &s.seg_cnt,
                    pes: &s.pes,
                };
                let outputs = PePairOutputs {
                    n_hit: s.n_hit.as_mut_ptr(),
                    hit: s.hit.as_mut_ptr(),
                };
                kt_for_rayon(
                    pool,
                    opt.n_thread,
                    |i, tid| unsafe { outputs.pair_in_place(view, i as usize, tid) },
                    s.n_frag as i64,
                );
            } else {
                for i in 0..s.n_frag {
                    worker_for_pe(&mut s, i as i64, 0);
                }
            }
            if let Some(t0) = _pair_t0 {
                crate::stage_time::accumulate_global(
                    crate::stage_time::Bucket::Pair,
                    t0.elapsed().as_nanos() as u64,
                );
            }
        }
        Ok(Some(s))
    } else if step == 2 {
        let Some(mut s) = input else {
            return Ok(None);
        };
        let mut out = kstring_t::default();
        const OUTPUT_FLUSH_BYTES: usize = 1 << 20;
        const OUTPUT_RETAIN_BYTES: usize = 16 << 20;
        let mut tot_len = 0i64;
        release_step_tbuf(&mut s);
        let _stage2 = if crate::stage_time::enabled() {
            Some(std::time::Instant::now())
        } else {
            None
        };
        for k in 0..s.n_frag as usize {
            let seg_st = s.seg_off[k] as usize;
            let seg_en = seg_st + s.seg_cnt[k] as usize;
            if p.output_writer.is_none() {
                out.l = 0;
            }
            for i in seg_st..seg_en {
                let mate_qlen = if seg_en - seg_st > 1 {
                    let mate_idx = if i != seg_en - 1 { i + 1 } else { seg_st };
                    s.seq[mate_idx].l_seq as i32
                } else {
                    0
                };
                tot_len += s.seq[i].l_seq as i64;
                if s.n_hit[i] > 0 {
                    let mut n_sec = 0;
                    for j in 0..s.n_hit[i] as usize {
                        let h = &s.hit[i][j];
                        if h.parent == h.id || n_sec < opt.out_n {
                            if h.parent != h.id {
                                let p_hit = &s.hit[i][h.parent as usize];
                                if let (Some(parent), Some(extra)) =
                                    (p_hit.p.as_ref(), h.p.as_ref())
                                {
                                    if (extra.dp_max as f64)
                                        < opt.out_s as f64 * parent.dp_max as f64
                                    {
                                        continue;
                                    }
                                } else if (h.score as f64) < opt.out_s as f64 * p_hit.score as f64 {
                                    continue;
                                }
                            }
                            mb_format_with_rg(
                                (),
                                &mut out,
                                &p.idx.l2b,
                                &s.seq[i],
                                (seg_en - seg_st) as i32,
                                &s.n_hit[seg_st..seg_en],
                                &s.hit[seg_st..seg_en],
                                j as i32,
                                opt,
                                (i - seg_st) as i32,
                                mate_qlen,
                                read_group,
                            );
                        }
                        if h.parent != h.id {
                            n_sec += 1;
                        }
                    }
                } else if (opt.flag & MB_F_NO_UNMAP) == 0 {
                    mb_format_with_rg(
                        (),
                        &mut out,
                        &p.idx.l2b,
                        &s.seq[i],
                        (seg_en - seg_st) as i32,
                        &s.n_hit[seg_st..seg_en],
                        &s.hit[seg_st..seg_en],
                        -1,
                        opt,
                        (i - seg_st) as i32,
                        mate_qlen,
                        read_group,
                    );
                }
            }
            for i in seg_st..seg_en {
                s.hit[i] = mb_hit_buf_t::default();
                s.seq[i] = mb_bseq1_t::default();
            }
            if p.output_writer.is_some() {
                if out.l >= OUTPUT_FLUSH_BYTES {
                    if let Some(writer) = p.output_writer.as_mut() {
                        writer.write_all(&out.s[..out.l])?;
                    }
                    out.l = 0;
                    if out.s.capacity() > OUTPUT_RETAIN_BYTES {
                        out = kstring_t::default();
                    }
                }
            } else {
                p.output.extend_from_slice(&out.s[..out.l]);
                out.l = 0;
            }
        }
        if out.l > 0 && p.output_writer.is_some() {
            if let Some(writer) = p.output_writer.as_mut() {
                writer.write_all(&out.s[..out.l])?;
            }
        }
        if let Some(t0) = _stage2 {
            crate::stage_time::accumulate_global(
                crate::stage_time::Bucket::Output,
                t0.elapsed().as_nanos() as u64,
            );
        }
        p.n_base += tot_len;
        diagln!(
            p.diag,
            LEVEL_MESSAGE,
            "[M::worker_pipeline::{:.3}*{:.2}] mapped {} bp in {} sequences",
            kom_realtime(),
            kom_percent_cpu(),
            tot_len,
            s.n_seq
        );
        Ok(None)
    } else {
        Ok(None)
    }
}

/// Original C static function `mb_open_bseqs` from `minibwa/map-main.c:230`.
pub fn mb_open_bseqs(n: i32, fn_: &[&str]) -> Option<Vec<mb_bseq_file_t>> {
    let inputs = fn_.get(..n.max(0) as usize)?;
    let inputs = inputs
        .iter()
        .map(|name| name.as_bytes())
        .collect::<Vec<_>>();
    match open_bseqs(&inputs) {
        Ok(files) => Some(files),
        Err(error) => {
            eprintln!("{error}");
            None
        }
    }
}

fn open_bseqs_with_diag(inputs: &[&[u8]], diag: &Diag) -> io::Result<Vec<mb_bseq_file_t>> {
    let mut files = open_bseqs(inputs)?;
    for file in &mut files {
        file.diag = diag.clone();
    }
    Ok(files)
}

fn open_bseqs(inputs: &[&[u8]]) -> io::Result<Vec<mb_bseq_file_t>> {
    inputs
        .iter()
        .map(|&name| {
            let name = c_bytes(name);
            try_mb_bseq_open_bytes(Some(name)).map_err(|error| {
                let name = String::from_utf8_lossy(name);
                let reason = error
                    .raw_os_error()
                    .map(c_strerror)
                    .unwrap_or_else(|| error.to_string());
                io::Error::new(
                    error.kind(),
                    format!("ERROR: failed to open file '{name}': {reason}"),
                )
            })
        })
        .collect()
}

/// Original C global function `mb_map_file` from `minibwa/map-main.c:248`.
///
/// Input file names are raw bytes (`&str`, `String` and `&[u8]` all work).
/// Returns the status and, when no output file is given, the mapping output
/// as raw bytes; read and reference names are passed through unchanged.
pub fn mb_map_file<P: AsRef<[u8]>>(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    n: i32,
    fn_: &[P],
    fn_out: Option<&str>,
    hdr: Option<&str>,
) -> (i32, Vec<u8>) {
    let fn_ = fn_.iter().map(|name| name.as_ref()).collect::<Vec<_>>();
    map_file(
        opt,
        idx,
        n,
        &fn_,
        fn_out.map(str::as_bytes),
        MappingHeader::from_text(hdr.map(str::as_bytes)),
        None,
        &Diag::process(),
    )
}

fn map_file(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    n: i32,
    fn_: &[&[u8]],
    fn_out: Option<&[u8]>,
    hdr: MappingHeader<'_>,
    output_writer: Option<&mut dyn Write>,
    diag: &Diag,
) -> (i32, Vec<u8>) {
    let worker_pool = match build_worker_pool(opt) {
        Ok(pool) => pool,
        Err(error) => return (-1, format!("ERROR: {error}\n").into_bytes()),
    };
    map_file_with_pool(
        opt,
        idx,
        n,
        fn_,
        fn_out,
        hdr,
        worker_pool.as_ref(),
        output_writer,
        diag,
    )
}

fn build_worker_pool(opt: &mb_opt_t) -> io::Result<Option<ThreadPool>> {
    if opt.n_thread <= 1 {
        return Ok(None);
    }
    // Cap the pool at the available parallelism: `-t 5000` would otherwise start
    // 5000 threads. Batching uses `opt.n_thread`, so output does not change.
    let max = std::thread::available_parallelism().map_or(1, |n| n.get());
    rayon::ThreadPoolBuilder::new()
        .num_threads((opt.n_thread as usize).min(max))
        .build()
        .map(Some)
        .map_err(io::Error::other)
}

/// [`mb_map_file`] using `worker_pool` for the mapping threads.
pub fn mb_map_file_with_pool<P: AsRef<[u8]>>(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    n: i32,
    fn_: &[P],
    fn_out: Option<&str>,
    hdr: Option<&str>,
    worker_pool: Option<&ThreadPool>,
) -> (i32, Vec<u8>) {
    let fn_ = fn_.iter().map(|name| name.as_ref()).collect::<Vec<_>>();
    map_file_with_pool(
        opt,
        idx,
        n,
        &fn_,
        fn_out.map(str::as_bytes),
        MappingHeader::from_text(hdr.map(str::as_bytes)),
        worker_pool,
        None,
        &Diag::process(),
    )
}

fn map_file_with_pool(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    n: i32,
    fn_: &[&[u8]],
    fn_out: Option<&[u8]>,
    hdr: MappingHeader<'_>,
    worker_pool: Option<&ThreadPool>,
    output_writer: Option<&mut dyn Write>,
    diag: &Diag,
) -> (i32, Vec<u8>) {
    if n < 1 {
        return (-1, Vec::new());
    }
    if opt.n_thread <= 0 {
        return (-1, b"ERROR: thread count must be positive\n".to_vec());
    }
    let output_file = if let Some(name) = fn_out {
        let name = c_bytes(name);
        if name != b"-" {
            match fs::File::create(crate::kommon::c_bytes_path(name)) {
                Ok(fp) => Some(BufWriter::with_capacity(1 << 20, fp)),
                // Upstream fails silently and exits 0 (UPSTREAM_BUGS.md B5).
                Err(error) => {
                    let reason = error
                        .raw_os_error()
                        .map(c_strerror)
                        .unwrap_or_else(|| error.to_string());
                    return (
                        -1,
                        [
                            &b"ERROR: failed to open file '"[..],
                            name,
                            format!("' for writing: {reason}\n").as_bytes(),
                        ]
                        .concat(),
                    );
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    let Some(inputs) = fn_.get(..n as usize) else {
        return (-1, Vec::new());
    };
    let fp = match open_bseqs_with_diag(inputs, diag) {
        Ok(fp) => fp,
        Err(error) => {
            diagln!(diag, LEVEL_ERROR, "{error}");
            return (-1, Vec::new());
        }
    };
    let result = match output_file {
        Some(mut file) => run_map_pipeline(opt, idx, fp, hdr, worker_pool, Some(&mut file), diag),
        None => run_map_pipeline(opt, idx, fp, hdr, worker_pool, output_writer, diag),
    };
    match result {
        Ok(output) => (0, output),
        Err(error) => (-1, format!("ERROR: {error}\n").into_bytes()),
    }
}

/// Map one or more FASTA or FASTQ inputs to a writer, returning filesystem, read,
/// thread creation, and output errors. Supply a Rayon pool to reuse its threads.
/// If the supplied SAM header has a single read group, its ID tags the records.
pub fn try_mb_map_file_write<P: AsRef<[u8]>>(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    inputs: &[P],
    writer: &mut dyn Write,
    header: Option<&str>,
    pool: Option<&ThreadPool>,
) -> io::Result<()> {
    if inputs.is_empty() || opt.n_thread <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mapping requires at least one input and a positive thread count",
        ));
    }
    let diag = Diag::process();
    let inputs = inputs.iter().map(|name| name.as_ref()).collect::<Vec<_>>();
    let fp = open_bseqs_with_diag(&inputs, &diag)?;
    let own_pool = if pool.is_none() {
        build_worker_pool(opt)?
    } else {
        None
    };
    run_map_pipeline(
        opt,
        idx,
        fp,
        MappingHeader::from_text(header.map(str::as_bytes)),
        pool.or(own_pool.as_ref()),
        Some(writer),
        &diag,
    )?;
    Ok(())
}

/// Map owned batches from an in-process reader through the same pipeline as the CLI.
///
/// Return an empty batch at EOF. When paired-end mode is enabled, place mates
/// next to each other, with matching read names, in the same batch. The mapper
/// assigns read IDs in input order. It submits complete records through
/// `Write::write_all`, preceded by the optional header. For finite inputs, reads can be prefetched
/// on a scoped worker while the caller writes output. For live streams, set
/// `prefetch` to false so a blocked reader cannot delay a writer error.
pub fn try_mb_map_batches_write(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    mut read_batch: impl FnMut() -> io::Result<Vec<mb_bseq1_t>> + Send,
    writer: &mut dyn Write,
    header: Option<&str>,
    pool: Option<&ThreadPool>,
    prefetch: bool,
) -> io::Result<()> {
    opt.validate_mapping_options()?;
    let own_pool = if pool.is_none() {
        build_worker_pool(opt)?
    } else {
        None
    };
    run_map_pipeline_with_source(
        opt,
        idx,
        Vec::new(),
        MappingHeader::from_text(header.map(str::as_bytes)),
        pool.or(own_pool.as_ref()),
        Some(writer),
        &Diag::process(),
        Some(&mut read_batch),
        prefetch,
    )?;
    Ok(())
}

fn run_map_pipeline(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    fp: Vec<mb_bseq_file_t>,
    header: MappingHeader<'_>,
    worker_pool: Option<&ThreadPool>,
    output_writer: Option<&mut dyn Write>,
    diag: &Diag,
) -> io::Result<Vec<u8>> {
    let prefetch = fp.iter().all(|input| input.is_regular_file);
    run_map_pipeline_with_source(
        opt,
        idx,
        fp,
        header,
        worker_pool,
        output_writer,
        diag,
        None,
        prefetch,
    )
}

fn run_map_pipeline_with_source(
    opt: &mb_opt_t,
    idx: &mb_idx_t,
    fp: Vec<mb_bseq_file_t>,
    header: MappingHeader<'_>,
    worker_pool: Option<&ThreadPool>,
    mut output_writer: Option<&mut dyn Write>,
    diag: &Diag,
    mut read_batch: Option<&mut BatchReader<'_>>,
    prefetch: bool,
) -> io::Result<Vec<u8>> {
    opt.validate_mapping_options()?;
    validate_mapping_index(idx)?;
    let mut chaining;
    let opt = if opt.flag & MB_F_NO_ALN != 0 {
        chaining = opt.clone();
        chaining.flag |= MB_F_NO_PAIRING | MB_F_PAF;
        &chaining
    } else {
        opt
    };
    let n_fp = i32::try_from(fp.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many input files"))?;
    let header_text = header.text.unwrap_or_default();
    if let Some(writer) = output_writer.as_mut() {
        if !header_text.is_empty() {
            writer.write_all(header_text)?;
        }
    }
    let new_pipeline = |fp, output, output_writer| pipeline_t {
        n_fp,
        n_threads: opt.n_thread.min(3),
        n_base: 0,
        n_seq: 0,
        mb_size: opt.mb_size,
        opt,
        fp,
        idx,
        worker_pool,
        output,
        output_writer,
        diag: diag.clone(),
    };
    let output = if output_writer.is_none() {
        header_text.to_vec()
    } else {
        Vec::new()
    };
    // Keep I/O on the caller for streams, where read-ahead can block indefinitely,
    // and inside the mapping pool, where a waiting caller could occupy its last worker.
    let pipeline_threads =
        worker_pool.is_some_and(|pool| pool.current_thread_index().is_none()) && prefetch;
    let mut pl = if pipeline_threads {
        std::thread::scope(|scope| {
            let (read_tx, read_rx) = mpsc::sync_channel(2);
            let (map_tx, map_rx) = mpsc::sync_channel(2);
            let read_worker =
                std::thread::Builder::new().spawn_scoped(scope, move || -> io::Result<()> {
                    let mut read_pl = new_pipeline(fp, Vec::new(), None);
                    while let Some(step) =
                        read_mapping_step(&mut read_pl, read_batch.as_deref_mut())?
                    {
                        let result = crate::stage_time::measure(
                            crate::stage_time::Bucket::PipeReadSend,
                            || read_tx.send(step),
                        );
                        if result.is_err() {
                            break;
                        }
                    }
                    crate::stage_time::flush_local();
                    Ok(())
                })?;
            let map_worker =
                std::thread::Builder::new().spawn_scoped(scope, move || -> io::Result<()> {
                    let mut map_pl = new_pipeline(Vec::new(), Vec::new(), None);
                    while let Ok(step) =
                        crate::stage_time::measure(crate::stage_time::Bucket::PipeMapRecv, || {
                            read_rx.recv()
                        })
                    {
                        if let Some(mut step) = worker_pipeline(&mut map_pl, 1, Some(step), None)? {
                            release_step_tbuf(&mut step);
                            let result = crate::stage_time::measure(
                                crate::stage_time::Bucket::PipeMapSend,
                                || map_tx.send(step),
                            );
                            if result.is_err() {
                                break;
                            }
                        }
                    }
                    crate::stage_time::flush_local();
                    Ok(())
                })?;
            let mut out_pl = new_pipeline(Vec::new(), output, output_writer);
            let output_result = (|| -> io::Result<()> {
                while let Ok(step) =
                    crate::stage_time::measure(crate::stage_time::Bucket::PipeOutRecv, || {
                        map_rx.recv()
                    })
                {
                    worker_pipeline(&mut out_pl, 2, Some(step), header.read_group)?;
                }
                Ok(())
            })();
            // Disconnect downstream before waiting for a worker blocked on send.
            drop(map_rx);
            let mapping_result = map_worker.join();
            let reading_result = read_worker.join();
            crate::stage_time::flush_local();
            output_result?;
            mapping_result.map_err(|_| io::Error::other("mapping thread panicked"))??;
            reading_result.map_err(|_| io::Error::other("input thread panicked"))??;
            Ok::<_, io::Error>(out_pl)
        })?
    } else {
        let mut pl = new_pipeline(fp, output, output_writer);
        while let Some(step) = read_mapping_step(&mut pl, read_batch.as_deref_mut())? {
            let Some(step) = worker_pipeline(&mut pl, 1, Some(step), None)? else {
                break;
            };
            worker_pipeline(&mut pl, 2, Some(step), header.read_group)?;
        }
        pl
    };
    if let Some(writer) = pl.output_writer.as_mut() {
        writer.flush()?;
    }
    Ok(pl.output)
}

fn mb_insert_hdr(str_: &[u8]) -> Vec<u8> {
    try_mb_insert_hdr(str_).unwrap_or_default()
}

/// [`mb_insert_hdr`] that reports a header file that can't be opened or read
/// (upstream silently ignores it and exits 0; UPSTREAM_BUGS B15).
fn try_mb_insert_hdr(str_: &[u8]) -> io::Result<Vec<u8>> {
    let str_ = c_bytes(str_);
    if str_.first() == Some(&b'@') && str_.len() > 4 {
        let mut out = mb_escape(str_);
        out.push(b'\n');
        return Ok(out);
    }
    if str_.first() == Some(&b'@') {
        return Ok(Vec::new());
    }

    let fp = fs::File::open(crate::kommon::c_bytes_path(str_))?;
    let mut reader = open_maybe_gzip(fp, DEFAULT_INPUT_BUFFER)?;
    let mut out = Vec::new();
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        // ks_getuntil(KS_SEP_LINE) drops the newline and then at most one CR.
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.len() > 1 && line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.first() == Some(&b'@') && line.len() > 4 && line.get(3) == Some(&b'\t') {
            // Written with "%s\n", so a NUL ends the line early.
            out.extend_from_slice(c_bytes(&line));
            out.push(b'\n');
        }
        line.clear();
    }
    Ok(out)
}

/// Original C static function `usage` from `minibwa/map-main.c:296`.
pub fn usage(to_stdout: bool, opt: &mb_opt_t) -> (i32, String) {
    let mut out = String::new();
    out.push_str("Usage: minibwa map [options] <in.idx> <in.fastq>\n");
    out.push_str("Options:\n");
    out.push_str("  Common:\n");
    out.push_str("    -f               output PAF (SAM by default)\n");
    out.push_str(&format!(
        "    -t INT           number of worker threads [{}]\n",
        opt.n_thread
    ));
    out.push_str(&format!(
        "    -l NUM           treat reads <NUM as short reads in the default adaptive mode [{}]\n",
        opt.max_sr_len
    ));
    out.push_str(
        "    -R STR           SAM read group line in a format like '@RG\\tID:foo\\tSM:bar' []\n",
    );
    out.push_str("    -b STR           output a base alignment tag: cs, ds or MD []\n");
    out.push_str("    --hic            map Hi-C reads; equivalent to option -5P\n");
    out.push_str("    --meth           map *directional* bisulfite sequencing reads\n");
    out.push_str("  Mapping:\n");
    out.push_str(&format!(
        "    -k INT           min seed length [{}]\n",
        opt.min_len
    ));
    out.push_str(&format!(
        "    -c NUM           max seed occurrences [{}]\n",
        opt.max_occ
    ));
    out.push_str(&format!(
        "    -g NUM           max gap size, controlling extension and chain breaking [{}]\n",
        opt.max_gap
    ));
    out.push_str(&format!("    -w NUM           bandwidth [{}]\n", opt.bw));
    out.push_str(&format!(
        "    -W NUM           long bandwidth (for long reads or the adaptive mode) [{}]\n",
        opt.bw_long
    ));
    out.push_str(&format!(
        "    -m INT           min chaining score [{}]\n",
        opt.min_chain_score
    ));
    out.push_str(&format!(
        "    -p FLOAT         min secondary-to-primary score ratio [{}]\n",
        opt.pri_ratio
    ));
    out.push_str(&format!(
        "    -N INT           retain at most INT secondary alignments [{}]\n",
        opt.best_n
    ));
    out.push_str("    --chain-only     perform chaining only without base alignment; force -fP\n");
    out.push_str(
        "    -x STR           preset (sr, lr or adap for mixed short/long reads) [adap]\n",
    );
    out.push_str("  Alignment:\n");
    out.push_str(&format!(
        "    -A INT           matching score [{}]\n",
        opt.a
    ));
    out.push_str(&format!(
        "    -B INT           mismatching openalty [{}]\n",
        opt.b
    ));
    out.push_str(&format!(
        "    -O INT1[,INT2]   gap open penalty [{},{}]\n",
        opt.q, opt.q2
    ));
    out.push_str(&format!(
        "    -E INT1[,INT2]   gap extension penalty [{},{}]\n",
        opt.e, opt.e2
    ));
    out.push_str(&format!(
        "    -s INT           suppress alignment with DP score lower than INT*{{-A}} [{}]\n",
        opt.min_dp_max
    ));
    out.push_str("  Paired-end:\n");
    out.push_str("    -P               skip pairing and mate rescue\n");
    out.push_str(&format!(
        "    --rescue=INT     mate rescue for up to INT candidates; 0 to skip rescue [{}]\n",
        opt.max_rescue
    ));
    out.push_str("    -I INT[,INT[,INT[,INT]]]\n");
    out.push_str(
        "                     mean, stddev, max and min of isize distribution [inferred]\n",
    );
    out.push_str("  Input/Output:\n");
    out.push_str("    -o FILE          output file name [stdout]\n");
    out.push_str("    -u               don't output unmapped reads\n");
    out.push_str("    --outn=NUM       output up to {NUM,-N} secondary alignments [0]\n");
    out.push_str(&format!(
        "    --outs=FLOAT     output a secondary hit if score at least FLOAT*bestScore [{}]\n",
        opt.out_s
    ));
    out.push_str(&format!(
        "    --xa=NUM         if <=NUM hits with score >{}% of the best hit, output them to XA [{}]\n",
        opt.out_s * 100.0,
        opt.xa_max
    ));
    out.push_str("    -y               copy FASTA/Q comments to output\n");
    out.push_str("    -Y               use soft clipping for supplementary alignments\n");
    out.push_str(
        "    -H STR           if STR starts with @, insert to header; or insert lines in file STR []\n",
    );
    out.push_str(
        "    -5               take the alignment with the smallest query position as primary\n",
    );
    out.push_str(
        "    -K NUM1[,NUM2]   process NUM1-NUM2 bp of query sequences in a batch [100m,1g]\n",
    );
    out.push_str(
        "    --mmap[=lite]    load the index via memory mapped files (slower mapping) []\n",
    );
    out.push_str("    --version        print version number\n");
    out.push_str("    --help           print this help message\n");
    (if to_stdout { 0 } else { 1 }, out)
}

/// Original C static function `yes_or_no` from `minibwa/map-main.c:338`.
pub fn yes_or_no(
    opt: &mut mb_opt_t,
    flag: u64,
    option_name: &str,
    arg: &str,
    yes_to_set: i32,
) -> Option<String> {
    if yes_to_set != 0 {
        if c_str_eq(arg, "yes") || c_str_eq(arg, "y") {
            opt.flag |= flag;
            None
        } else if c_str_eq(arg, "no") || c_str_eq(arg, "n") {
            opt.flag &= !flag;
            None
        } else {
            Some(format!(
                "[WARNING]\u{1b}[1;31m option '--{}' only accepts 'yes' or 'no'.\u{1b}[0m\n",
                option_name
            ))
        }
    } else if c_str_eq(arg, "yes") || c_str_eq(arg, "y") {
        opt.flag &= !flag;
        None
    } else if c_str_eq(arg, "no") || c_str_eq(arg, "n") {
        opt.flag |= flag;
        None
    } else {
        Some(format!(
            "[WARNING]\u{1b}[1;31m option '--{}' only accepts 'yes' or 'no'.\u{1b}[0m\n",
            option_name
        ))
    }
}

fn c_strtol_i32(s: &str) -> (i32, usize) {
    let (value, used) = kom_strtol(s);
    (value as i32, used)
}

fn c_atoi_i32(s: &str) -> i32 {
    c_strtol_i32(s).0
}

fn c_atof_f32(s: &str) -> f32 {
    kom_atof(s) as f32
}

/// Parses `-I avg[,std[,max[,min]]]` like C: a field is read only when the
/// character right after the previous number is a comma, so trailing text
/// after a number makes the remaining fields take their defaults. With the
/// `validateinput` feature, a value that C would only partly read is an error.
fn set_ins_size(opt: &mut mb_opt_t, arg: &str) -> Result<(), String> {
    let s = c_str(arg);
    let bytes = s.as_bytes();
    let (avg, mut q) = kom_strtod(s);
    let mut malformed = q == 0;
    opt.pe_avg = (avg + 0.499) as i32;
    let std = if bytes.get(q) == Some(&b',') {
        let (x, used) = kom_strtod(&s[q + 1..]);
        malformed |= used == 0;
        q += 1 + used;
        x
    } else {
        opt.pe_avg as f64 * 0.1
    };
    opt.pe_std = (std + 0.499) as i32;
    opt.pe_hi = if bytes.get(q) == Some(&b',') {
        let (x, used) = c_strtol_i32(&s[q + 1..]);
        malformed |= used == 0;
        q += 1 + used;
        x
    } else {
        opt.pe_avg.saturating_add(opt.pe_std.saturating_mul(4))
    };
    opt.pe_lo = if bytes.get(q) == Some(&b',') {
        let (x, used) = c_strtol_i32(&s[q + 1..]);
        malformed |= used == 0;
        q += 1 + used;
        x
    } else {
        opt.pe_avg.saturating_sub(opt.pe_std.saturating_mul(4))
    };
    malformed |= q != bytes.len();
    if cfg!(feature = "validateinput") && malformed {
        return Err(format!(
            "invalid -I value '{s}': expected avg[,std[,max[,min]]] numbers"
        ));
    }
    if opt.pe_lo < 1 {
        opt.pe_lo = 1;
    }
    // Upstream accepts std 0, which makes every pair score NaN and leaves no
    // proper pairs (UPSTREAM_BUGS.md A5). Floor it after parsing.
    if opt.pe_std < 1 {
        opt.pe_std = 1;
    }
    opt.flag |= MB_F_PE_PREDEF;
    Ok(())
}

/// Original C global function `main_map` from `minibwa/map-main.c:351`.
///
/// Arguments are raw bytes (`String`, `&str` and `Vec<u8>` all work), so file
/// names and `-R`/`-H` values need not be valid UTF-8. Returns the status and
/// either the mapping output (when writing to stdout) or the message text, as
/// raw bytes.
pub fn main_map<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
    main_map_impl(&args_to_bytes(argv), None, &Diag::process())
}

fn main_map_impl(
    argv: &[Vec<u8>],
    output_writer: Option<&mut dyn Write>,
    diag: &Diag,
) -> (i32, Vec<u8>) {
    let opt_str = "x:o:k:c:m:p:A:B:U:b:O:E:t:K:N:PyYR:H:aul:w:W:g:5s:fI:";
    let long_options = [
        ko_longopt_t {
            name: Some("kalloc".into()),
            has_arg: 0,
            val: 301,
        },
        ko_longopt_t {
            name: Some("outn".into()),
            has_arg: 1,
            val: 302,
        },
        ko_longopt_t {
            name: Some("rescue".into()),
            has_arg: 1,
            val: 304,
        },
        ko_longopt_t {
            name: Some("eqx".into()),
            has_arg: 0,
            val: 305,
        },
        ko_longopt_t {
            name: Some("pe".into()),
            has_arg: 1,
            val: 306,
        },
        ko_longopt_t {
            name: Some("long".into()),
            has_arg: 2,
            val: 307,
        },
        ko_longopt_t {
            name: Some("adap".into()),
            has_arg: 1,
            val: 308,
        },
        ko_longopt_t {
            name: Some("chain-only".into()),
            has_arg: 0,
            val: 309,
        },
        ko_longopt_t {
            name: Some("meth".into()),
            has_arg: 0,
            val: 310,
        },
        ko_longopt_t {
            name: Some("hic".into()),
            has_arg: 0,
            val: 311,
        },
        ko_longopt_t {
            name: Some("xa".into()),
            has_arg: 1,
            val: 312,
        },
        ko_longopt_t {
            name: Some("mmap".into()),
            has_arg: 2,
            val: 313,
        },
        ko_longopt_t {
            name: Some("xa-ratio".into()),
            has_arg: 1,
            val: 314,
        },
        ko_longopt_t {
            name: Some("outs".into()),
            has_arg: 1,
            val: 315,
        },
        ko_longopt_t {
            name: Some("dbg-aln-seq".into()),
            has_arg: 0,
            val: 601,
        },
        ko_longopt_t {
            name: Some("dbg-anchor".into()),
            has_arg: 0,
            val: 602,
        },
        ko_longopt_t {
            name: Some("dbg-seed".into()),
            has_arg: 0,
            val: 603,
        },
        ko_longopt_t {
            name: Some("dbg-qname".into()),
            has_arg: 0,
            val: 604,
        },
        ko_longopt_t {
            name: Some("dbg-aln-pe".into()),
            has_arg: 0,
            val: 605,
        },
        ko_longopt_t {
            name: Some("dbg-an-pos".into()),
            has_arg: 0,
            val: 606,
        },
        ko_longopt_t {
            name: Some("version".into()),
            has_arg: 0,
            val: 901,
        },
        ko_longopt_t {
            name: Some("help".into()),
            has_arg: 0,
            val: 902,
        },
    ];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut mo = mb_opt_t::default();
    mb_opt_init(&mut mo);
    let mut o = ketopt_t::<Vec<u8>>::init();
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, opt_str, Some(&long_options));
        if c < 0 {
            break;
        }
        if c == 'x' as i32 {
            let preset_bytes = o.arg.as_deref().unwrap_or_default();
            let preset = String::from_utf8_lossy(preset_bytes);
            if mb_opt_preset(&mut mo, &preset) < 0 {
                return (
                    1,
                    [
                        &b"[ERROR] unknown preset '"[..],
                        c_bytes(preset_bytes),
                        b"'\n",
                    ]
                    .concat(),
                );
            }
        } else if c == ':' as i32 {
            return (1, b"[ERROR] missing option argument\n".to_vec());
        } else if c == '?' as i32 {
            let i = o.erri as usize;
            return (
                1,
                [
                    &b"[ERROR] unknown option in \""[..],
                    args.get(i).map(|s| c_bytes(s)).unwrap_or_default(),
                    b"\"\n",
                ]
                .concat(),
            );
        }
    }
    let mut fn_out: Option<Vec<u8>> = None;
    let mut rg_line: Option<Vec<u8>> = None;
    let mut hdr_ins = Vec::new();
    let mut use_mmap = 0;
    let mut mmap_preload = 1;
    o = ketopt_t::init();
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, opt_str, Some(&long_options));
        if c < 0 {
            break;
        }
        let arg_bytes = o.arg.as_deref().unwrap_or_default();
        let arg_text = String::from_utf8_lossy(arg_bytes);
        let arg: &str = &arg_text;
        if c == 'k' as i32 {
            mo.min_len = c_atoi_i32(arg);
        } else if c == 'c' as i32 {
            mo.max_occ = kom_parse_num(arg).0 as i32;
        } else if c == 'p' as i32 {
            mo.pri_ratio = c_atof_f32(arg);
        } else if c == 'm' as i32 {
            mo.min_chain_score = c_atoi_i32(arg);
        } else if c == 'N' as i32 {
            mo.best_n = c_atoi_i32(arg);
        } else if c == 'A' as i32 {
            mo.a = c_atoi_i32(arg);
        } else if c == 'B' as i32 {
            mo.b = c_atoi_i32(arg);
        } else if c == 'U' as i32 {
            mo.pen_unpair = c_atoi_i32(arg);
        } else if c == 'l' as i32 {
            mo.max_sr_len = kom_parse_num(arg).0 as i32;
        } else if c == 'g' as i32 {
            mo.max_gap = kom_parse_num(arg).0 as i32;
        } else if c == 'w' as i32 {
            mo.bw = kom_parse_num(arg).0 as i32;
        } else if c == 'W' as i32 {
            mo.bw_long = kom_parse_num(arg).0 as i32;
        } else if c == 'a' as i32 {
            mo.flag &= !MB_F_PAF;
        } else if c == 'f' as i32 {
            mo.flag |= MB_F_PAF;
        } else if c == 'u' as i32 {
            mo.flag |= MB_F_NO_UNMAP;
        } else if c == 'y' as i32 {
            mo.flag |= MB_F_COPY_COMMENT;
        } else if c == 'Y' as i32 {
            mo.flag |= MB_F_SUPP_SOFT;
        } else if c == '5' as i32 {
            mo.flag |= MB_F_PRIMARY5;
        } else if c == 'P' as i32 {
            mo.flag |= MB_F_NO_PAIRING;
        } else if c == 's' as i32 {
            mo.min_dp_max = c_atoi_i32(arg);
        } else if c == 'o' as i32 {
            fn_out = Some(arg_bytes.to_vec());
        } else if c == 't' as i32 {
            mo.n_thread = c_atoi_i32(arg);
        } else if c == 'R' as i32 {
            rg_line = Some(arg_bytes.to_vec());
        } else if c == 'H' as i32 {
            hdr_ins = match try_mb_insert_hdr(arg_bytes) {
                Ok(hdr) => hdr,
                Err(error) => {
                    return (
                        1,
                        format!(
                            "ERROR: failed to read header file '{}': {error}\n",
                            String::from_utf8_lossy(c_bytes(arg_bytes))
                        )
                        .into_bytes(),
                    )
                }
            };
        } else if c == 'I' as i32 {
            if let Err(error) = set_ins_size(&mut mo, arg) {
                return (1, format!("ERROR: {error}\n").into_bytes());
            }
        } else if c == 'K' as i32 {
            let (x, used) = kom_parse_num(arg);
            mo.mb_size = x;
            mo.max_mb_size = x;
            if arg.as_bytes().get(used) == Some(&b',') {
                mo.max_mb_size = kom_parse_num(&arg[used + 1..]).0;
            }
            if mo.max_mb_size < mo.mb_size {
                mo.max_mb_size = mo.mb_size;
            }
        } else if c == 'O' as i32 {
            let (q, used) = c_strtol_i32(arg);
            mo.q = q;
            mo.q2 = q;
            if arg.as_bytes().get(used) == Some(&b',') {
                mo.q2 = c_strtol_i32(&arg[used + 1..]).0;
            }
        } else if c == 'E' as i32 {
            let (e, used) = c_strtol_i32(arg);
            mo.e = e;
            mo.e2 = e;
            if arg.as_bytes().get(used) == Some(&b',') {
                mo.e2 = c_strtol_i32(&arg[used + 1..]).0;
            }
        } else if c == 'b' as i32 {
            mo.flag &= !(MB_F_WRITE_CS | MB_F_WRITE_DS | MB_F_WRITE_MD);
            if c_str_eq(arg, "cs") {
                mo.flag |= MB_F_WRITE_CS;
            } else if c_str_eq(arg, "ds") {
                mo.flag |= MB_F_WRITE_DS;
            } else if c_str_eq(arg, "MD") || c_str_eq(arg, "md") {
                mo.flag |= MB_F_WRITE_MD;
            } else {
                mo.flag |= MB_F_WRITE_CS;
                diagln!(
                    diag,
                    LEVEL_WARNING,
                    "[WARNING]\u{1b}[1;31m -b only takes 'cs', 'ds' or 'MD'. Invalid values are assumed to be 'cs'.\u{1b}[0m"
                );
            }
        } else if c == 301 {
            if o.arg.is_none() {
                return (1, "ERROR: --kalloc requires 'yes' or 'no'\n".into());
            }
            if let Some(warning) = yes_or_no(&mut mo, MB_F_NO_KALLOC, "kalloc", arg, 0) {
                diag.emit(LEVEL_ALWAYS, format_args!("{warning}"));
            }
        } else if c == 302 {
            mo.out_n = kom_parse_num(arg).0 as i32;
        } else if c == 304 {
            mo.max_rescue = c_atoi_i32(arg);
        } else if c == 305 {
            mo.flag |= MB_F_EQX;
        } else if c == 306 {
            if let Some(warning) = yes_or_no(&mut mo, MB_F_PE, "pe", arg, 1) {
                diag.emit(LEVEL_ALWAYS, format_args!("{warning}"));
            }
        } else if c == 307 {
            if o.arg.is_none() {
                mo.flag |= MB_F_LONG;
            } else if let Some(warning) = yes_or_no(&mut mo, MB_F_LONG, "long", arg, 1) {
                diag.emit(LEVEL_ALWAYS, format_args!("{warning}"));
            }
        } else if c == 308 {
            if let Some(warning) = yes_or_no(&mut mo, MB_F_ADAP, "adap", arg, 1) {
                diag.emit(LEVEL_ALWAYS, format_args!("{warning}"));
            }
        } else if c == 309 {
            mo.flag |= MB_F_NO_ALN;
        } else if c == 310 {
            mo.flag |= MB_F_METH;
        } else if c == 311 {
            mo.flag |= MB_F_PRIMARY5 | MB_F_NO_PAIRING;
        } else if c == 312 {
            mo.xa_max = kom_parse_num(arg).0 as i32;
        } else if c == 313 {
            use_mmap = 1;
            if o.arg.is_some() && c_str_eq(arg, "lite") {
                mmap_preload = 0;
            }
        } else if c == 314 || c == 315 {
            mo.out_s = c_atof_f32(arg);
        } else if c == 601 {
            KOM_DBG_FLAG.fetch_or(MB_DBG_ALN_SEQ, Ordering::Relaxed);
        } else if c == 602 {
            KOM_DBG_FLAG.fetch_or(MB_DBG_ANCHOR, Ordering::Relaxed);
        } else if c == 603 {
            KOM_DBG_FLAG.fetch_or(MB_DBG_SEED, Ordering::Relaxed);
        } else if c == 604 {
            KOM_DBG_FLAG.fetch_or(MB_DBG_QNAME, Ordering::Relaxed);
        } else if c == 605 {
            KOM_DBG_FLAG.fetch_or(MB_DBG_ALN_PE, Ordering::Relaxed);
        } else if c == 606 {
            KOM_DBG_FLAG.fetch_or(MB_DBG_AN_POS, Ordering::Relaxed);
        } else if c == 901 {
            return (0, format!("{MB_VERSION}\n").into_bytes());
        } else if c == 902 {
            let (ret, text) = usage(true, &mo);
            return (ret, text.into_bytes());
        } else if c == ':' as i32 || c == '?' as i32 {
            return (1, Vec::new());
        }
    }
    if (mo.flag & MB_F_NO_ALN) != 0 {
        mo.flag |= MB_F_NO_PAIRING | MB_F_PAF;
    }
    if argc - o.ind < 2 {
        let (ret, text) = usage(false, &mo);
        return (ret, text.into_bytes());
    }
    let is_meth = ((mo.flag & MB_F_METH) != 0) as i32;
    let idx = if use_mmap != 0 {
        mb_idx_load_mmap(&c_bytes_path(&args[o.ind as usize]), is_meth, mmap_preload)
    } else {
        mb_idx_load(&c_bytes_path(&args[o.ind as usize]), is_meth)
    };
    let Some(idx) = idx else {
        return (
            1,
            [
                &b"ERROR: failed to load index '"[..],
                c_bytes(&args[o.ind as usize]),
                b"'\n",
            ]
            .concat(),
        );
    };
    diagln!(
        diag,
        LEVEL_MESSAGE,
        "[M::main_map::{:.3}*{:.2}] index loaded",
        kom_realtime(),
        kom_percent_cpu()
    );
    let inputs = args[o.ind as usize + 1..]
        .iter()
        .map(Vec::as_slice)
        .collect::<Vec<_>>();
    let (hdr_text, read_group) = if (mo.flag & MB_F_PAF) == 0 {
        let mut hdr = kstring_t::default();
        let argv_refs = args.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let read_group = match mb_fmt_sam_hdr_with_rg(
            &mut hdr,
            Some(&idx.l2b),
            rg_line.as_deref(),
            Some(MB_VERSION),
            &argv_refs,
        ) {
            Ok(read_group) => read_group,
            Err(error) => {
                diagln!(diag, LEVEL_ERROR, "{error}");
                return (1, Vec::new());
            }
        };
        if !hdr_ins.is_empty() {
            hdr.s.truncate(hdr.l);
            hdr.s.extend_from_slice(&hdr_ins);
            hdr.l = hdr.s.len();
            hdr.m = hdr.s.len();
        }
        (Some(hdr.s[..hdr.l].to_vec()), read_group)
    } else {
        (None, None)
    };
    let writes_to_stdout = fn_out.as_deref().is_none_or(|name| c_bytes(name) == b"-");
    let (status, body) = map_file(
        &mo,
        &idx,
        inputs.len() as i32,
        &inputs,
        fn_out.as_deref(),
        MappingHeader {
            text: hdr_text.as_deref(),
            read_group: read_group.as_deref(),
        },
        output_writer,
        diag,
    );
    // Upstream ignores mb_map_file's status, so an unopenable read or output
    // file exits 0 (UPSTREAM_BUGS.md B5). Errors already reported through
    // `diag` come back with an empty body.
    if status < 0 {
        return (1, body);
    }
    (0, if writes_to_stdout { body } else { Vec::new() })
}

pub fn usage_mem(to_stdout: bool, opt: &mb_opt_t) -> (i32, String) {
    let mut out = String::new();
    out.push_str("Usage: minibwa mem [options] <in.idx> <in.fastq>\n");
    out.push_str("Options:\n");
    out.push_str("  Algorithm:\n");
    out.push_str(&format!(
        "    -t INT         number of threads [{}]\n",
        opt.n_thread
    ));
    out.push_str(&format!(
        "    -k INT         minimum seed length [{}]\n",
        opt.min_len
    ));
    out.push_str(&format!("    -w NUM         bandwidth [{}]\n", opt.bw));
    out.push_str("    *r FLOAT       inside seed ratio []\n");
    out.push_str("    *y INT         seed occurrence for the 3rd round seeding []\n");
    out.push_str(&format!(
        "    -c NUM         max seed occurrences [{}]\n",
        opt.max_occ
    ));
    out.push_str(&format!(
        "    -D FLOAT       mask level [{}]\n",
        opt.mask_level
    ));
    out.push_str(&format!(
        "    -W INT         min chaining score [{}]\n",
        opt.min_chain_score
    ));
    out.push_str(&format!(
        "    -m INT         mate rescue for up to INT candidates; 0 to skip rescue [{}]\n",
        opt.max_rescue
    ));
    out.push_str("    -S             skip mate rescue\n");
    out.push_str("    -P             skip pairing\n");
    out.push_str("  Scoring:\n");
    out.push_str("    *A INT         matching score []\n");
    out.push_str("    *B INT         mismatching penalty []\n");
    out.push_str("    *O INT         gap open penalty []\n");
    out.push_str("    *E INT         gap extension penalty []\n");
    out.push_str("    *L INT         end bonus []\n");
    out.push_str("    *U INT         penalty for an unpaired read pair []\n");
    out.push_str("    *d INT         off-diagonal X-dropoff []\n");
    out.push_str("    *x STR         preset []\n");
    out.push_str("  Input/output:\n");
    out.push_str("    *p             smart pairing\n");
    out.push_str(
        "    -R STR         SAM read group line in a format like '@RG\\tID:foo\\tSM:bar' []\n",
    );
    out.push_str(
        "    -H STR         if STR starts with @, insert to header; or insert lines in file STR []\n",
    );
    out.push_str("    -o FILE        output file name [stdout]\n");
    out.push_str("    *j             treat ALT contigs as part of the primary assembly\n");
    out.push_str(
        "    -5             take the alignment with the smallest query position as primary\n",
    );
    out.push_str("    *q             don't modify mapQ of supplementary alignments\n");
    out.push_str("    *K NUM         batch size []\n");
    out.push_str(
        "    -v INT         verbose level: 1=error, 2=warning, 3=message, 4+=debugging [3]\n",
    );
    out.push_str(&format!(
        "    -T INT         suppress alignment with DP score lower than INT*{{-A}} [{}]\n",
        opt.min_dp_max
    ));
    out.push_str(&format!(
        "    -h INT         max secondary alignments at the XA tag [{}]\n",
        opt.xa_max
    ));
    out.push_str(&format!(
        "    -z FLOAT       skip XA if score < FLOAT*bestScore [{}]\n",
        opt.out_s
    ));
    out.push_str("    -a             output all alignments\n");
    out.push_str("    -C             copy FASTA/Q comments to output\n");
    out.push_str("    *V             output the reference FASTA header in the XR tag\n");
    out.push_str("    -Y             use soft clipping for supplementary alignments\n");
    out.push_str("    *M             mark shorter split hits as secondary\n");
    out.push_str("    -I INT[,INT[,INT[,INT]]]\n");
    out.push_str("                   mean, stddev, max and min of isize distribution [inferred]\n");
    out.push_str("    *u             output XB instead of XA\n");
    out.push_str("Notes:\n");
    out.push_str("  - \"minibwa mem\" aims to match the \"bwa mem\" command-line interface\n");
    out.push_str("  - '*' options are ignored as they are missing or incompatible with minibwa\n");
    out.push_str("  - minibwa and bwa-mem may output different alignments\n");
    (if to_stdout { 0 } else { 1 }, out)
}

/// `mem`, with arguments and output as raw bytes like [`main_map`].
pub fn main_mem<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
    main_mem_impl(&args_to_bytes(argv), None, &Diag::process())
}

fn main_mem_impl(
    argv: &[Vec<u8>],
    output_writer: Option<&mut dyn Write>,
    diag: &Diag,
) -> (i32, Vec<u8>) {
    let opt_str = "t:k:w:d:r:y:c:D:W:m:SPA:B:O:E:L:U:x:pR:H:o:j5qK:v:T:h:z:aCVYMuI:";
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut mo = mb_opt_t::default();
    mb_opt_init(&mut mo);
    mo.flag |= MB_F_WRITE_MD;
    let mut fn_out: Option<Vec<u8>> = None;
    let mut rg_line: Option<Vec<u8>> = None;
    let mut hdr_ins = Vec::new();
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, opt_str, None);
        if c < 0 {
            break;
        }
        let arg_bytes = o.arg.as_deref().unwrap_or_default();
        let arg_text = String::from_utf8_lossy(arg_bytes);
        let arg: &str = &arg_text;
        if c == 't' as i32 {
            mo.n_thread = c_atoi_i32(arg);
        } else if c == 'k' as i32 {
            mo.min_len = c_atoi_i32(arg);
        } else if c == 'w' as i32 {
            mo.bw = kom_parse_num(arg).0 as i32;
        } else if c == 'r' as i32 || c == 'y' as i32 {
        } else if c == 'W' as i32 {
            mo.min_chain_score = c_atoi_i32(arg);
        } else if c == 'c' as i32 {
            mo.max_occ = kom_parse_num(arg).0 as i32;
        } else if c == 'D' as i32 {
            mo.mask_level = c_atof_f32(arg);
        } else if c == 'm' as i32 {
            mo.max_rescue = c_atoi_i32(arg);
        } else if c == 'S' as i32 {
            mo.max_rescue = 0;
        } else if c == 'P' as i32 {
            mo.flag |= MB_F_NO_PAIRING;
        } else if matches!(
            c as u8 as char,
            'A' | 'B' | 'O' | 'E' | 'L' | 'U' | 'd' | 'x' | 'p' | 'j' | 'q' | 'K' | 'V' | 'M' | 'u'
        ) {
        } else if c == 'a' as i32 {
            mo.out_n = 1_000_000;
        } else if c == 'h' as i32 {
            mo.xa_max = c_atoi_i32(arg);
        } else if c == 'z' as i32 {
            mo.out_s = c_atof_f32(arg);
        } else if c == 'R' as i32 {
            rg_line = Some(arg_bytes.to_vec());
        } else if c == 'H' as i32 {
            hdr_ins = match try_mb_insert_hdr(arg_bytes) {
                Ok(hdr) => hdr,
                Err(error) => {
                    return (
                        1,
                        format!(
                            "ERROR: failed to read header file '{}': {error}\n",
                            String::from_utf8_lossy(c_bytes(arg_bytes))
                        )
                        .into_bytes(),
                    )
                }
            };
        } else if c == 'o' as i32 {
            fn_out = Some(arg_bytes.to_vec());
        } else if c == '5' as i32 {
            mo.flag |= MB_F_PRIMARY5;
        } else if c == 'v' as i32 {
            diag.set_verbose(kom_atoi(arg));
        } else if c == 'T' as i32 {
            mo.min_dp_max = c_atoi_i32(arg);
        } else if c == 'C' as i32 {
            mo.flag |= MB_F_COPY_COMMENT;
        } else if c == 'Y' as i32 {
            mo.flag |= MB_F_SUPP_SOFT;
        } else if c == 'I' as i32 {
            if let Err(error) = set_ins_size(&mut mo, arg) {
                return (1, format!("ERROR: {error}\n").into_bytes());
            }
        } else if c == ':' as i32 || c == '?' as i32 {
            // C ignores these and continues; say so instead of staying silent.
            let opt_name = if o.opt == 0 {
                // A long option: report the argument as given.
                args.get(o.erri as usize).map_or_else(String::new, |arg| {
                    String::from_utf8_lossy(c_bytes(arg)).into_owned()
                })
            } else {
                format!("-{}", char::from(o.opt as u8))
            };
            if c == ':' as i32 {
                diagln!(
                    diag,
                    LEVEL_WARNING,
                    "[W::main_mem] option '{opt_name}' requires an argument; ignored"
                );
            } else {
                diagln!(
                    diag,
                    LEVEL_WARNING,
                    "[W::main_mem] unknown option '{opt_name}' ignored"
                );
            }
        }
    }
    if argc - o.ind < 2 {
        let (ret, text) = usage_mem(false, &mo);
        return (ret, text.into_bytes());
    }

    let Some(idx) = mb_idx_load(
        &c_bytes_path(&args[o.ind as usize]),
        ((mo.flag & MB_F_METH) != 0) as i32,
    ) else {
        return (
            1,
            [
                &b"ERROR: failed to load index '"[..],
                c_bytes(&args[o.ind as usize]),
                b"'\n",
            ]
            .concat(),
        );
    };
    diagln!(
        diag,
        LEVEL_MESSAGE,
        "[M::main_mem::{:.3}*{:.2}] index loaded",
        kom_realtime(),
        kom_percent_cpu()
    );
    let mut hdr = kstring_t::default();
    let argv_refs = args.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let read_group = match mb_fmt_sam_hdr_with_rg(
        &mut hdr,
        Some(&idx.l2b),
        rg_line.as_deref(),
        Some(MB_VERSION),
        &argv_refs,
    ) {
        Ok(read_group) => read_group,
        Err(error) => {
            diagln!(diag, LEVEL_ERROR, "{error}");
            return (1, Vec::new());
        }
    };
    if !hdr_ins.is_empty() {
        hdr.s.truncate(hdr.l);
        hdr.s.extend_from_slice(&hdr_ins);
        hdr.l = hdr.s.len();
        hdr.m = hdr.s.len();
    }
    let inputs = args[o.ind as usize + 1..]
        .iter()
        .map(Vec::as_slice)
        .collect::<Vec<_>>();
    let hdr_text = hdr.s[..hdr.l].to_vec();
    let writes_to_stdout = fn_out.as_deref().is_none_or(|name| c_bytes(name) == b"-");
    let (status, body) = map_file(
        &mo,
        &idx,
        inputs.len() as i32,
        &inputs,
        fn_out.as_deref(),
        MappingHeader {
            text: Some(&hdr_text[..]),
            read_group: read_group.as_deref(),
        },
        output_writer,
        diag,
    );
    // Upstream ignores mb_map_file's status, so an unopenable read or output
    // file exits 0 (UPSTREAM_BUGS.md B5). Errors already reported through
    // `diag` come back with an empty body.
    if status < 0 {
        return (1, body);
    }
    (0, if writes_to_stdout { body } else { Vec::new() })
}

/// [`main_map`] writing the mapping output to `output_writer`. Returns the
/// status and any remaining stdout or stderr text.
pub fn main_map_write<A: AsRef<[u8]>>(argv: &[A], output_writer: &mut dyn Write) -> (i32, Vec<u8>) {
    main_map_impl(&args_to_bytes(argv), Some(output_writer), &Diag::process())
}

/// [`main_mem`] writing the mapping output to `output_writer`.
pub fn main_mem_write<A: AsRef<[u8]>>(argv: &[A], output_writer: &mut dyn Write) -> (i32, Vec<u8>) {
    main_mem_impl(&args_to_bytes(argv), Some(output_writer), &Diag::process())
}

/// `map` with diagnostics written through `diag`.
pub(crate) fn main_map_write_diag(
    argv: &[Vec<u8>],
    output_writer: &mut dyn Write,
    diag: &Diag,
) -> (i32, Vec<u8>) {
    main_map_impl(argv, Some(output_writer), diag)
}

/// `mem` with diagnostics written through `diag`. `-v` sets its verbosity.
pub(crate) fn main_mem_write_diag(
    argv: &[Vec<u8>],
    output_writer: &mut dyn Write,
    diag: &Diag,
) -> (i32, Vec<u8>) {
    main_mem_impl(argv, Some(output_writer), diag)
}

#[cfg(test)]
mod tests {
    /// Test output that is expected to be UTF-8, as text.
    fn text((status, out): (i32, Vec<u8>)) -> (i32, String) {
        (status, String::from_utf8(out).expect("UTF-8 output"))
    }

    use super::*;
    use crate::map_algo::mb_idx_load;
    use crate::options::{mb_opt_init, MB_F_NO_ALN};

    #[test]
    fn in_memory_batches_match_file_mapping_for_paired_reads() {
        let paths = [
            "minibwa/test/chrM-read_1.fa.gz",
            "minibwa/test/chrM-read_2.fa.gz",
        ];
        let idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.n_thread = 2;
        opt.mb_size = 100_000;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();

        let mut expected = Vec::new();
        try_mb_map_file_write(&opt, &idx, &paths, &mut expected, None, Some(&pool)).unwrap();
        let path_bytes = paths.iter().map(|path| path.as_bytes()).collect::<Vec<_>>();
        let mut reads = open_bseqs(&path_bytes).unwrap();
        let mut actual = Vec::new();
        try_mb_map_batches_write(
            &opt,
            &idx,
            || try_mb_bseq_read_frag(&mut reads, opt.mb_size, 1, 0),
            &mut actual,
            None,
            Some(&pool),
            true,
        )
        .unwrap();
        assert!(!expected.is_empty());
        assert_eq!(actual, expected);
    }

    #[test]
    fn in_memory_batches_reject_inconsistent_read_lengths() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let error = try_mb_map_batches_write(
            &opt,
            &idx,
            || {
                Ok(vec![mb_bseq1_t {
                    l_seq: 10,
                    seq: b"AC"[..].into(),
                    ..Default::default()
                }])
            },
            &mut Vec::new(),
            None,
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn streaming_map_can_run_inside_the_supplied_pool() {
        let (send, receive) = mpsc::channel();
        let caller = std::thread::spawn(move || {
            let idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
            let mut opt = mb_opt_t::default();
            mb_opt_init(&mut opt);
            opt.n_thread = 4;
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap();
            let result = pool.install(|| {
                let mut output = Vec::new();
                try_mb_map_file_write(
                    &opt,
                    &idx,
                    &["minibwa/test/chrM-read_1.fa.gz"],
                    &mut output,
                    None,
                    Some(&pool),
                )?;
                Ok::<_, io::Error>(output)
            });
            send.send(result).unwrap();
        });
        let output = receive
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("mapping inside the supplied Rayon pool did not return")
            .unwrap();
        caller.join().unwrap();
        assert!(output.starts_with(b"A00744:46:HV3C3DSXX:2:2452:16161:4210\t"));
    }

    #[test]
    fn sam_read_groups_are_scoped_to_each_mapping_call() {
        struct PausedWriter {
            output: Vec<u8>,
            header_ready: mpsc::Sender<()>,
            resume: Option<mpsc::Receiver<()>>,
        }

        impl Write for PausedWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.output.extend_from_slice(bytes);
                if let Some(resume) = self.resume.take() {
                    self.header_ready.send(()).unwrap();
                    resume.recv().unwrap();
                }
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        fn args(group: Option<&str>) -> Vec<String> {
            let mut args = vec!["map", "-t1"];
            if let Some(group) = group {
                args.extend(["-R", group]);
            }
            args.extend(["minibwa/chrM-human", "minibwa/test/chrM-read_1.fa.gz"]);
            args.into_iter().map(str::to_owned).collect()
        }

        std::thread::scope(|scope| {
            let (header_ready, ready) = mpsc::channel();
            let (resume, wait) = mpsc::channel();
            let first = scope.spawn(move || {
                let mut writer = PausedWriter {
                    output: Vec::new(),
                    header_ready,
                    resume: Some(wait),
                };
                let (status, error) =
                    text(main_map_write(&args(Some("@RG\\tID:first")), &mut writer));
                assert_eq!(status, 0, "{error}");
                String::from_utf8(writer.output).unwrap()
            });
            ready.recv().unwrap();
            let (status, second) = text(main_map(&args(Some("@RG\\tID:second"))));
            resume.send(()).unwrap();
            let first = first.join().unwrap();
            assert_eq!(status, 0);
            assert!(first.contains("\tRG:Z:first"));
            assert!(!first.contains("\tRG:Z:second"));
            assert!(second.contains("\tRG:Z:second"));
            assert!(!second.contains("\tRG:Z:first"));
        });

        let (status, out) = text(main_map(&args(None)));
        assert_eq!(status, 0);
        assert!(!out.lines().any(|line| line.starts_with("@RG\t")));
        assert!(!out.contains("\tRG:Z:"));
    }

    #[cfg(unix)]
    #[test]
    fn streaming_map_returns_writer_error_while_input_pipe_is_open() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt, time::Duration};

        struct FailedWriter(mpsc::Sender<()>);

        impl Write for FailedWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                self.0.send(()).unwrap();
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let fifo =
            std::env::temp_dir().join(format!("minibwa_rs_streaming_{}.fifo", std::process::id()));
        let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.n_thread = 2;
        opt.mb_size = 40;
        opt.max_mb_size = 40;
        opt.flag = (opt.flag & !MB_F_PE) | MB_F_NO_ALN;

        let (attempted, attempt) = mpsc::channel();
        let (finished, result) = mpsc::channel();
        let worker_fifo = fifo.clone();
        let worker = std::thread::spawn(move || {
            let mut writer = FailedWriter(attempted);
            let error = try_mb_map_file_write(
                &opt,
                &idx,
                &[worker_fifo.to_str().unwrap()],
                &mut writer,
                None,
                None,
            );
            finished.send(error).unwrap();
        });
        let mut input = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        input
            .write_all(b">first\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCATTTGGTATTTTCGTCTGGGGGGTATGCACGCGATAGCATTGCGAGACGCT\n>next\n")
            .unwrap();
        let write_attempt = attempt.recv_timeout(Duration::from_secs(10));
        let result_before_eof = result.recv_timeout(Duration::from_secs(2));
        drop(input);
        worker.join().unwrap();
        fs::remove_file(fifo).unwrap();
        write_attempt.unwrap();
        let error = result_before_eof.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn streaming_map_returns_parallel_writer_errors() {
        struct FailedWriter;

        impl Write for FailedWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "write failed"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let idx = mb_idx_load("minibwa/chrM-human", 0).unwrap();
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.n_thread = 2;
        opt.mb_size = 100;
        opt.max_mb_size = 100;
        opt.flag |= MB_F_NO_ALN;
        let reads = ["minibwa/test/chrM-read_1.fa.gz"];
        let error =
            try_mb_map_file_write(&opt, &idx, &reads, &mut FailedWriter, None, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "write failed");
    }

    #[test]
    fn map_writer_is_not_retained_after_unwinding() {
        struct PanickingWriter;

        impl Write for PanickingWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                panic!("test writer panicked");
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let args = [
            "map",
            "-t1",
            "minibwa/chrM-human",
            "minibwa/test/chrM-read_1.fa.gz",
        ]
        .map(String::from);
        let mut writer = PanickingWriter;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            main_map_write(&args, &mut writer);
        }));
        assert!(result.is_err());
        let (status, out) = text(main_map(&args));
        assert_eq!(status, 0);
        assert!(out.starts_with("@HD\t"));
    }

    #[test]
    fn insert_size_uses_upstream_rounding() {
        let mut opt = mb_opt_t::default();
        set_ins_size(&mut opt, "400.5,35.5").unwrap();
        assert_eq!(
            (opt.pe_avg, opt.pe_std, opt.pe_lo, opt.pe_hi),
            (400, 35, 260, 540)
        );
        set_ins_size(&mut opt, "405").unwrap();
        assert_eq!((opt.pe_avg, opt.pe_std), (405, 40));
    }

    #[test]
    fn insert_size_reads_a_field_only_after_a_comma() {
        let parse = |arg: &str| {
            let mut opt = mb_opt_t::default();
            set_ins_size(&mut opt, arg).map(|()| (opt.pe_avg, opt.pe_std, opt.pe_hi, opt.pe_lo))
        };
        assert_eq!(parse("300,30,600,100"), Ok((300, 30, 600, 100)));
        assert_eq!(parse("300,30"), Ok((300, 30, 420, 180)));
        if cfg!(feature = "validateinput") {
            for bad in [
                "300,30,600.5,100",
                "300x,50",
                "",
                "300,",
                "300,30,600,100,5",
                "a",
            ] {
                assert!(parse(bad).is_err(), "{bad}");
            }
        } else {
            // "600.5": strtol stops at '.', so min keeps its default like C.
            assert_eq!(parse("300,30,600.5,100"), Ok((300, 30, 600, 180)));
            // "300x": std is not read and defaults to 10% of the average.
            assert_eq!(parse("300x,50"), Ok((300, 30, 420, 180)));
            // std parses as 0 like C (window [300,300]); the floor then lifts it to 1.
            assert_eq!(parse("300,"), Ok((300, 1, 300, 300)));
            assert_eq!(parse("300,30,600,100,5"), Ok((300, 30, 600, 100)));
        }
    }

    #[test]
    fn usage_formats_map_defaults() {
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let (ret, out) = usage(true, &opt);
        assert_eq!(ret, 0);
        assert!(out.contains("Usage: minibwa map [options] <in.idx> <in.fastq>\n"));
        assert!(out.contains("    -f               output PAF (SAM by default)\n"));
        assert!(out.contains(&format!(
            "    -k INT           min seed length [{}]\n",
            opt.min_len
        )));
        assert!(
            out.contains("    --outn=NUM       output up to {NUM,-N} secondary alignments [0]\n")
        );
        assert!(out.contains(
            "    --outs=FLOAT     output a secondary hit if score at least FLOAT*bestScore [0.8]\n"
        ));
        assert!(out.contains("    --xa=NUM         if <=NUM hits with score >80% of the best hit, output them to XA [5]\n"));
        assert!(out.contains("    -P               skip pairing and mate rescue\n"));
        assert!(out.contains("    -I INT[,INT[,INT[,INT]]]\n"));
        assert!(out.contains(
            "    --mmap[=lite]    load the index via memory mapped files (slower mapping) []\n"
        ));
        assert!(out.contains("    --help           print this help message\n"));
    }

    #[test]
    fn main_map_accepts_xa_and_numeric_outn_options() {
        let args = vec![
            "map".to_string(),
            "--xa".to_string(),
            "1k".to_string(),
            "--outn".to_string(),
            "2k".to_string(),
            "--outs".to_string(),
            "0.7".to_string(),
            "--xa-ratio".to_string(),
            "0.6".to_string(),
            "-I".to_string(),
            "500,50,700,300".to_string(),
        ];
        let (ret, out) = text(main_map(&args));
        assert_eq!(ret, 1);
        assert!(out.starts_with("Usage: minibwa map [options] <in.idx> <in.fastq>\n"));
    }

    #[test]
    fn mb_map_file_string_path_handles_raw_comment_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_map_string_raw_comment_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let reads = dir.join("reads.fa");
        std::fs::write(
            &reads,
            b">raw cc:Z:\xff\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n",
        )
        .unwrap();

        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_COPY_COMMENT;
        let reads_s = reads.to_string_lossy().into_owned();

        let result = std::panic::catch_unwind(|| {
            mb_map_file(&opt, &idx, 1, &[reads_s.as_str()], None, None)
        });
        assert!(result.is_ok());
        let (ret, out) = result.unwrap();
        assert_eq!(ret, 0);
        // The comment byte that is not valid UTF-8 is returned unchanged.
        assert!(out.windows(6).any(|w| w == b"cc:Z:\xff"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn main_map_outputs_sam_by_default_and_paf_with_f() {
        let index = "minibwa/chrM-human".to_string();
        let reads = "minibwa/test/chrM-read_1.fa.gz".to_string();
        let base_args = vec![
            "map".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            index.clone(),
            reads.clone(),
        ];
        let (ret, sam) = text(main_map(&base_args));
        assert_eq!(ret, 0);
        assert!(sam.starts_with("@HD\tVN:1.6\tSO:unsorted\tGO:query\n"));

        let paf_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            index,
            reads,
        ];
        let (ret, paf) = text(main_map(&paf_args));
        assert_eq!(ret, 0);
        assert!(!paf.starts_with("@HD\t"));
        assert!(paf
            .lines()
            .next()
            .is_some_and(|line| line.split('\t').count() >= 12));
    }

    #[test]
    fn main_map_accepts_mmap_option() {
        let index = "minibwa/chrM-human".to_string();
        let reads = "minibwa/test/chrM-read_1.fa.gz".to_string();
        let base_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            index.clone(),
            reads.clone(),
        ];
        let mmap_args = vec![
            "map".to_string(),
            "--mmap".to_string(),
            "-f".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            index,
            reads,
        ];
        let (base_ret, base_out) = text(main_map(&base_args));
        let (mmap_ret, mmap_out) = text(main_map(&mmap_args));
        assert_eq!(base_ret, 0);
        assert_eq!(mmap_ret, 0);
        assert_eq!(mmap_out, base_out);
    }

    #[test]
    fn main_map_accepts_mmap_lite_option() {
        let index = "minibwa/chrM-human".to_string();
        let reads = "minibwa/test/chrM-read_1.fa.gz".to_string();
        let base_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            index.clone(),
            reads.clone(),
        ];
        let mmap_args = vec![
            "map".to_string(),
            "--mmap=lite".to_string(),
            "-f".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            index,
            reads,
        ];
        let (base_ret, base_out) = text(main_map(&base_args));
        let (mmap_ret, mmap_out) = text(main_map(&mmap_args));
        assert_eq!(base_ret, 0);
        assert_eq!(mmap_ret, 0);
        assert_eq!(mmap_out, base_out);
    }

    #[test]
    fn main_map_inserts_escaped_literal_header_line_with_h() {
        let args = vec![
            "map".to_string(),
            "-H".to_string(),
            "@CO\\tliteral\\\\header".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            "minibwa/chrM-human".to_string(),
            "minibwa/test/chrM-read_1.fa.gz".to_string(),
        ];
        let (ret, out) = text(main_map(&args));
        assert_eq!(ret, 0);
        assert!(out.contains("@PG\tID:minibwa\tPN:minibwa"));
        assert!(out.contains("@CO\tliteral\\header\n"));
    }

    #[test]
    fn main_map_output_file_gets_sam_header() {
        let dir = std::env::temp_dir().join(format!("minibwa-rs-map-sam-o-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let reads = dir.join("reads.fq");
        let out_path = dir.join("out.sam");
        std::fs::write(
            &reads,
            b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
        )
        .expect("write reads");
        let args = vec![
            "map".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            "-o".to_string(),
            out_path.to_string_lossy().into_owned(),
            "minibwa/chrM-human".to_string(),
            reads.to_string_lossy().into_owned(),
        ];
        let (ret, returned) = text(main_map(&args));
        assert_eq!(ret, 0);
        assert!(returned.is_empty());
        let written = std::fs::read_to_string(&out_path).expect("read output");
        assert!(written.starts_with("@HD\tVN:1.6\tSO:unsorted\tGO:query\n"));
        assert!(written.contains("\nr0\t"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn main_mem_outputs_sam_with_md_by_default_and_accepts_bwa_style_options() {
        let args = vec![
            "mem".to_string(),
            "-t".to_string(),
            "1".to_string(),
            "-k".to_string(),
            "19".to_string(),
            "-w".to_string(),
            "100".to_string(),
            "-r".to_string(),
            "1.5".to_string(),
            "-A".to_string(),
            "1".to_string(),
            "-B".to_string(),
            "4".to_string(),
            "-T".to_string(),
            "1".to_string(),
            "-h".to_string(),
            "3".to_string(),
            "-z".to_string(),
            "0.7".to_string(),
            "-H".to_string(),
            "@CO\\tmem-mode".to_string(),
            "minibwa/chrM-human".to_string(),
            "minibwa/test/chrM-read_1.fa.gz".to_string(),
        ];
        let (ret, out) = text(main_mem(&args));
        assert_eq!(ret, 0);
        assert!(out.starts_with("@HD\tVN:1.6\tSO:unsorted\tGO:query\n"));
        assert!(out.contains("@CO\tmem-mode\n"));
        assert!(out.contains("\tMD:Z:"));
    }

    #[test]
    fn mem_ignores_unknown_and_argument_missing_options_like_c() {
        let args = |extra: &[&str]| {
            let mut v = vec!["mem".to_string(), "-Z".to_string()];
            v.push("minibwa/chrM-human".to_string());
            v.push("minibwa/test/chrM-read_1.fa.gz".to_string());
            v.extend(extra.iter().map(|x| x.to_string()));
            v
        };
        let (ret, out) = text(main_mem(&args(&[])));
        assert_eq!(ret, 0);
        assert!(out.starts_with("@HD\t"));
        let (ret_missing, out_missing) = text(main_mem(&args(&["-k"])));
        assert_eq!(ret_missing, 0);
        let body = |sam: &str| {
            sam.lines()
                .filter(|line| !line.starts_with("@PG"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(body(&out_missing), body(&out));
    }

    #[test]
    fn usage_mem_formats_bwa_compatible_options() {
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        let (ret, out) = usage_mem(true, &opt);
        assert_eq!(ret, 0);
        assert!(out.starts_with("Usage: minibwa mem [options] <in.idx> <in.fastq>\n"));
        assert!(out.contains("    -h INT         max secondary alignments at the XA tag [5]\n"));
        assert!(out.contains("    -I INT[,INT[,INT[,INT]]]\n"));
        assert!(out.contains(
            "  - \"minibwa mem\" aims to match the \"bwa mem\" command-line interface\n"
        ));
    }

    #[test]
    fn insert_hdr_reads_valid_plain_and_gzip_header_file_lines() {
        let dir =
            std::env::temp_dir().join(format!("minibwa-rs-header-lines-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let plain = dir.join("headers.sam");
        std::fs::write(
            &plain,
            b"@CO\tplain\n@SQ\tkept\n@bad\nnot-header\n@RG no-tab\n",
        )
        .expect("write header file");
        assert_eq!(
            mb_insert_hdr(plain.to_string_lossy().as_bytes()),
            b"@CO\tplain\n@SQ\tkept\n"
        );

        let gzip = dir.join("headers.sam.gz");
        {
            let fp = fs::File::create(&gzip).expect("create gzip header file");
            let mut enc = flate2::write::GzEncoder::new(fp, flate2::Compression::default());
            enc.write_all(b"@CO\tgz\nignored\n")
                .expect("write gzip header");
            enc.finish().expect("finish gzip header");
        }
        assert_eq!(
            mb_insert_hdr(gzip.to_string_lossy().as_bytes()),
            b"@CO\tgz\n"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn insert_hdr_strips_one_carriage_return_and_keeps_raw_bytes() {
        let dir = std::env::temp_dir().join(format!("minibwa-rs-header-cr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let plain = dir.join("headers.sam");
        // Like ks_getuntil(KS_SEP_LINE): drop the newline, then at most one CR,
        // including on a last line without a newline.
        std::fs::write(&plain, b"@CO\tc\xe9x\r\r\n@CO\tbare\r\n@CO\tlast\r")
            .expect("write header file");
        assert_eq!(
            mb_insert_hdr(plain.to_string_lossy().as_bytes()),
            b"@CO\tc\xe9x\r\n@CO\tbare\n@CO\tlast\n"
        );
        let _ = std::fs::remove_dir_all(dir);

        // An inline header line is escaped and keeps its raw bytes.
        assert_eq!(mb_insert_hdr(b"@CO\\tx\xe9y"), b"@CO\tx\xe9y\n");
    }

    #[test]
    fn yes_or_no_sets_clears_and_reports_bad_values() {
        let mut opt = mb_opt_t::default();
        assert_eq!(
            yes_or_no(&mut opt, MB_F_NO_ALN, "chain-only", "yes", 1),
            None
        );
        assert_ne!(opt.flag & MB_F_NO_ALN, 0);
        assert_eq!(
            yes_or_no(&mut opt, MB_F_NO_ALN, "chain-only", "no", 1),
            None
        );
        assert_eq!(opt.flag & MB_F_NO_ALN, 0);
        assert_eq!(
            yes_or_no(&mut opt, MB_F_NO_ALN, "chain-only", "no", 0),
            None
        );
        assert_ne!(opt.flag & MB_F_NO_ALN, 0);
        assert!(yes_or_no(&mut opt, MB_F_NO_ALN, "chain-only", "maybe", 1)
            .unwrap()
            .contains("only accepts 'yes' or 'no'"));
    }

    #[test]
    fn option_string_values_stop_at_nul_like_strcmp() {
        let mut opt = mb_opt_t::default();
        assert_eq!(
            yes_or_no(&mut opt, MB_F_NO_ALN, "chain-only", "yes\0hidden", 1),
            None
        );
        assert_ne!(opt.flag & MB_F_NO_ALN, 0);
        assert_eq!(
            yes_or_no(&mut opt, MB_F_NO_ALN, "chain-only", "no\0hidden", 1),
            None
        );
        assert_eq!(opt.flag & MB_F_NO_ALN, 0);

        let (ret, out) = text(main_map(&["map", "-x", "bad\0hidden"]));
        assert_eq!(ret, 1);
        assert_eq!(out, "[ERROR] unknown preset 'bad'\n");

        let (ret, out) = text(main_map(&["map", "--definitely-not\0hidden"]));
        assert_eq!(ret, 1);
        assert_eq!(out, "[ERROR] unknown option in \"--definitely-not\"\n");
    }

    #[test]
    fn unknown_option_reports_the_original_argument() {
        for option in ["-fqP", "-fPq", "--m"] {
            let (ret, out) = text(main_map(&["map", "ref", option, "reads"]));
            assert_eq!(ret, 1);
            assert_eq!(out, format!("[ERROR] unknown option in \"{option}\"\n"));
        }
    }

    #[test]
    fn numeric_helpers_follow_libc_boundaries() {
        assert_eq!(c_strtol_i32("  -42xyz"), (-42, 5));
        assert_eq!(c_strtol_i32("0x10"), (0, 1));
        assert_eq!(c_strtol_i32("12\0hidden"), (12, 2));
        assert_eq!(c_atof_f32("0x1.8p2tail"), 6.0);
        assert!(c_atof_f32("inf").is_infinite());
        assert!(c_atof_f32("nan").is_nan());
        assert_eq!(c_atof_f32("0.25\0hidden"), 0.25);
    }

    #[test]
    fn map_file_maps_real_chrm_fastq_to_paf_text() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_NO_ALN | MB_F_PAF;
        opt.mb_size = 1000;
        opt.max_mb_size = 1000;
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_map_file_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let path = fq.to_string_lossy().into_owned();
        let (ret, out) = text(mb_map_file(&opt, &idx, 1, &[path.as_str()], None, None));
        assert_eq!(ret, 0);
        assert!(out.contains("r0\t"));
        assert!(out.contains("\tchrM\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn map_file_input_path_stops_at_embedded_nul_like_c() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_NO_ALN | MB_F_PAF;
        opt.mb_size = 1000;
        opt.max_mb_size = 1000;
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_map_file_nul_path_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let path = fq.to_string_lossy().into_owned() + "\0hidden";
        let (ret, out) = text(mb_map_file(&opt, &idx, 1, &[path.as_str()], None, None));
        assert_eq!(ret, 0);
        assert!(out.contains("r0\t"));
        assert!(out.contains("\tchrM\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn main_map_dash_o_dash_returns_stdout_like_c() {
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_main_map_dash_stdout_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let path = fq.to_string_lossy().into_owned();
        let base_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "--chain-only".to_string(),
            "minibwa/chrM-human".to_string(),
            path.clone(),
        ];
        let dash_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "--chain-only".to_string(),
            "-o".to_string(),
            "-".to_string(),
            "minibwa/chrM-human".to_string(),
            path,
        ];
        let (base_ret, base_out) = text(main_map(&base_args));
        let (dash_ret, dash_out) = text(main_map(&dash_args));
        assert_eq!(base_ret, 0);
        assert_eq!(dash_ret, 0);
        assert_eq!(dash_out, base_out);
        assert!(dash_out.contains("r0\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn pair_suffix_trim_stops_at_embedded_nul_like_strlen() {
        // C measures the names with strlen(): `ab/1\0zz` and `ab/2\0zz` are
        // trimmed to `ab`, even though the stored names end in `zz`.
        let mut fa = std::env::temp_dir();
        fa.push(format!(
            "minibwa_rs_pair_suffix_nul_{}_{}.fa",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        let seq = b"GATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT";
        let mut data = Vec::new();
        for name in [&b"ab/1\0zz"[..], &b"ab/2\0zz"[..]] {
            data.push(b'>');
            data.extend_from_slice(name);
            data.push(b'\n');
            data.extend_from_slice(seq);
            data.push(b'\n');
        }
        std::fs::write(&fa, &data).unwrap();
        let path = fa.to_string_lossy().into_owned();
        let args = vec!["map".to_string(), "minibwa/chrM-human".to_string(), path];
        let (ret, out) = main_map(&args);
        assert_eq!(ret, 0);
        let qnames: Vec<&[u8]> = out
            .split(|&c| c == b'\n')
            .filter(|l| !l.is_empty() && l[0] != b'@')
            .map(|l| l.split(|&c| c == b'\t').next().unwrap())
            .collect();
        assert_eq!(qnames, vec![&b"ab"[..], &b"ab"[..]]);
        let _ = std::fs::remove_file(fa);
    }

    #[test]
    fn map_and_mem_reject_values_that_crash_upstream() {
        // UPSTREAM_BUGS D3: C reads out of bounds for these; Rust exits 1.
        let index = "minibwa/chrM-human";
        let reads = "minibwa/test/chrM-read_1.fa.gz";
        for (opt, value, error) in [
            ("-t", "0", &b"thread count must be positive"[..]),
            ("-t", "-1", &b"thread count must be positive"[..]),
            ("-k", "0", &b"invalid minimum seed length"[..]),
            ("-k", "-3", &b"invalid minimum seed length"[..]),
        ] {
            let args = [opt, value, index, reads];
            for (cmd, (ret, out)) in [
                ("map", main_map(&[&["map"][..], &args].concat())),
                ("mem", main_mem(&[&["mem"][..], &args].concat())),
            ] {
                assert_eq!(ret, 1, "{cmd} {opt} {value}");
                assert!(
                    out.windows(error.len()).any(|w| w == error),
                    "{cmd} {opt} {value}: {}",
                    String::from_utf8_lossy(&out)
                );
            }
        }
        for (cmd, (ret, out)) in [
            ("map", main_map(&["map", "/nonexistent/idx", reads])),
            ("mem", main_mem(&["mem", "/nonexistent/idx", reads])),
        ] {
            assert_eq!(ret, 1, "{cmd}");
            assert_eq!(out, b"ERROR: failed to load index '/nonexistent/idx'\n");
        }
    }

    #[test]
    fn qname_debug_line_writes_raw_bytes_up_to_nul() {
        assert_eq!(qname_debug_line(b"r\xe9ad\0tail", 3), b"QP\tr\xe9ad\t3\n");
        assert_eq!(qname_debug_line(b"read", 0), b"QP\tread\t0\n");
    }

    #[test]
    fn main_map_dash_o_nul_suffix_returns_stdout_like_c() {
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_main_map_dash_nul_stdout_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let path = fq.to_string_lossy().into_owned();
        let base_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "--chain-only".to_string(),
            "minibwa/chrM-human".to_string(),
            path.clone(),
        ];
        let dash_args = vec![
            "map".to_string(),
            "-f".to_string(),
            "--chain-only".to_string(),
            "-o".to_string(),
            "-\0hidden".to_string(),
            "minibwa/chrM-human".to_string(),
            path,
        ];
        let (base_ret, base_out) = text(main_map(&base_args));
        let (dash_ret, dash_out) = text(main_map(&dash_args));
        assert_eq!(base_ret, 0);
        assert_eq!(dash_ret, 0);
        assert_eq!(dash_out, base_out);
        assert!(dash_out.contains("r0\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn main_map_write_dash_o_dash_uses_writer_like_stdout() {
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_main_map_write_dash_stdout_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let args = vec![
            "map".to_string(),
            "-f".to_string(),
            "--chain-only".to_string(),
            "-o".to_string(),
            "-".to_string(),
            "minibwa/chrM-human".to_string(),
            fq.to_string_lossy().into_owned(),
        ];
        let mut written = Vec::new();
        let (ret, returned) = text(main_map_write(&args, &mut written));
        assert_eq!(ret, 0);
        assert!(returned.is_empty());
        assert!(String::from_utf8_lossy(&written).contains("r0\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn map_file_processes_multiple_read_batches() {
        let idx = mb_idx_load("minibwa/chrM-human", 0).expect("load index");
        let mut opt = mb_opt_t::default();
        mb_opt_init(&mut opt);
        opt.flag |= MB_F_NO_ALN | MB_F_PAF;
        opt.mb_size = 20;
        opt.max_mb_size = 20;
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_map_file_batches_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n@r1\nATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCATG\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let path = fq.to_string_lossy().into_owned();
        let (ret, out) = text(mb_map_file(&opt, &idx, 1, &[path.as_str()], None, None));
        assert_eq!(ret, 0);
        assert!(out.contains("r0\t"));
        assert!(out.contains("r1\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn main_map_parses_options_and_maps_real_chrm_fastq() {
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_main_map_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let args = vec![
            "map".to_string(),
            "-f".to_string(),
            "--chain-only".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            "minibwa/chrM-human".to_string(),
            fq.to_string_lossy().into_owned(),
        ];
        let (ret, out) = text(main_map(&args));
        assert_eq!(ret, 0);
        assert!(out.contains("r0\t"));
        assert!(out.contains("\tchrM\t"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn main_map_returns_non_utf8_names_and_arguments_unchanged() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_main_map_raw_bytes_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let reads = dir.join("reads.fa");
        std::fs::write(
            &reads,
            b">r\xe9\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n",
        )
        .unwrap();
        let args: Vec<Vec<u8>> = vec![
            b"map".to_vec(),
            b"-R".to_vec(),
            b"@RG\\tID:g\xe9".to_vec(),
            b"minibwa/chrM-human".to_vec(),
            reads.to_str().unwrap().as_bytes().to_vec(),
        ];
        let (ret, out) = main_map(&args);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(ret, 0);
        for needle in [
            &b"@RG\tID:g\xe9\n"[..],
            b"\nr\xe9\t0\tchrM\t",
            b"RG:Z:g\xe9",
        ] {
            assert!(
                out.windows(needle.len()).any(|w| w == needle),
                "missing {:?}",
                String::from_utf8_lossy(needle)
            );
        }

        let (ret, out) = main_map(&[&b"map"[..], b"-x", b"bad\xff"]);
        assert_eq!(ret, 1);
        assert_eq!(out, b"[ERROR] unknown preset 'bad\xff'\n");
        let (ret, out) = main_map(&[&b"map"[..], b"ref\xfe", b"reads"]);
        assert_eq!(ret, 1);
        assert_eq!(out, b"ERROR: failed to load index 'ref\xfe'\n");
    }
}
