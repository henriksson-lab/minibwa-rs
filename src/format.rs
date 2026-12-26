#![allow(unused_variables, dead_code, non_snake_case)]

use crate::bseq::mb_bseq1_t;
use crate::diag::{diagln, Diag, LEVEL_ERROR};
use crate::kommon::{kom_sprintf_arg, kom_sprintf_lite, kstring_t, KOM_COMP_TABLE};
use crate::l2bit::l2b_t;
use crate::options::{mb_opt_t, MB_F_2ND_SEQ, MB_F_COPY_COMMENT, MB_F_PAF, MB_F_SUPP_SOFT};
use crate::pe::{mb_hit_buf_t, mb_hit_t};

const MB_CIGAR_STR: &[u8] = b"MIDNSHP=XB";

#[inline(always)]
fn append_bytes(s: &mut kstring_t, bytes: &[u8]) {
    let end = s.l + bytes.len();
    if end > s.s.len() {
        s.s.resize(end, 0);
        s.m = s.s.len();
    }
    s.s[s.l..end].copy_from_slice(bytes);
    s.l = end;
}

#[inline(always)]
fn append_str(s: &mut kstring_t, text: &str) {
    append_bytes(s, text.as_bytes());
}

#[inline(always)]
fn cstr_len(bytes: &[u8]) -> usize {
    bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())
}

#[inline(always)]
fn append_cstr_bytes(s: &mut kstring_t, bytes: &[u8]) {
    append_bytes(s, &bytes[..cstr_len(bytes)]);
}

#[inline(always)]
fn append_cstr_str<S: AsRef<[u8]> + ?Sized>(s: &mut kstring_t, text: &S) {
    append_cstr_bytes(s, text.as_ref());
}

#[inline(always)]
fn cstr_str(text: &str) -> &str {
    &text[..cstr_len(text.as_bytes())]
}

#[inline(always)]
fn append_byte(s: &mut kstring_t, byte: u8) {
    let end = s.l + 1;
    if end > s.s.len() {
        s.s.resize(end, 0);
        s.m = s.s.len();
    }
    s.s[s.l] = byte;
    s.l = end;
}

#[inline(always)]
fn append_u64(s: &mut kstring_t, mut value: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    append_bytes(s, &buf[i..]);
}

#[inline(always)]
fn append_i64(s: &mut kstring_t, value: i64) {
    if value < 0 {
        append_byte(s, b'-');
        append_u64(s, value.unsigned_abs());
    } else {
        append_u64(s, value as u64);
    }
}

#[inline(always)]
fn append_i32(s: &mut kstring_t, value: i32) {
    append_i64(s, value as i64);
}

fn append_extra_tag(s: &mut kstring_t, p: &crate::pe::mb_extra_ptr_t) {
    for &w in p.cigar_all().iter().skip(p.n_cigar as usize) {
        for b in w.to_le_bytes() {
            if b == 0 {
                return;
            }
            append_byte(s, b);
        }
    }
}

/// NM: upstream's `blen - mlen + n_ambi`, plus substitutions that score as
/// 0 (`-B 0`), which upstream misses (UPSTREAM_BUGS A8).
fn mb_edit_distance(p: &mb_hit_t) -> i32 {
    let extra = p.p.as_ref().unwrap();
    p.blen - p.mlen + extra.n_ambi() as i32 + extra.n_mis0 as i32
}

/// Original C static function `write_tags` from `minibwa/format.c:13`.
pub fn write_tags(s: &mut kstring_t, p: &mb_hit_t) {
    let extra = p.p.as_ref().unwrap();
    let nm = mb_edit_distance(p);
    append_bytes(s, b"\tNM:i:");
    append_i32(s, nm);
    append_bytes(s, b"\tAS:i:");
    append_i32(s, extra.dp_score);
    append_bytes(s, b"\tms:i:");
    append_i32(s, extra.dp_max0);
    append_bytes(s, b"\tmd:i:");
    append_i32(s, extra.dp_max - extra.dp_max2);
}

/// Original C global function `mb_fmt_paf` from `minibwa/format.c:19`.
pub fn mb_fmt_paf(
    s: &mut kstring_t,
    l2b: &l2b_t,
    t: &mb_bseq1_t,
    p: Option<&mb_hit_t>,
    opt_flag: u64,
    n_seg: i32,
    seg_idx: i32,
) {
    append_cstr_str(s, &t.name);
    if n_seg > 1 && seg_idx >= 0 {
        append_byte(s, b'/');
        append_i32(s, seg_idx + 1);
    }
    append_byte(s, b'\t');
    append_i64(s, t.l_seq as i64);
    let Some(p) = p else {
        append_bytes(s, b"\t*\t*\t*\t*\t*\t*\t*\t0\t0\t0\n");
        return;
    };
    let ctg = &l2b.ctg[p.tid as usize];
    append_byte(s, b'\t');
    append_i32(s, p.qs);
    append_byte(s, b'\t');
    append_i32(s, p.qe);
    append_byte(s, b'\t');
    append_byte(s, if p.rev() != 0 { b'-' } else { b'+' });
    append_byte(s, b'\t');
    append_cstr_str(s, &ctg.name);
    append_byte(s, b'\t');
    append_i64(s, ctg.len as i64);
    append_byte(s, b'\t');
    append_i64(s, p.ts);
    append_byte(s, b'\t');
    append_i64(s, p.te);
    append_byte(s, b'\t');
    append_i32(s, p.mlen);
    append_byte(s, b'\t');
    append_i32(s, p.blen);
    append_byte(s, b'\t');
    append_i32(s, p.mapq);
    append_bytes(s, b"\ttp:A:");
    append_byte(s, if p.parent == p.id { b'P' } else { b'S' });
    append_bytes(s, b"\ts1:i:");
    append_i32(s, p.score);
    append_bytes(s, b"\tcm:i:");
    append_i32(s, p.cnt);
    if p.parent == p.id {
        append_bytes(s, b"\ts2:i:");
        append_i32(s, if p.subsc >= 0 { p.subsc } else { 0 });
    }
    if let Some(extra) = &p.p {
        write_tags(s, p);
        if extra.n_cigar > 0 {
            append_bytes(s, b"\tcg:Z:");
            for &c in extra.cigar().iter().take(extra.n_cigar as usize) {
                append_i32(s, (c >> 4) as i32);
                append_byte(s, MB_CIGAR_STR[(c & 0xf) as usize]);
            }
        }
        if extra.cs() != 0 {
            append_byte(s, b'\t');
            append_extra_tag(s, extra);
        }
    }
    if (opt_flag & MB_F_COPY_COMMENT) != 0 {
        if let Some(comment) = &t.comment {
            append_byte(s, b'\t');
            append_cstr_bytes(s, comment.as_bytes());
        }
    }
    append_byte(s, b'\n');
}

