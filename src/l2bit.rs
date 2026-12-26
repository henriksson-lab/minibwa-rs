#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::bseq::{append_kseq_line, append_kseq_seq_line};
use crate::gzip::open_maybe_gzip;
use crate::kommon::KOM_NT4_TABLE;
use std::fs::File;
use std::io::{self, BufRead, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::mapped_u64::U64Storage;

const L2B_MAGIC: &[u8; 4] = b"L2B\x01";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum l2b_meth_t {
    #[default]
    L2B_METH_NONE = 0,
    L2B_METH_C2T = 1,
    L2B_METH_G2A = 2,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct l2b_ctg_t {
    pub name: Vec<u8>,
    pub comm: Option<Vec<u8>>,
    pub len: u64,
    pub off: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct l2b_intv_t {
    pub st: u64,
    pub en: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct l2b_t {
    pub tot_len: u64,
    pub n_ctg: u64,
    pub m_ctg: u64,
    pub ctg: Vec<l2b_ctg_t>,
    pub n_pac: u64,
    pub m_pac: u64,
    pub n_ambi: u64,
    pub m_ambi: u64,
    pub n_mask: u64,
    pub m_mask: u64,
    pub ambi: Vec<l2b_intv_t>,
    pub mask: Vec<l2b_intv_t>,
    pub pac: U64Storage,
    pub cat_name: Vec<u8>,
    pub cat_comm: Vec<u8>,
}

/// Original C static function `l2b_pos2cid` from `minibwa/l2bit.c:9`.
pub fn l2b_pos2cid(l2b: &l2b_t, s: i64, len: i64, cst: &mut i64) -> i64 {
    let mut lo = 0i64;
    let mut hi = l2b.n_ctg as i64;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let ctg = &l2b.ctg[mid as usize];
        if ctg.off as i64 <= s && s < (ctg.off + ctg.len) as i64 {
            *cst = s - ctg.off as i64;
            return if s + len <= (ctg.off + ctg.len) as i64 {
                mid
            } else {
                -1
            };
        } else if s < ctg.off as i64 {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    -1
}

/// Original C global function `l2b_intv2cid` from `minibwa/l2bit.c:9`.
pub fn l2b_intv2cid(l2b: &l2b_t, st: u64, en: u64, cst: &mut i64, rev: &mut i32) -> i64 {
    assert!(st < en);
    if en > l2b.tot_len * 2 {
        return -3;
    }
    if st < l2b.tot_len && l2b.tot_len < en {
        return -2;
    }
    *rev = (st >= l2b.tot_len) as i32;
    let s = if st < l2b.tot_len {
        st
    } else {
        l2b.tot_len * 2 - en
    } as i64;
    l2b_pos2cid(l2b, s, (en - st) as i64, cst)
}

/// Original C global function `l2b_intv2cid_meth` from `minibwa/l2bit.c:36`.
pub fn l2b_intv2cid_meth(
    l2b: &l2b_t,
    st: u64,
    en: u64,
    mt: &mut l2b_meth_t,
    cst: &mut i64,
    rev: &mut i32,
) -> i64 {
    assert!(st < en);
    let len = (en - st) as i64;
    let tot_len = l2b.tot_len;
    if en > tot_len * 4 {
        return -3;
    }
    let copy = (st / tot_len) as i32;
    *mt = if copy == 0 || copy == 3 {
        l2b_meth_t::L2B_METH_C2T
    } else {
        l2b_meth_t::L2B_METH_G2A
    };
    *rev = (copy >= 2) as i32;
    let mut s = (st - tot_len * copy as u64) as i64;
    if copy >= 2 {
        s = tot_len as i64 - len - s;
    }
    if s < 0 {
        -2
    } else {
        l2b_pos2cid(l2b, s, len, cst)
    }
}

/// Original C global function `l2b_getseq` from `minibwa/l2bit.c:29`.
pub fn l2b_getseq(l2b: &l2b_t, tid: i64, mut st: i64, mut en: i64, seq: &mut [u8]) -> i64 {
    if tid < 0 || tid >= l2b.n_ctg as i64 {
        return -1;
    }
    let Some(ctg) = l2b.ctg.get(tid as usize) else {
        return -1;
    };
    st = st.max(0);
    en = en.min(ctg.len as i64);
    let len = en.saturating_sub(st);
    if len <= 0 {
        return len;
    }
    let Some(seq) = seq.get_mut(..len as usize) else {
        return -1;
    };
    let Some(start) = (ctg.off as i64).checked_add(st) else {
        return -1;
    };
    let Some(end) = (ctg.off as i64).checked_add(en) else {
        return -1;
    };
    if start < 0 || ((end as u64 - 1) >> 5) >= l2b.pac.len() as u64 {
        return -1;
    }
    st = start;
    en = end;
    let len = len as usize;
    let pac = l2b.pac.as_ptr();
    let seq_ptr = seq.as_mut_ptr();
    let mut pos = st as u64;
    let mut out = 0usize;
    while out < len {
        let in_word = (pos & 31) as usize;
        let take = (32 - in_word).min(len - out);
        let mut word = unsafe { *pac.add((pos >> 5) as usize) >> (in_word * 2) };
        for j in 0..take {
            unsafe {
                *seq_ptr.add(out + j) = (word & 3) as u8;
            }
            word >>= 2;
        }
        out += take;
        pos += take as u64;
    }
    let mut n_ambi = 0i32;
    let aid = l2b_getambi(
        l2b,
        tid,
        st - ctg.off as i64,
        en - ctg.off as i64,
        &mut n_ambi,
    );
    if aid >= 0 {
        for i in 0..n_ambi as i64 {
            let iv = l2b.ambi[(aid + i) as usize];
            let mut s = iv.st as i64;
            let mut e = iv.en as i64;
            if s < st {
                s = st;
            }
            if e > en {
                e = en;
            }
            if s < e {
                let off = (s - st) as usize;
                let len = (e - s) as usize;
                seq[off..off + len].fill(4);
            }
        }
    }
    en - st
}

/// Original C global function `l2b_getseq_meth` from `minibwa/l2bit.c:45`.
pub fn l2b_getseq_meth(
    l2b: &l2b_t,
    tid: i64,
    st: i64,
    en: i64,
    mt: l2b_meth_t,
    seq: &mut [u8],
) -> i64 {
    let len = l2b_getseq(l2b, tid, st, en, seq);
    if len <= 0 || mt == l2b_meth_t::L2B_METH_NONE {
        return len;
    }
    let seq_ptr = seq.as_mut_ptr();
    if mt == l2b_meth_t::L2B_METH_C2T {
        for i in 0..len as usize {
            unsafe {
                let p = seq_ptr.add(i);
                if *p == 1 {
                    *p = 3;
                }
            }
        }
    } else {
        for i in 0..len as usize {
            unsafe {
                let p = seq_ptr.add(i);
                if *p == 2 {
                    *p = 0;
                }
            }
        }
    }
    len
}

/// Original C global function `l2b_meth_convert` from `minibwa/l2bit.c:93`.
pub fn l2b_meth_convert(mt: l2b_meth_t, len: i64, seq: &mut [u8]) {
    if mt == l2b_meth_t::L2B_METH_C2T {
        for i in 0..len as usize {
            if seq[i] == 1 {
                seq[i] = 3;
            }
        }
    } else if mt == l2b_meth_t::L2B_METH_G2A {
        for i in 0..len as usize {
            if seq[i] == 2 {
                seq[i] = 0;
            }
        }
    }
}

/// Original C static function `l2b_get0` from `minibwa/l2bit.h:43`.
#[inline(always)]
pub fn l2b_get0(l2b: &l2b_t, i: u64) -> i32 {
    ((l2b.pac[(i >> 5) as usize] >> ((i & 31) << 1)) & 3) as i32
}

/// Original C static function `l2b_seq_prefetch` from `minibwa/l2bit.h:48`.
pub fn l2b_seq_prefetch(l2b: &l2b_t, tid: i64, st: i64) {
    if tid >= 0 && tid < l2b.n_ctg as i64 && st >= 0 && st < l2b.ctg[tid as usize].len as i64 {
        let idx = (st as u64 + l2b.ctg[tid as usize].off) >> 5;
        if let Some(cell) = l2b.pac.get(idx as usize) {
            crate::s2n_lite::_mm_prefetch(cell as *const u64 as *const u8, 3);
        }
    }
}

/// Original C static function `l2b_meth_rev` from `minibwa/l2bit.h:54`.
pub fn l2b_meth_rev(mt: l2b_meth_t) -> l2b_meth_t {
    if mt == l2b_meth_t::L2B_METH_NONE {
        l2b_meth_t::L2B_METH_NONE
    } else if mt == l2b_meth_t::L2B_METH_C2T {
        l2b_meth_t::L2B_METH_G2A
    } else {
        l2b_meth_t::L2B_METH_C2T
    }
}

/// Original C global function `l2b_getambi` from `minibwa/l2bit.c:56`.
pub fn l2b_getambi(l2b: &l2b_t, tid: i64, mut st: i64, mut en: i64, n_ambi: &mut i32) -> i64 {
    *n_ambi = 0;
    if tid < 0 || tid >= l2b.n_ctg as i64 {
        return -1;
    }
    if st < 0 {
        st = 0;
    }
    if en > l2b.ctg[tid as usize].len as i64 {
        en = l2b.ctg[tid as usize].len as i64;
    }
    if st >= en {
        return -1;
    }
    let g_beg = l2b.ctg[tid as usize].off as i64 + st;
    let g_end = l2b.ctg[tid as usize].off as i64 + en;

    let mut lo = 0i64;
    let mut hi = l2b.n_ambi as i64;
    while lo < hi {
        let mid = (lo + hi) / 2;
        if l2b.ambi[mid as usize].en as i64 > g_beg {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let i_st = lo;
    lo = i_st;
    hi = l2b.n_ambi as i64;
    while lo < hi {
        let mid = (lo + hi) / 2;
        if l2b.ambi[mid as usize].st as i64 >= g_end {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let i_en = lo;
    *n_ambi = (i_en - i_st) as i32;
    if *n_ambi == 0 {
        -1
    } else {
        i_st
    }
}

/// Original C static function `l2b_format_seq` from `minibwa/l2bit.c:88`.
pub fn l2b_format_seq(len: u64, seq: &mut [u8], rng: &mut u64) {
    for i in 0..len as usize {
        let b = seq[i];
        let mut c = KOM_NT4_TABLE[b as usize];
        if c > 4 {
            c = 4;
        }
        if c == 4 {
            *rng = rng.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = *rng;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            c |= ((z ^ (z >> 31)) & 3) as u8;
        }
        if b < b'A' || b > b'Z' {
            c |= 1 << 3;
        }
        seq[i] = c;
    }
}

/// Original C static function `l2b_add_seq` from `minibwa/l2bit.c:101`.
pub fn l2b_add_seq(
    l2b: &mut l2b_t,
    len: u64,
    seq: &[u8],
    name: &(impl AsRef<[u8]> + ?Sized),
    comm: Option<&[u8]>,
    rng: &mut u64,
) {
    let off = l2b.tot_len;
    l2b.ctg.push(l2b_ctg_t {
        name: c_string_prefix(name.as_ref()).to_vec(),
        comm: comm.map(|s| c_string_prefix(s).to_vec()),
        len,
        off: l2b.tot_len,
    });
    l2b.n_ctg += 1;
    l2b.m_ctg = l2b.ctg.capacity() as u64;
    l2b.tot_len += len;

    l2b.n_pac = (l2b.tot_len + 31) / 32;
    if l2b.pac.len() < l2b.n_pac as usize {
        l2b.pac.resize(l2b.n_pac as usize, 0);
    }
    l2b.m_pac = l2b.pac.capacity() as u64;

    let mut ambi_len = 0u64;
    let mut mask_len = 0u64;
    for i in 0..len {
        let c = seq[i as usize] as u64;
        let x = off + i;
        if (c & (1 << 3)) != 0 {
            mask_len += 1;
        } else if mask_len > 0 {
            l2b.mask.push(l2b_intv_t {
                st: x - mask_len,
                en: x,
            });
            l2b.n_mask += 1;
            mask_len = 0;
        }
        if (c & (1 << 2)) != 0 {
            ambi_len += 1;
        } else if ambi_len > 0 {
            l2b.ambi.push(l2b_intv_t {
                st: x - ambi_len,
                en: x,
            });
            l2b.n_ambi += 1;
            ambi_len = 0;
        }
        l2b.pac[(x >> 5) as usize] |= (c & 3) << ((x & 0x1f) * 2);
    }
    let end = l2b.tot_len;
    if mask_len > 0 {
        l2b.mask.push(l2b_intv_t {
            st: end - mask_len,
            en: end,
        });
        l2b.n_mask += 1;
    }
    if ambi_len > 0 {
        l2b.ambi.push(l2b_intv_t {
            st: end - ambi_len,
            en: end,
        });
        l2b.n_ambi += 1;
    }
    l2b.m_mask = l2b.mask.capacity() as u64;
    l2b.m_ambi = l2b.ambi.capacity() as u64;
}

fn l2b_add_seq_bytes(
    l2b: &mut l2b_t,
    len: u64,
    seq: &[u8],
    name: &[u8],
    comm: Option<&[u8]>,
    rng: &mut u64,
) {
    l2b_add_seq(l2b, len, seq, name, comm, rng);
}

/// Original C static function `l2b_collate_str` from `minibwa/l2bit.c:145`.
pub fn l2b_collate_str(l2b: &mut l2b_t) {
    if !l2b.cat_name.is_empty() || !l2b.cat_comm.is_empty() {
        return;
    }
    for ctg in &l2b.ctg {
        l2b.cat_name.extend_from_slice(c_string_prefix(&ctg.name));
        l2b.cat_name.push(0);
        if let Some(comm) = &ctg.comm {
            l2b.cat_comm.extend_from_slice(c_string_prefix(comm));
        }
        l2b.cat_comm.push(0);
    }
}

fn l2b_collate_raw(l2b: &mut l2b_t, names: &[Vec<u8>], comments: &[Option<Vec<u8>>]) {
    if !l2b.cat_name.is_empty() || !l2b.cat_comm.is_empty() {
        return;
    }
    for name in names {
        l2b.cat_name.extend_from_slice(name);
        l2b.cat_name.push(0);
    }
    for comm in comments {
        if let Some(comm) = comm {
            l2b.cat_comm.extend_from_slice(comm);
        }
        l2b.cat_comm.push(0);
    }
}

struct KseqRecord {
    name: Vec<u8>,
    comment: Option<Vec<u8>>,
    seq: Vec<u8>,
}

fn is_c_isspace_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn c_string_prefix(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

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

fn c_str_len(s: &[u8]) -> usize {
    c_string_prefix(s).len()
}

fn read_one<R: BufRead + ?Sized>(reader: &mut R) -> io::Result<Option<u8>> {
    let buf = reader.fill_buf()?;
    if buf.is_empty() {
        return Ok(None);
    }
    let c = buf[0];
    reader.consume(1);
    Ok(Some(c))
}

fn read_kseq_record<R: BufRead + ?Sized>(
    reader: &mut R,
    last_char: &mut Option<u8>,
) -> io::Result<Option<KseqRecord>> {
    let start = match last_char.take() {
        Some(start) => start,
        None => loop {
            match read_one(reader)? {
                Some(start @ (b'>' | b'@')) => break start,
                Some(_) => continue,
                None => return Ok(None),
            }
        },
    };

    // kseq_read: `ks_getuntil(ks, KS_SEP_SPACE, &name, &c)` returns -1 when
    // nothing follows the header character, so that record is dropped.
    if reader.fill_buf()?.is_empty() {
        return Ok(None);
    }
    let mut raw_name = Vec::new();
    let mut delimiter = None;
    while let Some(b) = read_one(reader)? {
        if is_c_isspace_byte(b) {
            delimiter = Some(b);
            break;
        }
        raw_name.push(b);
    }
    // The comment is the rest of the line unless the name ended it. kseq
    // trims a trailing CR only when the comment is longer than one byte.
    let mut raw_comment = Vec::new();
    if delimiter != Some(b'\n') {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line)? > 0 {
            append_kseq_line(&mut raw_comment, &line);
        }
    }
    let name = c_string_prefix(&raw_name).to_vec();
    #[cfg(feature = "validateinput")]
    if name.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty reference record name",
        ));
    }
    let comment = Some(c_string_prefix(&raw_comment).to_vec()).filter(|comm| !comm.is_empty());

    let mut seq = Vec::new();
    let mut line = Vec::new();
    let mut c = read_one(reader)?;
    while let Some(ch) = c {
        match ch {
            b'>' | b'@' => {
                *last_char = Some(ch);
                break;
            }
            b'+' => {
                line.clear();
                reader.read_until(b'\n', &mut line)?;
                // kseq_read returns -2 when the '+' line has no newline.
                if line.last() != Some(&b'\n') {
                    return malformed_reference_quality();
                }
                // Like kseq's do-while, read at least one quality line, even
                // for an empty sequence, then keep going until the quality is
                // long enough or input ends.
                let mut qual = Vec::new();
                loop {
                    line.clear();
                    if reader.read_until(b'\n', &mut line)? == 0 {
                        break;
                    }
                    append_kseq_line(&mut qual, &line);
                    if qual.len() >= seq.len() {
                        break;
                    }
                }
                if qual.len() != seq.len() {
                    return malformed_reference_quality();
                }
                return Ok(Some(KseqRecord { name, comment, seq }));
            }
            b'\n' => {}
            _ => {
                line.clear();
                line.push(ch);
                reader.read_until(b'\n', &mut line)?;
                // A final byte with no newline after it skips the CR trim.
                append_kseq_seq_line(&mut seq, &line);
            }
        }
        c = read_one(reader)?;
    }
    if cfg!(feature = "validateinput") && start == b'@' {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reference FASTQ record is missing the '+' separator",
        ));
    }
    Ok(Some(KseqRecord { name, comment, seq }))
}

/// kseq_read returns -2 here and upstream `l2b_import` silently stops,
/// writing an index without the remaining contigs and exiting 0. Treat it as
/// a hard error instead, as for reads (DECISIONS D1).
fn malformed_reference_quality() -> io::Result<Option<KseqRecord>> {
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "reference FASTQ sequence and quality lengths differ",
    ))
}

/// Import a reference from FASTA or FASTQ, preserving file and read errors.
pub fn try_l2b_import<P: AsRef<Path>>(fn_: P, seed: u64) -> io::Result<l2b_t> {
    let fn_ = c_path(fn_);
    let path = fn_.to_string_lossy();
    let raw: Box<dyn Read + Send> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(&fn_)?)
    };
    let mut reader = open_maybe_gzip(raw, 1 << 20)?;
    let mut l2b = l2b_t::default();
    let mut rng = seed;
    let mut last_char = None;
    let mut names = Vec::new();
    let mut comments = Vec::new();
    while let Some(mut rec) = read_kseq_record(&mut *reader, &mut last_char)? {
        l2b_format_seq(rec.seq.len() as u64, &mut rec.seq, &mut rng);
        l2b_add_seq_bytes(
            &mut l2b,
            rec.seq.len() as u64,
            &rec.seq,
            &rec.name,
            rec.comment.as_deref(),
            &mut rng,
        );
        names.push(rec.name);
        comments.push(rec.comment);
    }
    l2b_collate_raw(&mut l2b, &names, &comments);
    Ok(l2b)
}