/// Original C static function `mb_escape` from `minibwa/format.c:52`.
pub fn mb_escape<S: AsRef<[u8]> + ?Sized>(s: &S) -> Vec<u8> {
    let b = s.as_ref();
    let b = &b[..cstr_len(b)];
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 1;
            if i < b.len() {
                match b[i] {
                    b't' => out.push(b'\t'),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b'\\' => out.push(b'\\'),
                    _ => {}
                }
            }
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    out
}

/// Original C static function `sam_write_rg_line` from `minibwa/format.c:66`.
pub fn sam_write_rg_line(str_: &mut kstring_t, s: Option<&[u8]>) -> i32 {
    match write_rg_line(str_, s) {
        Ok(_) => 0,
        Err(error) => {
            report_rg_error(error);
            -1
        }
    }
}

fn report_rg_error(error: &str) {
    let diag = Diag::process();
    diagln!(diag, LEVEL_ERROR, "{error}");
}

/// Write the escaped read-group line. On failure, returns the C diagnostic,
/// which the caller reports at the error verbosity level.
fn write_rg_line(str_: &mut kstring_t, s: Option<&[u8]>) -> Result<Option<Vec<u8>>, &'static str> {
    let Some(s) = s else {
        return Ok(None);
    };
    let s = &s[..cstr_len(s)];
    if !s.starts_with(b"@RG") {
        return Err("[ERROR] the read group line is not started with @RG");
    }
    if s.contains(&b'\t') {
        return Err(
            "[ERROR] the read group line contained literal <tab> characters -- replace with escaped tabs: \\t",
        );
    }
    let rg_line = mb_escape(s);
    let Some(id_start0) = rg_line.windows(4).position(|w| w == b"\tID:") else {
        return Err("[ERROR] no ID within the read group line");
    };
    let id_start = id_start0 + 4;
    let id_end = rg_line[id_start..]
        .iter()
        .position(|&c| c == b'\t' || c == b'\n')
        .map(|x| id_start + x)
        .unwrap_or(rg_line.len());
    if id_end - id_start + 1 > 256 {
        return Err("[ERROR] @RG:ID is longer than 255 characters");
    }
    append_cstr_bytes(str_, &rg_line);
    append_byte(str_, b'\n');
    let id = &rg_line[id_start..id_end];
    Ok((!id.is_empty()).then(|| id.to_vec()))
}

/// Original C global function `mb_fmt_sam_hdr` from `minibwa/format.c:101`.
pub fn mb_fmt_sam_hdr(
    str_: &mut kstring_t,
    idx: Option<&l2b_t>,
    rg: Option<&[u8]>,
    ver: Option<&str>,
    argv: &[&[u8]],
) -> i32 {
    match mb_fmt_sam_hdr_with_rg(str_, idx, rg, ver, argv) {
        Ok(_) => 0,
        Err(error) => {
            report_rg_error(error);
            -1
        }
    }
}

pub(crate) fn mb_fmt_sam_hdr_with_rg(
    str_: &mut kstring_t,
    idx: Option<&l2b_t>,
    rg: Option<&[u8]>,
    ver: Option<&str>,
    argv: &[&[u8]],
) -> Result<Option<Vec<u8>>, &'static str> {
    str_.l = 0;
    kom_sprintf_lite(str_, "@HD\tVN:1.6\tSO:unsorted\tGO:query\n", &[]);
    if let Some(idx) = idx {
        for ctg in &idx.ctg[..idx.n_ctg as usize] {
            append_bytes(str_, b"@SQ\tSN:");
            append_cstr_str(str_, &ctg.name);
            append_bytes(str_, b"\tLN:");
            append_i64(str_, ctg.len as i64);
            append_byte(str_, b'\n');
        }
    }
    let rg_id = write_rg_line(str_, rg);
    kom_sprintf_lite(str_, "@PG\tID:minibwa\tPN:minibwa", &[]);
    if let Some(ver) = ver {
        kom_sprintf_lite(str_, "\tVN:%s", &[kom_sprintf_arg::s(ver)]);
    }
    if argv.len() > 1 {
        kom_sprintf_lite(str_, "\tCL:minibwa", &[]);
        for arg in argv {
            append_byte(str_, b' ');
            append_cstr_bytes(str_, arg);
        }
    }
    kom_sprintf_lite(str_, "\n", &[]);
    rg_id
}

/// Original C static function `str_enlarge` from `minibwa/format.c:125`.
pub fn str_enlarge(s: &mut kstring_t, l: i32) {
    crate::kommon::str_enlarge((), s, l);
}

/// Original C static function `str_copy` from `minibwa/format.c:134`.
pub fn str_copy(s: &mut kstring_t, st: &[u8], en: usize) {
    str_enlarge(s, en as i32);
    let end = s.l + en;
    s.s[s.l..end].copy_from_slice(&st[..en]);
    s.l = end;
}

/// Original C static function `sam_write_sq` from `minibwa/format.c:141`.
pub fn sam_write_sq(s: &mut kstring_t, seq: &[u8], l: i32, rev: i32, comp: i32) {
    let l = l as usize;
    if rev != 0 {
        str_enlarge(s, l as i32);
        let start = s.l;
        for i in 0..l {
            let c = seq[l - 1 - i];
            s.s[start + i] = if c < 128 && comp != 0 {
                KOM_COMP_TABLE[c as usize]
            } else {
                c
            };
        }
        s.l += l;
    } else {
        str_copy(s, seq, l);
    }
}

/// Original C static function `get_sam_pri` from `minibwa/format.c:154`.
pub fn get_sam_pri(n_hit: i32, hit: &[mb_hit_t]) -> Option<&mb_hit_t> {
    for h in hit.iter().take(n_hit as usize) {
        if h.sam_pri() != 0 {
            return Some(h);
        }
    }
    assert_eq!(n_hit, 0);
    None
}