/// Original C global function `l2b_import` from `minibwa/l2bit.c:175`.
pub fn l2b_import<P: AsRef<Path>>(fn_: P, seed: u64) -> Option<l2b_t> {
    try_l2b_import(fn_, seed).ok()
}

/// Original C global function `l2b_destroy` from `minibwa/l2bit.c:196`.
pub fn l2b_destroy(l2b: Option<l2b_t>) {
    drop(l2b);
}

/// Save a packed reference and return any open, write or flush error.
pub fn try_l2b_save<P: AsRef<Path>>(fn_: P, l2b: &l2b_t) -> io::Result<()> {
    let fn_ = c_path(fn_);
    let path = fn_.to_string_lossy();
    let mut fp: Box<dyn Write> = if path == "-" {
        Box::new(BufWriter::with_capacity(1 << 20, io::stdout()))
    } else {
        Box::new(BufWriter::with_capacity(1 << 20, File::create(&fn_)?))
    };
    let use_cat = l2b_cat_strs_valid(l2b);
    let len_name: u64 = if use_cat {
        l2b.cat_name.len() as u64
    } else {
        l2b.ctg.iter().map(|c| c_str_len(&c.name) as u64 + 1).sum()
    };
    let len_comm: u64 = if use_cat {
        l2b.cat_comm.len() as u64
    } else {
        l2b.ctg
            .iter()
            .map(|c| {
                c.comm
                    .as_ref()
                    .map(|s| c_str_len(s) as u64 + 1)
                    .unwrap_or(1)
            })
            .sum()
    };
    fp.write_all(L2B_MAGIC)?;
    fp.write_all(&0u32.to_le_bytes())?;
    for x in [
        l2b.n_ctg,
        l2b.tot_len,
        l2b.n_ambi,
        l2b.n_mask,
        len_name,
        len_comm,
        l2b.n_pac,
    ] {
        fp.write_all(&x.to_le_bytes())?;
    }
    for ctg in &l2b.ctg {
        fp.write_all(&ctg.len.to_le_bytes())?;
    }
    for iv in &l2b.ambi {
        fp.write_all(&iv.st.to_le_bytes())?;
        fp.write_all(&iv.en.to_le_bytes())?;
    }
    for iv in &l2b.mask {
        fp.write_all(&iv.st.to_le_bytes())?;
        fp.write_all(&iv.en.to_le_bytes())?;
    }
    write_u64_slice_le(&mut fp, &l2b.pac)?;
    if use_cat {
        fp.write_all(&l2b.cat_name)?;
        fp.write_all(&l2b.cat_comm)?;
    } else {
        for ctg in &l2b.ctg {
            fp.write_all(c_string_prefix(&ctg.name))?;
            fp.write_all(&[0])?;
        }
        for ctg in &l2b.ctg {
            if let Some(comm) = &ctg.comm {
                fp.write_all(c_string_prefix(comm))?;
            }
            fp.write_all(&[0])?;
        }
    }
    fp.flush()
}

/// Original C global function `l2b_save` from `minibwa/l2bit.c:202`.
pub fn l2b_save<P: AsRef<Path>>(fn_: P, l2b: &l2b_t) -> i32 {
    if try_l2b_save(fn_, l2b).is_ok() {
        0
    } else {
        -1
    }
}

fn l2b_cat_strs_valid(l2b: &l2b_t) -> bool {
    if l2b.cat_name.is_empty() || l2b.cat_comm.is_empty() {
        return false;
    }
    let mut p_name = 0usize;
    let mut p_comm = 0usize;
    for _ in 0..l2b.n_ctg as usize {
        if p_name >= l2b.cat_name.len() {
            return false;
        }
        let Some(name_rel_end) = l2b.cat_name[p_name..].iter().position(|&b| b == 0) else {
            return false;
        };
        p_name += name_rel_end + 1;
        if p_comm >= l2b.cat_comm.len() {
            return false;
        }
        if l2b.cat_comm[p_comm] == 0 {
            p_comm += 1;
        } else {
            let Some(comm_rel_end) = l2b.cat_comm[p_comm..].iter().position(|&b| b == 0) else {
                return false;
            };
            p_comm += comm_rel_end + 1;
        }
    }
    p_name == l2b.cat_name.len() && p_comm == l2b.cat_comm.len()
}