/// Original C static function `write_sam_cigar` from `minibwa/format.c:164`.
pub fn write_sam_cigar(
    s: &mut kstring_t,
    sam_flag: i32,
    in_tag: i32,
    qlen: i32,
    r: &mb_hit_t,
    opt_flag: u64,
) {
    let Some(extra) = &r.p else {
        kom_sprintf_lite(s, "*", &[]);
        return;
    };
    let clip_len0 = if r.rev() != 0 { qlen - r.qe } else { r.qs };
    let clip_len1 = if r.rev() != 0 { r.qs } else { qlen - r.qe };
    if in_tag != 0 {
        let clip_char = if ((sam_flag & 0x800) != 0
            || ((sam_flag & 0x100) != 0 && (opt_flag & MB_F_2ND_SEQ) != 0))
            && (opt_flag & MB_F_SUPP_SOFT) == 0
        {
            5
        } else {
            4
        };
        kom_sprintf_lite(s, "\tCG:B:I", &[]);
        if clip_len0 != 0 {
            kom_sprintf_lite(
                s,
                ",%u",
                &[kom_sprintf_arg::u((clip_len0 as u32) << 4 | clip_char)],
            );
        }
        for &c in extra.cigar().iter().take(extra.n_cigar as usize) {
            kom_sprintf_lite(s, ",%u", &[kom_sprintf_arg::u(c)]);
        }
        if clip_len1 != 0 {
            kom_sprintf_lite(
                s,
                ",%u",
                &[kom_sprintf_arg::u((clip_len1 as u32) << 4 | clip_char)],
            );
        }
    } else {
        let clip_char = if ((sam_flag & 0x800) != 0
            || ((sam_flag & 0x100) != 0 && (opt_flag & MB_F_2ND_SEQ) != 0))
            && (opt_flag & MB_F_SUPP_SOFT) == 0
        {
            'H' as i32
        } else {
            'S' as i32
        };
        assert!(clip_len0 < qlen && clip_len1 < qlen);
        if clip_len0 != 0 {
            kom_sprintf_lite(
                s,
                "%d%c",
                &[kom_sprintf_arg::d(clip_len0), kom_sprintf_arg::c(clip_char)],
            );
        }
        for &c in extra.cigar().iter().take(extra.n_cigar as usize) {
            kom_sprintf_lite(
                s,
                "%d%c",
                &[
                    kom_sprintf_arg::d((c >> 4) as i32),
                    kom_sprintf_arg::c(MB_CIGAR_STR[(c & 0xf) as usize] as i32),
                ],
            );
        }
        if clip_len1 != 0 {
            kom_sprintf_lite(
                s,
                "%d%c",
                &[kom_sprintf_arg::d(clip_len1), kom_sprintf_arg::c(clip_char)],
            );
        }
    }
}

/// Original C global function `mb_fmt_sam` from `minibwa/format.c:192`.
pub fn mb_fmt_sam(
    km: (),
    s: &mut kstring_t,
    l2b: &l2b_t,
    t: &mb_bseq1_t,
    n_seg: i32,
    n_hit: &[i32],
    hit: &[mb_hit_buf_t],
    hit_idx: i32,
    opt: &mb_opt_t,
    seg_idx: i32,
    mate_qlen: i32,
) {
    mb_fmt_sam_with_rg(
        km, s, l2b, t, n_seg, n_hit, hit, hit_idx, opt, seg_idx, mate_qlen, None,
    )
}

/// Format a SAM record for an explicitly selected read group.
pub fn mb_fmt_sam_with_rg(
    km: (),
    s: &mut kstring_t,
    l2b: &l2b_t,
    t: &mb_bseq1_t,
    n_seg: i32,
    n_hit: &[i32],
    hit: &[mb_hit_buf_t],
    hit_idx: i32,
    opt: &mb_opt_t,
    seg_idx: i32,
    mate_qlen: i32,
    rg_id: Option<&[u8]>,
) {
    assert!(n_seg == 1 || n_seg == 2);
    let n_h = n_hit[seg_idx as usize];
    let h = &hit[seg_idx as usize];
    let r = if n_h > 0 && hit_idx < n_h && hit_idx >= 0 {
        Some(&h[hit_idx as usize])
    } else {
        None
    };
    let r_next = if n_seg > 1 {
        let next_sid = ((seg_idx + 1) % n_seg) as usize;
        get_sam_pri(n_hit[next_sid], &hit[next_sid])
    } else {
        None
    };
    let r_prev = r_next;

    append_cstr_str(s, &t.name);
    let mut flag = if n_seg > 1 { 0x1 } else { 0x0 };
    if let Some(r) = r {
        if r.rev() != 0 {
            flag |= 0x10;
        }
        if r.parent != r.id {
            flag |= 0x100;
        } else if r.sam_pri() == 0 {
            flag |= 0x800;
        }
    } else {
        flag |= 0x4;
    }
    if n_seg > 1 {
        if r.is_some_and(|x| x.proper_pair() != 0) {
            flag |= 0x2;
        }
        if seg_idx == 0 {
            flag |= 0x40;
        } else if seg_idx == n_seg - 1 {
            flag |= 0x80;
        }
        if let Some(next) = r_next {
            if next.rev() != 0 {
                flag |= 0x20;
            }
        } else {
            flag |= 0x8;
        }
    }
    kom_sprintf_lite(s, "\t%d", &[kom_sprintf_arg::d(flag)]);

    // Positions are i64: upstream prints `int64_t` with `%d`, truncating POS,
    // PNEXT, SA and XA on contigs longer than 2^31 bp (UPSTREAM_BUGS.md A10).
    let mut this_tid = -1i32;
    let mut this_pos = -1i64;
    if let Some(r) = r {
        this_tid = r.tid as i32;
        this_pos = r.ts;
        append_byte(s, b'\t');
        append_cstr_str(s, &l2b.ctg[r.tid as usize].name);
        append_byte(s, b'\t');
        append_i64(s, r.ts + 1);
        append_byte(s, b'\t');
        append_i32(s, r.mapq);
        append_byte(s, b'\t');
        write_sam_cigar(s, flag, 0, t.l_seq as i32, r, opt.flag);
    } else if let Some(prev) = r_prev {
        this_tid = prev.tid as i32;
        this_pos = prev.ts;
        append_byte(s, b'\t');
        append_cstr_str(s, &l2b.ctg[this_tid as usize].name);
        append_byte(s, b'\t');
        append_i64(s, this_pos + 1);
        append_bytes(s, b"\t0\t*");
    } else {
        kom_sprintf_lite(s, "\t*\t0\t0\t*", &[]);
    }

    if n_seg > 1 {
        let mut tlen = 0i64;
        if this_tid >= 0 {
            if let Some(next) = r_next {
                if this_tid as i64 == next.tid {
                    if let Some(r) = r {
                        let this_pos5 = if r.rev() != 0 { r.te - 1 } else { this_pos };
                        let next_pos5 = if next.rev() != 0 {
                            next.te - 1
                        } else {
                            next.ts
                        };
                        tlen = next_pos5 - this_pos5;
                    }
                    kom_sprintf_lite(s, "\t=\t", &[]);
                } else {
                    append_byte(s, b'\t');
                    append_cstr_str(s, &l2b.ctg[next.tid as usize].name);
                    append_byte(s, b'\t');
                }
                append_i64(s, next.ts + 1);
                append_byte(s, b'\t');
            } else {
                let primary = get_sam_pri(n_h, h).expect("mapped segment has a SAM primary");
                append_byte(s, b'\t');
                if this_tid as i64 == primary.tid {
                    append_byte(s, b'=');
                } else {
                    append_cstr_str(s, &l2b.ctg[primary.tid as usize].name);
                }
                append_byte(s, b'\t');
                append_i64(s, primary.ts + 1);
                append_byte(s, b'\t');
            }
        } else if let Some(next) = r_next {
            append_byte(s, b'\t');
            append_cstr_str(s, &l2b.ctg[next.tid as usize].name);
            append_byte(s, b'\t');
            append_i64(s, next.ts + 1);
            append_byte(s, b'\t');
        } else {
            kom_sprintf_lite(s, "\t*\t0\t", &[]);
        }
        if tlen > 0 {
            tlen += 1;
        } else if tlen < 0 {
            tlen -= 1;
        }
        append_i64(s, tlen);
        append_byte(s, b'\t');
    } else {
        kom_sprintf_lite(s, "\t*\t0\t0\t", &[]);
    }

    let seq = &t.seq[..];
    if let Some(r) = r {
        if (flag & 0x900) == 0 || (opt.flag & MB_F_SUPP_SOFT) != 0 {
            sam_write_sq(s, seq, t.l_seq as i32, r.rev() as i32, r.rev() as i32);
            kom_sprintf_lite(s, "\t", &[]);
            if let Some(qual) = &t.qual {
                sam_write_sq(s, qual.as_bytes(), t.l_seq as i32, r.rev() as i32, 0);
            } else {
                kom_sprintf_lite(s, "*", &[]);
            }
        } else if (flag & 0x100) != 0 && (opt.flag & MB_F_2ND_SEQ) == 0 {
            kom_sprintf_lite(s, "*\t*", &[]);
        } else {
            sam_write_sq(
                s,
                &seq[r.qs as usize..],
                r.qe - r.qs,
                r.rev() as i32,
                r.rev() as i32,
            );
            kom_sprintf_lite(s, "\t", &[]);
            if let Some(qual) = &t.qual {
                sam_write_sq(
                    s,
                    &qual.as_bytes()[r.qs as usize..],
                    r.qe - r.qs,
                    r.rev() as i32,
                    0,
                );
            } else {
                kom_sprintf_lite(s, "*", &[]);
            }
        }
    } else if t.l_seq == 0 {
        // Upstream prints an empty SEQ (and QUAL, for FASTQ) for a zero-length
        // read; SAM requires `*` for both (UPSTREAM_BUGS.md A9).
        kom_sprintf_lite(s, "*\t*", &[]);
    } else {
        sam_write_sq(s, seq, t.l_seq as i32, 0, 0);
        kom_sprintf_lite(s, "\t", &[]);
        if let Some(qual) = &t.qual {
            sam_write_sq(s, qual.as_bytes(), t.l_seq as i32, 0, 0);
        } else {
            kom_sprintf_lite(s, "*", &[]);
        }
    }

    if let Some(rg_id) = rg_id.filter(|id| !id.is_empty()) {
        append_bytes(s, b"\tRG:Z:");
        append_cstr_bytes(s, rg_id);
    }
    if n_seg > 2 {
        kom_sprintf_lite(s, "\tFI:i:%d", &[kom_sprintf_arg::d(seg_idx)]);
    }
    if let Some(r) = r {
        if r.p.is_some() {
            write_tags(s, r);
        }
        if n_seg > 1 {
            if let Some(next) = r_next {
                if next.p.as_ref().is_some_and(|p| p.n_cigar > 0) && mate_qlen > 0 {
                    kom_sprintf_lite(s, "\tMC:Z:", &[]);
                    write_sam_cigar(s, 0, 0, mate_qlen, next, opt.flag);
                    kom_sprintf_lite(s, "\tMQ:i:%d", &[kom_sprintf_arg::d(next.mapq)]);
                }
            }
        }
        if let Some(extra) = &r.p {
            if extra.cs() != 0 {
                append_byte(s, b'\t');
                append_extra_tag(s, extra);
            }
            if r.parent == r.id && n_h > 1 {
                let self_idx = hit_idx as usize;
                let mut n_sa = 0;
                for (i, q) in h.iter().take(n_h as usize).enumerate() {
                    if i != self_idx && q.parent == q.id && q.p.is_some() {
                        n_sa += 1;
                    }
                }
                if n_sa > 0 {
                    kom_sprintf_lite(s, "\tSA:Z:", &[]);
                    for (i, q) in h.iter().take(n_h as usize).enumerate() {
                        if i == self_idx || q.parent != q.id || q.p.is_none() {
                            continue;
                        }
                        let mut l_i = 0;
                        let mut l_d = 0;
                        let l_m = if q.qe - q.qs < (q.te - q.ts) as i32 {
                            l_d = (q.te - q.ts) as i32 - (q.qe - q.qs);
                            q.qe - q.qs
                        } else {
                            l_i = (q.qe - q.qs) - (q.te - q.ts) as i32;
                            (q.te - q.ts) as i32
                        };
                        let clip5 = if q.rev() != 0 {
                            t.l_seq as i32 - q.qe
                        } else {
                            q.qs
                        };
                        let clip3 = if q.rev() != 0 {
                            q.qs
                        } else {
                            t.l_seq as i32 - q.qe
                        };
                        append_cstr_str(s, &l2b.ctg[q.tid as usize].name);
                        append_byte(s, b',');
                        append_i64(s, q.ts + 1);
                        append_byte(s, b',');
                        append_byte(s, if q.rev() != 0 { b'-' } else { b'+' });
                        append_byte(s, b',');
                        if clip5 != 0 {
                            kom_sprintf_lite(s, "%dS", &[kom_sprintf_arg::d(clip5)]);
                        }
                        if l_m != 0 {
                            kom_sprintf_lite(s, "%dM", &[kom_sprintf_arg::d(l_m)]);
                        }
                        if l_i != 0 {
                            kom_sprintf_lite(s, "%dI", &[kom_sprintf_arg::d(l_i)]);
                        }
                        if l_d != 0 {
                            kom_sprintf_lite(s, "%dD", &[kom_sprintf_arg::d(l_d)]);
                        }
                        if clip3 != 0 {
                            kom_sprintf_lite(s, "%dS", &[kom_sprintf_arg::d(clip3)]);
                        }
                        kom_sprintf_lite(
                            s,
                            ",%d,%d;",
                            &[
                                kom_sprintf_arg::d(q.mapq),
                                kom_sprintf_arg::d(mb_edit_distance(q)),
                            ],
                        );
                    }
                }
                if opt.xa_max > 0 {
                    let mut n_xa = 0;
                    for (i, q) in h.iter().take(n_h as usize).enumerate() {
                        let Some(qextra) = q.p.as_ref() else {
                            continue;
                        };
                        if i != self_idx
                            && q.parent == self_idx as i32
                            && (qextra.dp_max as f64) >= opt.out_s as f64 * extra.dp_max as f64
                        {
                            n_xa += 1;
                        }
                    }
                    if n_xa > 0 {
                        kom_sprintf_lite(s, "\tn2:i:%d", &[kom_sprintf_arg::d(n_xa)]);
                    }
                    if n_xa > 0 && n_xa <= opt.xa_max {
                        kom_sprintf_lite(s, "\tXA:Z:", &[]);
                        for (i, q) in h.iter().take(n_h as usize).enumerate() {
                            let Some(qextra) = q.p.as_ref() else {
                                continue;
                            };
                            if i != self_idx
                                && q.parent == self_idx as i32
                                && (qextra.dp_max as f64) >= opt.out_s as f64 * extra.dp_max as f64
                            {
                                append_cstr_str(s, &l2b.ctg[q.tid as usize].name);
                                append_byte(s, b',');
                                append_byte(s, if q.rev() != 0 { b'-' } else { b'+' });
                                append_i64(s, q.ts + 1);
                                append_byte(s, b',');
                                write_sam_cigar(s, 0, 0, t.l_seq as i32, q, opt.flag);
                                kom_sprintf_lite(
                                    s,
                                    ",%d;",
                                    &[kom_sprintf_arg::d(mb_edit_distance(q))],
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    if (opt.flag & MB_F_COPY_COMMENT) != 0 {
        if let Some(comment) = &t.comment {
            append_byte(s, b'\t');
            append_cstr_bytes(s, comment.as_bytes());
        }
    }
    kom_sprintf_lite(s, "\n", &[]);
    if s.s.len() <= s.l {
        s.s.resize(s.l + 1, 0);
        s.m = s.s.len();
    }
    s.s[s.l] = 0;
}

/// Original C global function `mb_format` from `minibwa/format.c:322`.
pub fn mb_format(
    km: (),
    s: &mut kstring_t,
    l2b: &l2b_t,
    t: &mb_bseq1_t,
    n_seg: i32,
    n_hit: &[i32],
    hit: &[mb_hit_buf_t],
    hit_idx: i32,
    opt: &mb_opt_t,
    seg_idx: i32,
    mate_qlen: i32,
) {
    mb_format_with_rg(km, s, l2b, t, n_seg, n_hit, hit, hit_idx, opt, seg_idx, mate_qlen, None)
}

pub(crate) fn mb_format_with_rg(
    km: (),
    s: &mut kstring_t,
    l2b: &l2b_t,
    t: &mb_bseq1_t,
    n_seg: i32,
    n_hit: &[i32],
    hit: &[mb_hit_buf_t],
    hit_idx: i32,
    opt: &mb_opt_t,
    seg_idx: i32,
    mate_qlen: i32,
    rg_id: Option<&[u8]>,
) {
    if (opt.flag & MB_F_PAF) == 0 {
        mb_fmt_sam_with_rg(
            km, s, l2b, t, n_seg, n_hit, hit, hit_idx, opt, seg_idx, mate_qlen, rg_id,
        );
    } else {
        let p = if hit_idx >= 0 {
            Some(&hit[seg_idx as usize][hit_idx as usize])
        } else {
            None
        };
        mb_fmt_paf(s, l2b, t, p, opt.flag, n_seg, seg_idx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::MB_CIGAR_MATCH;
    use crate::l2bit::l2b_ctg_t;
    use crate::pe::mb_extra_t;

    fn tag_words(bytes: &[u8]) -> Vec<u32> {
        let mut words = Vec::new();
        for chunk in bytes.chunks(4) {
            let mut w = 0u32;
            for (i, &b) in chunk.iter().enumerate() {
                w |= (b as u32) << (i * 8);
            }
            words.push(w);
        }
        words
    }

    fn opt_with_flag(flag: u64) -> mb_opt_t {
        mb_opt_t {
            flag,
            xa_max: 5,
            out_s: 0.8,
            ..Default::default()
        }
    }

    #[test]
    fn paf_formats_unmapped_and_mapped_records() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chrM".to_vec(),
                len: 16569,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 8,
            name: b"read1"[..].into(),
            seq: b"ACGTACGT"[..].into(),
            comment: Some("rl:i:8".into()),
            ..Default::default()
        };
        let mut out = kstring_t::default();
        mb_fmt_paf(&mut out, &l2b, &read, None, MB_F_COPY_COMMENT, 1, 0);
        assert_eq!(
            String::from_utf8_lossy(&out.s[..out.l]),
            "read1\t8\t*\t*\t*\t*\t*\t*\t*\t0\t0\t0\n"
        );

        let cigar = [8 << 4 | MB_CIGAR_MATCH];
        let mut extra = mb_extra_t {
            dp_score: 24,
            dp_max0: 24,
            dp_max: 24,
            dp_max2: 3,
            n_ambi_cs: mb_extra_t::CS_FLAG,
            ..Default::default()
        }
        .with_cigar(&cigar);
        extra.set_tag_words_from_slice(&tag_words(b"cs:Z::8\0"));
        let hit = mb_hit_t {
            tid: 0,
            ts: 3,
            te: 11,
            id: 7,
            parent: 7,
            qs: 0,
            qe: 8,
            mlen: 8,
            blen: 8,
            mapq: 60,
            score: 24,
            subsc: 10,
            cnt: 2,
            p: Some(extra),
            ..Default::default()
        };
        out.l = 0;
        mb_fmt_paf(&mut out, &l2b, &read, Some(&hit), MB_F_COPY_COMMENT, 1, 0);
        let got = String::from_utf8_lossy(&out.s[..out.l]);
        assert!(got
            .contains("read1\t8\t0\t8\t+\tchrM\t16569\t3\t11\t8\t8\t60\ttp:A:P\ts1:i:24\tcm:i:2"));
        assert!(got.contains("\tNM:i:0\tAS:i:24\tms:i:24\tmd:i:21\tcg:Z:8M\tcs:Z::8\trl:i:8\n"));
    }

    #[test]
    fn paf_and_sam_copy_stored_extra_tags_as_raw_bytes() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 4,
            name: b"q1"[..].into(),
            seq: b"ACGT"[..].into(),
            ..Default::default()
        };
        let mut extra = mb_extra_t {
            dp_score: 4,
            dp_max0: 4,
            dp_max: 4,
            dp_max2: 0,
            n_ambi_cs: mb_extra_t::CS_FLAG,
            ..Default::default()
        }
        .with_cigar(&[4 << 4 | MB_CIGAR_MATCH]);
        extra.set_tag_words_from_slice(&tag_words(b"zz:Z:\xff\0"));
        let hit = mb_hit_t {
            tid: 0,
            ts: 0,
            te: 4,
            id: 1,
            parent: 1,
            qs: 0,
            qe: 4,
            mlen: 4,
            blen: 4,
            mapq: 60,
            score: 4,
            p: Some(extra),
            ..Default::default()
        };

        let mut paf = kstring_t::default();
        mb_fmt_paf(&mut paf, &l2b, &read, Some(&hit), 0, 1, 0);
        assert!(paf.s[..paf.l]
            .windows(b"\tzz:Z:\xff\n".len())
            .any(|w| w == b"\tzz:Z:\xff\n"));

        let mut sam = kstring_t::default();
        mb_format(
            (),
            &mut sam,
            &l2b,
            &read,
            1,
            &[1],
            &[mb_hit_buf_t::from_vec(vec![hit])],
            0,
            &opt_with_flag(0),
            0,
            0,
        );
        assert!(sam.s[..sam.l]
            .windows(b"\tzz:Z:\xff\n".len())
            .any(|w| w == b"\tzz:Z:\xff\n"));
    }

    #[test]
    fn paf_and_sam_copy_comments_as_raw_bytes() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 4,
            name: b"q1"[..].into(),
            seq: b"ACGT"[..].into(),
            qual: Some("!!!!".into()),
            comment: Some(crate::bseq::mb_opt_str_t::from_bytes(b"cc:Z:\xff")),
            ..Default::default()
        };

        let mut paf = kstring_t::default();
        let hit = mb_hit_t {
            tid: 0,
            ts: 0,
            te: 4,
            id: 1,
            parent: 1,
            qs: 0,
            qe: 4,
            mlen: 4,
            blen: 4,
            mapq: 60,
            score: 4,
            ..Default::default()
        };
        mb_fmt_paf(&mut paf, &l2b, &read, Some(&hit), MB_F_COPY_COMMENT, 1, 0);
        assert!(paf.s[..paf.l]
            .windows(b"\tcc:Z:\xff\n".len())
            .any(|w| w == b"\tcc:Z:\xff\n"));

        let mut sam = kstring_t::default();
        mb_format(
            (),
            &mut sam,
            &l2b,
            &read,
            1,
            &[0],
            &[mb_hit_buf_t::from_vec(Vec::new())],
            -1,
            &opt_with_flag(MB_F_COPY_COMMENT),
            0,
            0,
        );
        assert!(sam.s[..sam.l]
            .windows(b"\tcc:Z:\xff\n".len())
            .any(|w| w == b"\tcc:Z:\xff\n"));
    }

    #[test]
    fn paf_and_sam_use_c_string_boundaries_for_names_and_comments() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr\0hidden".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 4,
            name: b"q\0hidden"[..].into(),
            seq: b"ACGT"[..].into(),
            qual: Some("!!!!".into()),
            comment: Some(crate::bseq::mb_opt_str_t::from_bytes(b"cc:Z:ok\0hidden")),
            ..Default::default()
        };
        let mut hit = mb_hit_t {
            tid: 0,
            ts: 0,
            te: 4,
            id: 1,
            parent: 1,
            qs: 0,
            qe: 4,
            mlen: 4,
            blen: 4,
            mapq: 60,
            score: 4,
            p: Some(
                mb_extra_t {
                    dp_score: 4,
                    dp_max0: 4,
                    dp_max: 4,
                    ..Default::default()
                }
                .with_cigar(&[4 << 4 | MB_CIGAR_MATCH]),
            ),
            ..Default::default()
        };
        hit.set_sam_pri(1);

        let mut paf = kstring_t::default();
        mb_fmt_paf(&mut paf, &l2b, &read, Some(&hit), MB_F_COPY_COMMENT, 1, 0);
        assert!(paf.s[..paf.l].starts_with(b"q\t4\t0\t4\t+\tchr\t"));
        assert!(paf.s[..paf.l]
            .windows(b"\tcc:Z:ok\n".len())
            .any(|w| w == b"\tcc:Z:ok\n"));
        assert!(!paf.s[..paf.l]
            .windows(b"hidden".len())
            .any(|w| w == b"hidden"));

        let mut sam = kstring_t::default();
        mb_format(
            (),
            &mut sam,
            &l2b,
            &read,
            1,
            &[1],
            &[mb_hit_buf_t::from_vec(vec![hit])],
            0,
            &opt_with_flag(MB_F_COPY_COMMENT),
            0,
            0,
        );
        assert!(sam.s[..sam.l].starts_with(b"q\t0\tchr\t1\t60\t4M\t*\t0\t0\tACGT\t!!!!"));
        assert!(sam.s[..sam.l]
            .windows(b"\tcc:Z:ok\n".len())
            .any(|w| w == b"\tcc:Z:ok\n"));
        assert!(!sam.s[..sam.l]
            .windows(b"hidden".len())
            .any(|w| w == b"hidden"));
    }

    #[test]
    fn sam_header_escapes_rg_and_records_id() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut out = kstring_t::default();
        let ret = mb_fmt_sam_hdr(
            &mut out,
            Some(&l2b),
            Some(&b"@RG\\tID:grp1\\tSM:sample"[..]),
            Some("0.0-test"),
            &[b"minibwa", b"mem", b"ref.fa", b"reads.fq"],
        );
        let got = String::from_utf8_lossy(&out.s[..out.l]);
        assert_eq!(ret, 0);
        assert!(got.contains("@SQ\tSN:chr1\tLN:100\n"));
        assert!(got.contains("@RG\tID:grp1\tSM:sample\n"));
        assert!(got.contains(
            "@PG\tID:minibwa\tPN:minibwa\tVN:0.0-test\tCL:minibwa minibwa mem ref.fa reads.fq\n"
        ));
    }

    #[test]
    fn sam_header_writes_raw_reference_names_read_group_and_argv() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr\xe9".to_vec(),
                len: 7,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut out = kstring_t::default();
        let rg_id = mb_fmt_sam_hdr_with_rg(
            &mut out,
            Some(&l2b),
            Some(&b"@RG\\tID:g\xe9"[..]),
            None,
            &[b"map", b"r\xfe.fa"],
        )
        .unwrap();
        assert_eq!(rg_id.as_deref(), Some(&b"g\xe9"[..]));
        assert_eq!(
            &out.s[..out.l],
            b"@HD\tVN:1.6\tSO:unsorted\tGO:query\n@SQ\tSN:chr\xe9\tLN:7\n@RG\tID:g\xe9\n\
              @PG\tID:minibwa\tPN:minibwa\tCL:minibwa map r\xfe.fa\n"
        );
    }

    #[test]
    fn sam_read_group_line_uses_c_string_boundary() {
        let mut out = kstring_t::default();
        let ret = sam_write_rg_line(
            &mut out,
            Some(&b"@RG\\tID:grp1\0\\tSM:hidden\tliteral-tab-after-nul"[..]),
        );
        assert_eq!(ret, 0);
        assert_eq!(&out.s[..out.l], b"@RG\tID:grp1\n");

        out.l = 0;
        let ret = sam_write_rg_line(&mut out, Some(&b"@RG\0\\tID:hidden"[..]));
        assert_eq!(ret, -1);
    }

    #[test]
    fn sam_formats_cigar_sequence_quality_and_rg() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 6,
            name: b"q1"[..].into(),
            seq: b"ACGTAA"[..].into(),
            qual: Some("abcdef".into()),
            ..Default::default()
        };
        let hit = mb_hit_t {
            tid: 0,
            ts: 9,
            te: 13,
            id: 1,
            parent: 1,
            qs: 1,
            qe: 5,
            flags: mb_hit_t::flags_with(1, 0, 1, 0, 0, 0, 0, 0, 0),
            mlen: 4,
            blen: 4,
            mapq: 42,
            p: Some(
                mb_extra_t {
                    dp_score: 12,
                    dp_max0: 12,
                    dp_max: 12,
                    dp_max2: 0,
                    ..Default::default()
                }
                .with_cigar(&[4 << 4 | MB_CIGAR_MATCH]),
            ),
            ..Default::default()
        };
        let mut out = kstring_t::default();
        out.l = 0;
        mb_fmt_sam_with_rg(
            (),
            &mut out,
            &l2b,
            &read,
            1,
            &[1],
            &[mb_hit_buf_t::from_vec(vec![hit])],
            0,
            &opt_with_flag(0),
            0,
            0,
            Some(b"grp2"),
        );
        let got = String::from_utf8_lossy(&out.s[..out.l]);
        assert!(got.starts_with("q1\t16\tchr1\t10\t42\t1S4M1S\t*\t0\t0\tTTACGT\tfedcba"));
        assert!(got.contains("\tRG:Z:grp2\tNM:i:0\tAS:i:12\tms:i:12\tmd:i:12\n"));
    }

    #[test]
    fn sam_unmapped_mate_uses_primary_coordinates_for_supplementary_hits() {
        let l2b = l2b_t {
            n_ctg: 2,
            ctg: ["chr1", "chr2"]
                .into_iter()
                .map(|name| l2b_ctg_t {
                    name: name.into(),
                    len: 100,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 6,
            name: b"q1"[..].into(),
            seq: b"ACGTAA"[..].into(),
            ..Default::default()
        };
        let mut primary = mb_hit_t {
            ts: 9,
            te: 12,
            qe: 3,
            ..Default::default()
        };
        primary.set_sam_pri(1);
        for (tid, rnext) in [(0, "="), (1, "chr1")] {
            let supplementary = mb_hit_t {
                id: 1,
                parent: 1,
                tid,
                ts: 19,
                te: 22,
                qs: 3,
                qe: 6,
                ..Default::default()
            };
            let hits = [
                mb_hit_buf_t::from_vec(vec![primary.clone(), supplementary]),
                mb_hit_buf_t::default(),
            ];
            let mut out = kstring_t::default();
            mb_fmt_sam(
                (), &mut out, &l2b, &read, 2, &[2, 0], &hits, 1, &opt_with_flag(0), 0, 0,
            );
            let line = std::str::from_utf8(&out.s[..out.l]).unwrap();
            let fields = line.split('\t').collect::<Vec<_>>();
            assert_eq!(&fields[6..9], &[rnext, "10", "0"]);
        }
    }

    #[test]
    fn sam_primary_outputs_secondary_hits_to_xa_when_under_limit() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 4,
            name: b"q1"[..].into(),
            seq: b"ACGT"[..].into(),
            qual: Some("!!!!".into()),
            ..Default::default()
        };
        let primary = mb_hit_t {
            tid: 0,
            ts: 0,
            te: 4,
            id: 0,
            parent: 0,
            qs: 0,
            qe: 4,
            mlen: 4,
            blen: 4,
            mapq: 60,
            p: Some(
                mb_extra_t {
                    dp_score: 100,
                    dp_max0: 100,
                    dp_max: 100,
                    ..Default::default()
                }
                .with_cigar(&[4 << 4 | MB_CIGAR_MATCH]),
            ),
            ..Default::default()
        };
        let secondary = mb_hit_t {
            tid: 0,
            ts: 10,
            te: 14,
            id: 1,
            parent: 0,
            qs: 0,
            qe: 4,
            mlen: 3,
            blen: 4,
            mapq: 20,
            p: Some(
                mb_extra_t {
                    dp_score: 90,
                    dp_max0: 90,
                    dp_max: 90,
                    ..Default::default()
                }
                .with_cigar(&[4 << 4 | MB_CIGAR_MATCH]),
            ),
            ..Default::default()
        };

        let mut out = kstring_t::default();
        mb_format(
            (),
            &mut out,
            &l2b,
            &read,
            1,
            &[2],
            &[mb_hit_buf_t::from_vec(vec![
                primary.clone(),
                secondary.clone(),
            ])],
            0,
            &opt_with_flag(0),
            0,
            0,
        );
        let got = String::from_utf8_lossy(&out.s[..out.l]);
        assert!(got.contains("\tn2:i:1\tXA:Z:"));
        assert!(got.contains("\tXA:Z:chr1,+11,4M,1;\n"));

        let mut opt = opt_with_flag(0);
        opt.xa_max = 1;
        let mut out = kstring_t::default();
        mb_format(
            (),
            &mut out,
            &l2b,
            &read,
            1,
            &[3],
            &[mb_hit_buf_t::from_vec(vec![
                primary,
                secondary.clone(),
                secondary,
            ])],
            0,
            &opt,
            0,
            0,
        );
        let got = String::from_utf8_lossy(&out.s[..out.l]);
        assert!(got.contains("\tn2:i:2\n"));
        assert!(!got.contains("\tXA:Z:"));
    }

    #[test]
    fn sam_mapped_hit_without_extra_omits_optional_alignment_tags() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 4,
            name: b"q1"[..].into(),
            seq: b"ACGT"[..].into(),
            ..Default::default()
        };
        let hit = mb_hit_t {
            tid: 0,
            ts: 0,
            te: 4,
            id: 1,
            parent: 1,
            qs: 0,
            qe: 4,
            mlen: 4,
            blen: 4,
            mapq: 60,
            score: 4,
            ..Default::default()
        };
        let mut out = kstring_t::default();
        mb_format(
            (),
            &mut out,
            &l2b,
            &read,
            1,
            &[1],
            &[mb_hit_buf_t::from_vec(vec![hit])],
            0,
            &opt_with_flag(0),
            0,
            0,
        );
        let got = String::from_utf8_lossy(&out.s[..out.l]);
        assert!(got.starts_with("q1\t"));
        assert!(got.contains("\tchr1\t1\t60\t"));
        assert!(!got.contains("\tAS:i:"));
        assert!(!got.contains("\tNM:i:"));
        assert!(!got.contains("\tMD:Z:"));
    }

    #[test]
    fn sam_empty_read_prints_star_for_seq_and_qual() {
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"chr1".to_vec(),
                len: 100,
                ..Default::default()
            }],
            ..Default::default()
        };
        for qual in [None, Some("".into())] {
            let read = mb_bseq1_t {
                l_seq: 0,
                name: b"e".as_slice().into(),
                seq: b"".as_slice().into(),
                qual,
                ..Default::default()
            };
            let mut out = kstring_t::default();
            mb_fmt_sam(
                (), &mut out, &l2b, &read, 1, &[0], &[mb_hit_buf_t::default()], 0,
                &opt_with_flag(0), 0, 0,
            );
            let got = String::from_utf8_lossy(&out.s[..out.l]);
            assert_eq!(got, "e\t4\t*\t0\t0\t*\t*\t0\t0\t*\t*\n");
        }
    }

    #[test]
    fn sam_positions_beyond_i32_are_not_truncated() {
        const BIG: i64 = 3_000_000_000;
        let l2b = l2b_t {
            n_ctg: 1,
            ctg: vec![l2b_ctg_t {
                name: b"big".to_vec(),
                len: BIG as u64 + 1000,
                ..Default::default()
            }],
            ..Default::default()
        };
        let read = mb_bseq1_t {
            l_seq: 4,
            name: b"q".as_slice().into(),
            seq: b"ACGT".as_slice().into(),
            ..Default::default()
        };
        let mk = |ts: i64, rev: u8| {
            let mut h = mb_hit_t {
                tid: 0,
                ts,
                te: ts + 4,
                qe: 4,
                mlen: 4,
                blen: 4,
                mapq: 60,
                p: Some(mb_extra_t::default().with_cigar(&[4 << 4 | MB_CIGAR_MATCH])),
                ..Default::default()
            };
            h.set_rev(rev);
            h.set_sam_pri(1);
            h
        };
        let hits = [
            mb_hit_buf_t::from_vec(vec![mk(BIG, 0)]),
            mb_hit_buf_t::from_vec(vec![mk(BIG + 300, 1)]),
        ];
        let mut out = kstring_t::default();
        mb_fmt_sam(
            (), &mut out, &l2b, &read, 2, &[1, 1], &hits, 0, &opt_with_flag(0), 0, 4,
        );
        let line = String::from_utf8_lossy(&out.s[..out.l]).into_owned();
        let fields = line.split('\t').collect::<Vec<_>>();
        assert_eq!(&fields[2..4], &["big", "3000000001"]);
        assert_eq!(&fields[6..9], &["=", "3000000301", "304"]);
    }
}