fn write_u64_slice_le<W: Write + ?Sized>(writer: &mut W, words: &[u64]) -> std::io::Result<()> {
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

fn read_intv_vec_le<R: Read + ?Sized>(
    reader: &mut R,
    n: usize,
    size_checked: bool,
) -> Option<Vec<l2b_intv_t>> {
    // SAFETY: l2b_intv_t is repr(C) with two u64 fields and no padding.
    #[allow(unused_mut)]
    let mut v: Vec<l2b_intv_t> =
        unsafe { crate::mapped_u64::read_pod_vec(reader, n, size_checked) }?;
    #[cfg(target_endian = "big")]
    for x in &mut v {
        x.st = u64::from_le(x.st);
        x.en = u64::from_le(x.en);
    }
    Some(v)
}

fn read_l2b_names(l2b: &mut l2b_t) -> Option<()> {
    let mut names = l2b.cat_name.split_inclusive(|&byte| byte == 0);
    let mut comments = l2b.cat_comm.split_inclusive(|&byte| byte == 0);
    for ctg in &mut l2b.ctg {
        let name = names.next()?.strip_suffix(&[0])?;
        let comment = comments.next()?.strip_suffix(&[0])?;
        ctg.name = name.to_vec();
        ctg.comm = (!comment.is_empty()).then(|| comment.to_vec());
    }
    if names.next().is_some() || comments.next().is_some() {
        return None;
    }
    Some(())
}

fn parse_l2b_header(bytes: &[u8]) -> Option<(l2b_t, usize, usize, usize)> {
    if bytes.len() < 64 || &bytes[..4] != L2B_MAGIC {
        return None;
    }
    let mut fields = [0u64; 7];
    for (out, word) in fields.iter_mut().zip(bytes[8..64].chunks_exact(8)) {
        *out = u64::from_le_bytes(word.try_into().unwrap());
    }
    let [n_ctg, tot_len, n_ambi, n_mask, len_name, len_comm, n_pac] = fields;
    if tot_len > (i64::MAX as u64) / 4
        || n_ctg > len_name
        || n_ctg > len_comm
        || n_pac != tot_len.div_ceil(32)
    {
        return None;
    }
    let file_size = 64u64
        .checked_add(n_ctg.checked_mul(8)?)?
        .checked_add(n_ambi.checked_add(n_mask)?.checked_mul(16)?)?
        .checked_add(n_pac.checked_mul(8)?)?
        .checked_add(len_name)?
        .checked_add(len_comm)?;
    let l2b = l2b_t {
        tot_len,
        n_ctg,
        m_ctg: n_ctg,
        n_pac,
        m_pac: n_pac,
        n_ambi,
        m_ambi: n_ambi,
        n_mask,
        m_mask: n_mask,
        ..Default::default()
    };
    Some((
        l2b,
        usize::try_from(len_name).ok()?,
        usize::try_from(len_comm).ok()?,
        usize::try_from(file_size).ok()?,
    ))
}

#[cfg(feature = "validateinput")]
fn validate_l2b(l2b: &l2b_t) -> Option<()> {
    for intervals in [&l2b.ambi, &l2b.mask] {
        let mut end = 0;
        for interval in intervals {
            if interval.st < end || interval.st >= interval.en || interval.en > l2b.tot_len {
                return None;
            }
            end = interval.en;
        }
    }
    Some(())
}

fn read_l2b<R: Read>(mut fp: R, file_size: Option<u64>) -> Option<l2b_t> {
    let mut header = [0u8; 64];
    fp.read_exact(&mut header).ok()?;
    let (mut l2b, len_name, len_comm, expected_size) = parse_l2b_header(&header)?;
    if file_size.is_some_and(|size| size < expected_size as u64) {
        return None;
    }
    // Sizes from the header were checked against a regular file. For other
    // input, buffers grow only as data arrives.
    let size_checked = file_size.is_some();
    let ctg_reserve = if size_checked {
        l2b.n_ctg as usize
    } else {
        (l2b.n_ctg as usize).min(1 << 16)
    };
    l2b.ctg.try_reserve_exact(ctg_reserve).ok()?;
    let mut off = 0u64;
    for _ in 0..l2b.n_ctg {
        let mut len_buf = [0u8; 8];
        fp.read_exact(&mut len_buf).ok()?;
        let len = u64::from_le_bytes(len_buf);
        l2b.ctg.push(l2b_ctg_t {
            len,
            off,
            ..Default::default()
        });
        off = off.checked_add(len)?;
    }
    if off != l2b.tot_len {
        return None;
    }
    l2b.ambi = read_intv_vec_le(&mut fp, l2b.n_ambi as usize, size_checked)?;
    l2b.mask = read_intv_vec_le(&mut fp, l2b.n_mask as usize, size_checked)?;
    // SAFETY: u64 and u8 have no padding and every bit pattern is valid.
    #[allow(unused_mut)]
    let mut pac: Vec<u64> =
        unsafe { crate::mapped_u64::read_pod_vec(&mut fp, l2b.n_pac as usize, size_checked) }?;
    #[cfg(target_endian = "big")]
    for x in &mut pac {
        *x = u64::from_le(*x);
    }
    l2b.pac = pac.into();
    l2b.cat_name = unsafe { crate::mapped_u64::read_pod_vec(&mut fp, len_name, size_checked) }?;
    l2b.cat_comm = unsafe { crate::mapped_u64::read_pod_vec(&mut fp, len_comm, size_checked) }?;
    read_l2b_names(&mut l2b)?;
    #[cfg(feature = "validateinput")]
    validate_l2b(&l2b)?;
    Some(l2b)
}

/// Original C global function `l2b_load` from `minibwa/l2bit.c:234`.
pub fn l2b_load<P: AsRef<Path>>(fn_: P) -> Option<l2b_t> {
    let path = c_path(fn_);
    if path.as_os_str() == "-" {
        read_l2b(io::stdin().lock(), None)
    } else {
        let file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        read_l2b(file, metadata.is_file().then(|| metadata.len()))
    }
}

/// Original C global function `l2b_mmap` from `minibwa/l2bit.c`.
pub fn l2b_load_mmap<P: AsRef<Path>>(fn_: P, preload: i32) -> Option<l2b_t> {
    #[cfg(all(unix, not(target_arch = "wasm32"), target_endian = "little"))]
    {
        use crate::mapped_u64::{mapped_u64_slice, mmap_file};
        use std::sync::Arc;

        let fn_ = c_path(fn_);
        let path = fn_.to_string_lossy();
        if path == "-" {
            return l2b_load(fn_);
        }
        let map = mmap_file(&fn_, preload)?;
        let bytes = map.as_bytes();
        let (mut l2b, name_len, comm_len, expected_size) = parse_l2b_header(bytes)?;
        if bytes.len() < expected_size {
            return None;
        }
        let mut off_bytes = 64usize;
        let mut ctg_off = 0u64;
        for _ in 0..l2b.n_ctg {
            if bytes.len() < off_bytes + 8 {
                return None;
            }
            let len = u64::from_le_bytes(bytes[off_bytes..off_bytes + 8].try_into().unwrap());
            off_bytes += 8;
            l2b.ctg.push(l2b_ctg_t {
                name: Vec::new(),
                comm: None,
                len,
                off: ctg_off,
            });
            ctg_off = ctg_off.checked_add(len)?;
        }
        if ctg_off != l2b.tot_len {
            return None;
        }
        let ambi_bytes = (l2b.n_ambi as usize).checked_mul(16)?;
        if bytes.len() < off_bytes + ambi_bytes {
            return None;
        }
        for chunk in bytes[off_bytes..off_bytes + ambi_bytes].chunks_exact(16) {
            l2b.ambi.push(l2b_intv_t {
                st: u64::from_le_bytes(chunk[0..8].try_into().unwrap()),
                en: u64::from_le_bytes(chunk[8..16].try_into().unwrap()),
            });
        }
        off_bytes += ambi_bytes;
        let mask_bytes = (l2b.n_mask as usize).checked_mul(16)?;
        if bytes.len() < off_bytes + mask_bytes {
            return None;
        }
        for chunk in bytes[off_bytes..off_bytes + mask_bytes].chunks_exact(16) {
            l2b.mask.push(l2b_intv_t {
                st: u64::from_le_bytes(chunk[0..8].try_into().unwrap()),
                en: u64::from_le_bytes(chunk[8..16].try_into().unwrap()),
            });
        }
        off_bytes += mask_bytes;
        l2b.pac = mapped_u64_slice(Arc::clone(&map), off_bytes, l2b.n_pac as usize)?;
        off_bytes += (l2b.n_pac as usize).checked_mul(std::mem::size_of::<u64>())?;
        if bytes.len() < off_bytes + name_len + comm_len {
            return None;
        }
        l2b.cat_name = bytes[off_bytes..off_bytes + name_len].to_vec();
        off_bytes += name_len;
        l2b.cat_comm = bytes[off_bytes..off_bytes + comm_len].to_vec();
        read_l2b_names(&mut l2b)?;
        #[cfg(feature = "validateinput")]
        validate_l2b(&l2b)?;
        Some(l2b)
    }
    #[cfg(not(all(unix, not(target_arch = "wasm32"), target_endian = "little")))]
    {
        let _ = preload;
        l2b_load(fn_)
    }
}

/// Save a BWA PAC reference and return any open, write or flush error.
pub fn try_l2b_save_pac<P: AsRef<Path>>(fn_: P, l2b: &l2b_t, both_strand: i32) -> io::Result<()> {
    let fn_ = c_path(fn_);
    let path = fn_.to_string_lossy();
    let mut fp: Box<dyn Write> = if path == "-" {
        Box::new(io::stdout())
    } else {
        Box::new(File::create(&fn_)?)
    };
    let n_pac = ((if both_strand != 0 {
        l2b.tot_len * 2
    } else {
        l2b.tot_len
    }) + 3)
        / 4;
    let mut pac = vec![0u8; n_pac as usize];
    let mut x = 0u64;
    for i in 0..l2b.tot_len {
        pac[(x >> 2) as usize] |= (l2b_get0(l2b, i) as u8) << ((!x & 3) * 2);
        x += 1;
    }
    if both_strand != 0 {
        for i in (0..l2b.tot_len).rev() {
            pac[(x >> 2) as usize] |= (3 - l2b_get0(l2b, i) as u8) << ((!x & 3) * 2);
            x += 1;
        }
    }
    let n_write = (x >> 2) + if (x & 3) == 0 { 0 } else { 1 };
    fp.write_all(&pac[..n_write as usize])?;
    if x % 4 == 0 {
        fp.write_all(&[0])?;
    }
    fp.write_all(&[(x % 4) as u8])?;
    fp.flush()
}

/// Original C global function `l2b_save_pac` from `minibwa/l2bit.c:286`.
pub fn l2b_save_pac<P: AsRef<Path>>(fn_: P, l2b: &l2b_t, both_strand: i32) -> i32 {
    if try_l2b_save_pac(fn_, l2b, both_strand).is_ok() {
        0
    } else {
        -1
    }
}

/// Original C static function `l2b_c2t` from `minibwa/l2bit.c:321`.
pub fn l2b_c2t(b: u8) -> u8 {
    if b == 1 {
        3
    } else {
        b
    }
}

/// Original C static function `l2b_g2a` from `minibwa/l2bit.c:322`.
pub fn l2b_g2a(b: u8) -> u8 {
    if b == 2 {
        0
    } else {
        b
    }
}

/// Save a converted BWA PAC reference and return any open, write or flush error.
pub fn try_l2b_save_pac_meth<P: AsRef<Path>>(
    fn_: P,
    l2b: &l2b_t,
    both_strand: i32,
) -> io::Result<()> {
    let fn_ = c_path(fn_);
    let path = fn_.to_string_lossy();
    let mut fp: Box<dyn Write> = if path == "-" {
        Box::new(io::stdout())
    } else {
        Box::new(File::create(&fn_)?)
    };
    let mut len = l2b.tot_len * 2;
    if both_strand != 0 {
        len *= 2;
    }
    let n_pac = (len + 3) / 4;
    let mut pac = vec![0u8; n_pac as usize];
    let mut x = 0u64;
    for i in 0..l2b.tot_len {
        let b = l2b_c2t(l2b_get0(l2b, i) as u8);
        pac[(x >> 2) as usize] |= b << ((!x & 3) * 2);
        x += 1;
    }
    for i in 0..l2b.tot_len {
        let b = l2b_g2a(l2b_get0(l2b, i) as u8);
        pac[(x >> 2) as usize] |= b << ((!x & 3) * 2);
        x += 1;
    }
    if both_strand != 0 {
        for i in (0..l2b.tot_len).rev() {
            let b = 3 - l2b_g2a(l2b_get0(l2b, i) as u8);
            pac[(x >> 2) as usize] |= b << ((!x & 3) * 2);
            x += 1;
        }
        for i in (0..l2b.tot_len).rev() {
            let b = 3 - l2b_c2t(l2b_get0(l2b, i) as u8);
            pac[(x >> 2) as usize] |= b << ((!x & 3) * 2);
            x += 1;
        }
    }
    let n_write = (x >> 2) + if (x & 3) == 0 { 0 } else { 1 };
    fp.write_all(&pac[..n_write as usize])?;
    if x % 4 == 0 {
        fp.write_all(&[0])?;
    }
    fp.write_all(&[(x % 4) as u8])?;
    fp.flush()
}

/// Original C global function `l2b_save_pac_meth` from `minibwa/l2bit.c:324`.
pub fn l2b_save_pac_meth<P: AsRef<Path>>(fn_: P, l2b: &l2b_t, both_strand: i32) -> i32 {
    if try_l2b_save_pac_meth(fn_, l2b, both_strand).is_ok() {
        0
    } else {
        -1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsized_l2b_with_lying_sizes_stops_at_end_of_input() {
        // The header claims 64 GiB of packed sequence but the stream ends
        // after the contig lengths. Reading must fail without allocating it.
        let tot_len = 1u64 << 38;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(L2B_MAGIC);
        bytes.extend_from_slice(&[0; 4]);
        for field in [1, tot_len, 0, 0, 1, 1, tot_len.div_ceil(32)] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes.extend_from_slice(&tot_len.to_le_bytes());
        assert!(read_l2b(std::io::Cursor::new(&bytes), None).is_none());
        let n_ambi_bytes = &mut bytes[24..32];
        n_ambi_bytes.copy_from_slice(&(1u64 << 32).to_le_bytes());
        assert!(read_l2b(std::io::Cursor::new(&bytes), None).is_none());
    }

    #[cfg(feature = "validateinput")]
    #[test]
    fn reference_fastq_rejects_missing_separator() {
        let mut reader = &b"@ctg\nACGT\n>next\nACGT\n"[..];
        let result = read_kseq_record(&mut reader, &mut None);
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::InvalidData));
    }

    fn kseq_records(input: &[u8]) -> Vec<KseqRecord> {
        let mut reader = input;
        let mut last_char = None;
        let mut records = Vec::new();
        while let Some(rec) = read_kseq_record(&mut reader, &mut last_char).unwrap() {
            records.push(rec);
        }
        records
    }

    #[test]
    fn final_lone_cr_sequence_line_is_kept_like_kseq() {
        // ks_getuntil2 returns at EOF before its CR trim, so kseq keeps it.
        // Upstream only does this when the input length is not a multiple of
        // its 16 KiB buffer; we always do (UPSTREAM_BUGS D5, DECISIONS D17).
        let records = kseq_records(b">c1 x\nACGT\nAC\n\r");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].seq, b"ACGTAC\r");
        // A CR that ends a longer line, or has a newline after it, is trimmed.
        let records = kseq_records(b">c1\nACGT\r\n\r\nAC\r");
        assert_eq!(records[0].seq, b"ACGTAC");
    }

    #[test]
    fn header_cr_and_eof_handling_match_kseq() {
        // A comment that is a lone CR is kept; longer ones lose a final CR.
        let records = kseq_records(b">c1 \r\nAC\n>c2 xy\r\nGT\n>c3\r\nTT\n");
        let comments = records
            .iter()
            .map(|rec| rec.comment.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(comments, [Some(&b"\r"[..]), Some(b"xy"), None]);
        assert_eq!(records[2].name, b"c3");
        // A header character at EOF starts no record (upstream: unless the
        // input length is a multiple of 16 KiB; UPSTREAM_BUGS D5).
        let records = kseq_records(b">c1\nACGT\n>");
        assert_eq!(records.len(), 1);
    }

    fn first_kseq_error(input: &[u8]) -> (Vec<KseqRecord>, io::Error) {
        let mut reader = input;
        let mut last_char = None;
        let mut records = Vec::new();
        loop {
            match read_kseq_record(&mut reader, &mut last_char) {
                Ok(Some(rec)) => records.push(rec),
                Ok(None) => panic!("expected a malformed-record error"),
                Err(error) => return (records, error),
            }
        }
    }

    #[test]
    fn fastq_plus_line_without_newline_is_an_error() {
        // kseq_read returns -2 here even though the sequence is empty;
        // upstream then silently stops the import.
        let (records, error) = first_kseq_error(b">c1\nACGT\n@r\n+");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, b"c1");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn empty_fastq_sequence_still_reads_one_quality_line_like_kseq() {
        // kseq reads at least one quality line, so "@@@" is c2's quality
        // (length 3 != 0, -2) rather than the header of a made-up record.
        let mut input = b"@c1\n".to_vec();
        input.extend_from_slice(&[b'A'; 300]);
        input.extend_from_slice(b"\n+\n");
        input.extend_from_slice(&[b'I'; 300]);
        input.extend_from_slice(b"\n@c2\n\n+\n@@@\n>c3\nACGT\n");
        let (records, error) = first_kseq_error(&input);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, b"c1");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        // An empty sequence with an empty quality line, or with no quality
        // line at EOF, is a valid empty record.
        let records = kseq_records(b"@c1\n\n+\n\n>c2\nAC\n");
        assert_eq!(records.len(), 2);
        assert!(records[0].seq.is_empty());
        assert_eq!(records[1].name, b"c2");
        let records = kseq_records(b">c0\nAC\n@c1\n\n+\n");
        assert_eq!(records.len(), 2);
        assert!(records[1].seq.is_empty());
    }

    #[test]
    fn load_real_chrM_l2b_and_get_reference_prefix() {
        let l2b = l2b_load("minibwa/chrM-human.l2b").expect("load chrM-human.l2b");
        assert_eq!(l2b.n_ctg, 1);
        assert_eq!(l2b.ctg[0].name, b"chrM");
        assert_eq!(l2b.tot_len, l2b.ctg[0].len);

        let mut seq = vec![0u8; 32];
        assert_eq!(l2b_getseq(&l2b, 0, 0, 32, &mut seq), 32);
        let expected = b"GATCACAGGTCTATCACCCTATTAACCACTCA"
            .iter()
            .map(|&b| match b {
                b'A' => 0,
                b'C' => 1,
                b'G' => 2,
                b'T' => 3,
                _ => 4,
            })
            .collect::<Vec<_>>();
        assert_eq!(seq, expected);
    }

    #[test]
    fn real_chrM_l2b_roundtrips_through_save_load() {
        let l2b = l2b_load("minibwa/chrM-human.l2b").expect("load chrM-human.l2b");
        let path = std::env::temp_dir().join("minibwa-rs-roundtrip.l2b");
        assert_eq!(l2b_save(&path, &l2b), 0);
        let loaded = l2b_load(&path).expect("reload l2b");
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded, l2b);
    }

    #[test]
    fn mmap_load_matches_owned_l2b_loader() {
        let owned = l2b_load("minibwa/chrM-human.l2b").expect("load owned l2b");
        let mapped = l2b_load_mmap("minibwa/chrM-human.l2b", 0).expect("load mmap l2b");
        assert_eq!(mapped.tot_len, owned.tot_len);
        assert_eq!(mapped.n_ctg, owned.n_ctg);
        assert_eq!(mapped.ctg, owned.ctg);
        assert_eq!(mapped.ambi, owned.ambi);
        assert_eq!(mapped.mask, owned.mask);
        assert_eq!(mapped.pac, owned.pac);
        assert_eq!(mapped.cat_name, owned.cat_name);
        assert_eq!(mapped.cat_comm, owned.cat_comm);
        #[cfg(all(unix, not(target_arch = "wasm32"), target_endian = "little"))]
        {
            assert!(mapped.pac.is_mapped());
        }
    }

    #[test]
    fn public_file_helpers_stop_paths_at_embedded_nul_like_c() {
        let dir =
            std::env::temp_dir().join(format!("minibwa-rs-l2bit-api-nul-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fasta = dir.join("in.fa");
        let l2b_path = dir.join("out.l2b");
        let pac_path = dir.join("out.pac");
        let meth_pac_path = dir.join("out.meth.pac");
        std::fs::write(&fasta, b">ctg\nACGTACGT\n").expect("write fasta");

        let fasta_arg = format!("{}\0hidden", fasta.to_string_lossy());
        let l2b_arg = format!("{}\0hidden", l2b_path.to_string_lossy());
        let pac_arg = format!("{}\0hidden", pac_path.to_string_lossy());
        let meth_pac_arg = format!("{}\0hidden", meth_pac_path.to_string_lossy());

        let l2b = l2b_import(fasta_arg, 11).expect("import NUL-suffixed FASTA path");
        assert_eq!(l2b_save(l2b_arg.clone(), &l2b), 0);
        assert!(l2b_load(l2b_arg).is_some());
        assert_eq!(l2b_save_pac(pac_arg, &l2b, 1), 0);
        assert_eq!(l2b_save_pac_meth(meth_pac_arg, &l2b, 1), 0);
        assert!(l2b_path.exists());
        assert!(pac_path.exists());
        assert!(meth_pac_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_magic_only_l2b() {
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-magic-only-l2b-{}.l2b",
            std::process::id()
        ));
        std::fs::write(&path, L2B_MAGIC).unwrap();
        assert!(l2b_load(&path).is_none());
        assert!(l2b_load_mmap(&path, 0).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(feature = "validateinput")]
    #[test]
    fn validateinput_rejects_out_of_range_ambiguity() {
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-bad-l2b-interval-{}.l2b",
            std::process::id()
        ));
        let mut l2b = l2b_t::default();
        l2b_add_seq(&mut l2b, 4, &[0, 1, 2, 3], "ctg", None, &mut 11);
        l2b.ambi.push(l2b_intv_t { st: 3, en: 5 });
        l2b.n_ambi = 1;
        assert_eq!(l2b_save(&path, &l2b), 0);
        assert!(l2b_load(&path).is_none());
        assert!(l2b_load_mmap(&path, 0).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(feature = "validateinput")]
    #[test]
    fn validateinput_rejects_truncated_reference_fastq_quality() {
        let path = std::env::temp_dir().join(format!(
            "minibwa-rs-bad-reference-quality-{}.fq",
            std::process::id()
        ));
        std::fs::write(&path, b"@ctg\nACTG\n+\n!!!\n").unwrap();
        let err = try_l2b_import(&path, 11).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn getseq_rejects_an_undersized_buffer() {
        let mut l2b = l2b_t::default();
        l2b_add_seq(&mut l2b, 4, &[0, 1, 2, 3], "ctg", None, &mut 11);
        let mut out = [u8::MAX; 3];
        assert_eq!(l2b_getseq(&l2b, 0, 0, 4, &mut out), -1);
        assert_eq!(out, [u8::MAX; 3]);
    }

    #[test]
    fn intv2cid_handles_forward_reverse_and_invalid_real_chrM_ranges() {
        let l2b = l2b_load("minibwa/chrM-human.l2b").expect("load chrM-human.l2b");
        let mut cst = -1;
        let mut rev = -1;
        assert_eq!(l2b_intv2cid(&l2b, 10, 20, &mut cst, &mut rev), 0);
        assert_eq!(cst, 10);
        assert_eq!(rev, 0);

        let st = l2b.tot_len * 2 - 20;
        let en = l2b.tot_len * 2 - 10;
        assert_eq!(l2b_intv2cid(&l2b, st, en, &mut cst, &mut rev), 0);
        assert_eq!(cst, 10);
        assert_eq!(rev, 1);

        assert_eq!(
            l2b_intv2cid(&l2b, l2b.tot_len - 1, l2b.tot_len + 1, &mut cst, &mut rev),
            -2
        );
        assert_eq!(
            l2b_intv2cid(&l2b, 0, l2b.tot_len * 2 + 1, &mut cst, &mut rev),
            -3
        );
    }

    #[test]
    fn pos2cid_returns_minus_one_for_positions_outside_contigs() {
        let l2b = l2b_t {
            n_ctg: 2,
            ctg: vec![
                l2b_ctg_t {
                    name: "a".into(),
                    comm: None,
                    len: 10,
                    off: 0,
                },
                l2b_ctg_t {
                    name: "b".into(),
                    comm: None,
                    len: 5,
                    off: 10,
                },
            ],
            ..Default::default()
        };
        let mut cst = -1;
        assert_eq!(l2b_pos2cid(&l2b, -1, 1, &mut cst), -1);
        assert_eq!(l2b_pos2cid(&l2b, 15, 1, &mut cst), -1);
        assert_eq!(l2b_pos2cid(&l2b, 8, 4, &mut cst), -1);
        assert_eq!(l2b_pos2cid(&l2b, 10, 5, &mut cst), 1);
        assert_eq!(cst, 0);
    }

    #[test]
    fn pos2cid_empty_contig_list_returns_minus_one() {
        let l2b = l2b_t::default();
        let mut cst = -1;
        assert_eq!(l2b_pos2cid(&l2b, 0, 1, &mut cst), -1);
        assert_eq!(cst, -1);
    }

    #[test]
    fn save_pac_emits_expected_small_packed_sequence() {
        let mut l2b = l2b_t::default();
        let mut seq = b"ACGTAC".to_vec();
        let mut rng = 11;
        l2b_format_seq(seq.len() as u64, &mut seq, &mut rng);
        l2b_add_seq(&mut l2b, seq.len() as u64, &seq, "s", None, &mut rng);
        l2b_collate_str(&mut l2b);
        let path = std::env::temp_dir().join("minibwa-rs-small.pac");
        assert_eq!(l2b_save_pac(&path, &l2b, 0), 0);
        let bytes = std::fs::read(&path).expect("read pac");
        let _ = std::fs::remove_file(&path);
        assert_eq!(bytes, vec![0x1b, 0x10, 2]);
    }

    #[cfg(unix)]
    #[test]
    fn saves_report_post_open_write_errors() {
        if !std::path::Path::new("/dev/full").exists() {
            return;
        }
        let mut l2b = l2b_t::default();
        let mut seq = b"ACGTAC".to_vec();
        let mut rng = 11;
        l2b_format_seq(seq.len() as u64, &mut seq, &mut rng);
        l2b_add_seq(&mut l2b, seq.len() as u64, &seq, "s", Some(b"c"), &mut rng);
        l2b_collate_str(&mut l2b);

        assert!(try_l2b_save("/dev/full", &l2b).is_err());
        assert_eq!(l2b_save("/dev/full", &l2b), -1);
        assert!(try_l2b_save_pac("/dev/full", &l2b, 1).is_err());
        assert_eq!(l2b_save_pac("/dev/full", &l2b, 1), -1);
        assert!(try_l2b_save_pac_meth("/dev/full", &l2b, 1).is_err());
        assert_eq!(l2b_save_pac_meth("/dev/full", &l2b, 1), -1);
    }

    #[test]
    fn import_reads_real_gzipped_chrM_fasta() {
        let imported =
            l2b_import("minibwa/test/chrM-human.fa.gz", 11).expect("import gzipped FASTA");
        let loaded = l2b_load("minibwa/chrM-human.l2b").expect("load chrM-human.l2b");
        assert_eq!(imported.n_ctg, loaded.n_ctg);
        assert_eq!(imported.ctg[0].name, loaded.ctg[0].name);
        assert_eq!(imported.ctg[0].len, loaded.ctg[0].len);
        assert_eq!(imported.tot_len, loaded.tot_len);
        let mut imported_seq = vec![0; 64];
        let mut loaded_seq = vec![0; 64];
        l2b_getseq(&imported, 0, 0, 64, &mut imported_seq);
        l2b_getseq(&loaded, 0, 0, 64, &mut loaded_seq);
        assert_eq!(imported_seq, loaded_seq);
    }

    #[test]
    fn non_utf8_contig_names_and_comments_are_kept_raw() {
        let dir =
            std::env::temp_dir().join(format!("minibwa-rs-l2b-raw-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fasta = dir.join("ref.fa");
        std::fs::write(&fasta, b">chr\xe9 c\xffmm\nACGT\n").expect("write FASTA");
        let l2b = l2b_import(&fasta, 11).expect("import FASTA");
        assert_eq!(l2b.ctg[0].name, b"chr\xe9");
        assert_eq!(l2b.ctg[0].comm.as_deref(), Some(&b"c\xffmm"[..]));

        let saved = dir.join("ref.l2b");
        assert_eq!(l2b_save(&saved, &l2b), 0);
        let loaded = l2b_load(&saved).expect("reload l2b");
        assert_eq!(loaded.ctg[0].name, b"chr\xe9");
        assert_eq!(loaded.ctg[0].comm.as_deref(), Some(&b"c\xffmm"[..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_accepts_fastq_and_preserves_non_newline_sequence_bytes() {
        let path =
            std::env::temp_dir().join(format!("minibwa-rs-l2b-fastq-{}.fq", std::process::id()));
        std::fs::write(&path, b"@ctg comment\nAC GT\n+\n!!!!!\n").expect("write FASTQ");
        let l2b = l2b_import(&path, 11).expect("import FASTQ");
        let _ = std::fs::remove_file(&path);

        assert_eq!(l2b.n_ctg, 1);
        assert_eq!(l2b.ctg[0].name, b"ctg");
        assert_eq!(l2b.ctg[0].comm.as_deref(), Some(&b"comment"[..]));
        assert_eq!(l2b.ctg[0].len, 5);
        assert_eq!(l2b.cat_name, b"ctg\0");
        assert_eq!(l2b.cat_comm, b"comment\0");

        let mut seq = vec![0; 5];
        assert_eq!(l2b_getseq(&l2b, 0, 0, 5, &mut seq), 5);
        assert_eq!(seq[0], 0);
        assert_eq!(seq[1], 1);
        assert_eq!(seq[3], 2);
        assert_eq!(seq[4], 3);
        assert_eq!(seq[2], 4);
    }

    #[test]
    fn contig_ends_preserve_ambiguous_and_masked_runs_on_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa-rs-l2b-trailing-runs-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let input = dir.join("in.fa");
        let saved = dir.join("saved.l2b");
        std::fs::write(&input, b">first\nACGnn\n>second\nN\n>third\nACgt\n").expect("write FASTA");

        let imported = try_l2b_import(&input, 11).expect("import reference");
        try_l2b_save(&saved, &imported).expect("save reference");
        let loaded = l2b_load(&saved).expect("read reference");
        std::fs::remove_dir_all(&dir).expect("remove temp dir");

        assert_eq!(
            loaded.ambi,
            [l2b_intv_t { st: 3, en: 5 }, l2b_intv_t { st: 5, en: 6 }]
        );
        assert_eq!(
            loaded.mask,
            [l2b_intv_t { st: 3, en: 5 }, l2b_intv_t { st: 8, en: 10 }]
        );
        let mut first = [0; 5];
        assert_eq!(l2b_getseq(&loaded, 0, 0, 5, &mut first), 5);
        assert_eq!(first, [0, 1, 2, 4, 4]);
        let mut second = [0; 1];
        assert_eq!(l2b_getseq(&loaded, 1, 0, 1, &mut second), 1);
        assert_eq!(second, [4]);
    }

    #[test]
    fn import_and_save_preserve_raw_non_utf8_metadata_bytes() {
        let dir =
            std::env::temp_dir().join(format!("minibwa-rs-l2b-raw-meta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let input = dir.join("in.fa");
        let saved = dir.join("saved.l2b");
        let resaved = dir.join("resaved.l2b");
        std::fs::write(&input, b">ctg\xff comm\xfe\nACGT\n").expect("write FASTA");

        let l2b = l2b_import(&input, 3).expect("import raw metadata FASTA");
        assert_eq!(l2b.cat_name, b"ctg\xff\0");
        assert_eq!(l2b.cat_comm, b"comm\xfe\0");
        assert_eq!(l2b_save(&saved, &l2b), 0);
        let loaded = l2b_load(&saved).expect("reload raw metadata l2b");
        assert_eq!(loaded.cat_name, b"ctg\xff\0");
        assert_eq!(loaded.cat_comm, b"comm\xfe\0");
        assert_eq!(l2b_save(&resaved, &loaded), 0);
        assert_eq!(
            std::fs::read(&saved).expect("read saved l2b"),
            std::fs::read(&resaved).expect("read resaved l2b")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_metadata_uses_c_isspace_and_nul_truncation() {
        let path =
            std::env::temp_dir().join(format!("minibwa-rs-l2b-nul-meta-{}", std::process::id()));
        std::fs::write(&path, b">ctg\x01raw\0hidden comment\0tail\nACGT\n").expect("write FASTA");

        let l2b = l2b_import(&path, 3).expect("import raw metadata FASTA");
        let _ = std::fs::remove_file(&path);

        assert_eq!(l2b.n_ctg, 1);
        assert_eq!(l2b.cat_name, b"ctg\x01raw\0");
        assert_eq!(l2b.cat_comm, b"comment\0");
        assert_eq!(l2b.ctg[0].name, b"ctg\x01raw");
        assert_eq!(l2b.ctg[0].comm.as_deref(), Some(&b"comment"[..]));
    }

    #[test]
    fn add_collate_and_save_use_c_string_boundaries() {
        let dir =
            std::env::temp_dir().join(format!("minibwa-rs-l2b-cstr-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let saved = dir.join("saved.l2b");
        let mut l2b = l2b_t::default();
        let mut seq = b"ACGT".to_vec();
        let mut rng = 3;
        l2b_format_seq(seq.len() as u64, &mut seq, &mut rng);
        l2b_add_seq(
            &mut l2b,
            seq.len() as u64,
            &seq,
            "ctg\0hidden",
            Some(&b"comment\0hidden"[..]),
            &mut rng,
        );
        assert_eq!(l2b.ctg[0].name, b"ctg");
        assert_eq!(l2b.ctg[0].comm.as_deref(), Some(&b"comment"[..]));
        l2b_collate_str(&mut l2b);
        assert_eq!(l2b.cat_name, b"ctg\0");
        assert_eq!(l2b.cat_comm, b"comment\0");

        let mut manual = l2b.clone();
        manual.cat_name.clear();
        manual.cat_comm.clear();
        manual.ctg[0].name = b"ctg\0hidden".to_vec();
        manual.ctg[0].comm = Some(b"comment\0hidden".to_vec());
        assert_eq!(l2b_save(&saved, &manual), 0);
        let loaded = l2b_load(&saved).expect("reload manual l2b");
        assert_eq!(loaded.cat_name, b"ctg\0");
        assert_eq!(loaded.cat_comm, b"comment\0");
        assert_eq!(loaded.ctg[0].name, b"ctg");
        assert_eq!(loaded.ctg[0].comm.as_deref(), Some(&b"comment"[..]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn methylation_interval_and_sequence_conversion_match_rules() {
        let l2b = l2b_load("minibwa/chrM-human.l2b").expect("load chrM-human.l2b");
        let mut cst = -1;
        let mut rev = -1;
        let mut mt = l2b_meth_t::L2B_METH_NONE;
        assert_eq!(
            l2b_intv2cid_meth(&l2b, 0, 10, &mut mt, &mut cst, &mut rev),
            0
        );
        assert_eq!(mt, l2b_meth_t::L2B_METH_C2T);
        assert_eq!(cst, 0);
        assert_eq!(rev, 0);
        assert_eq!(
            l2b_intv2cid_meth(
                &l2b,
                l2b.tot_len,
                l2b.tot_len + 10,
                &mut mt,
                &mut cst,
                &mut rev
            ),
            0
        );
        assert_eq!(mt, l2b_meth_t::L2B_METH_G2A);
        assert_eq!(rev, 0);
        assert_eq!(
            l2b_intv2cid_meth(
                &l2b,
                l2b.tot_len * 3,
                l2b.tot_len * 3 + 10,
                &mut mt,
                &mut cst,
                &mut rev
            ),
            0
        );
        assert_eq!(mt, l2b_meth_t::L2B_METH_C2T);
        assert_eq!(rev, 1);
        assert_eq!(
            l2b_meth_rev(l2b_meth_t::L2B_METH_C2T),
            l2b_meth_t::L2B_METH_G2A
        );

        let mut seq = vec![0; 16];
        l2b_getseq_meth(&l2b, 0, 0, 16, l2b_meth_t::L2B_METH_C2T, &mut seq);
        assert!(!seq.contains(&1));
        l2b_getseq_meth(&l2b, 0, 0, 16, l2b_meth_t::L2B_METH_G2A, &mut seq);
        assert!(!seq.contains(&2));
    }

    #[test]
    fn save_pac_meth_emits_expected_small_packed_sequence() {
        let mut l2b = l2b_t::default();
        let mut seq = b"ACGT".to_vec();
        let mut rng = 3;
        l2b_format_seq(seq.len() as u64, &mut seq, &mut rng);
        l2b_add_seq(&mut l2b, seq.len() as u64, &seq, "s", None, &mut rng);
        let path = std::env::temp_dir().join("minibwa-rs-small-meth.pac");
        assert_eq!(l2b_save_pac_meth(&path, &l2b, 1), 0);
        let bytes = std::fs::read(&path).expect("read meth pac");
        let _ = std::fs::remove_file(&path);
        assert_eq!(bytes, vec![0x3b, 0x13, 0x3b, 0x13, 0, 0]);
    }
}
