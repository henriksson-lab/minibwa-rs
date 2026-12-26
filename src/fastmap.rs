#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::bseq::{append_kseq_seq_line, is_kseq_space};
use crate::bwt::{
    mb_bwt_sa_batch, mb_bwt_smem, mb_bwt_smem_batch_ref_with_queue, mb_sai_t, mb_sai_v,
    mb_sai_v_clear, mb_smem_entry_ref, tiny_queue_t,
};
use crate::gzip::{open_maybe_gzip, DEFAULT_INPUT_BUFFER};
use crate::ketopt::{ketopt, ketopt_t, ko_longopt_t};
use crate::kommon::{kom_atoi, kstring_t, KOM_NT4_TABLE};
use crate::l2bit::l2b_intv2cid;
use crate::map_algo::{mb_idx_load, mb_idx_t};
use std::fs::File;
use std::io::{self, BufRead, Read, Write};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct batch_seq1_t {
    pub name: Vec<u8>,
    pub l_seq: i32,
    pub seq: Vec<u8>,
    pub v: mb_sai_v,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RawKseqRecord {
    pub name: Vec<u8>,
    pub seq: Vec<u8>,
}

pub(crate) struct RawKseqReader {
    reader: Box<dyn BufRead + Send>,
    pending_header: Option<Vec<u8>>,
    eof: bool,
}

impl RawKseqReader {
    pub(crate) fn open(path: &str) -> Option<Self> {
        Self::try_open(path.as_bytes()).ok()
    }

    pub(crate) fn try_open(path: &[u8]) -> io::Result<Self> {
        let path = cstr_bytes(path);
        let raw: Box<dyn Read + Send> = if path == b"-" {
            Box::new(io::stdin())
        } else {
            Box::new(File::open(crate::kommon::c_bytes_path(path))?)
        };
        let reader = open_maybe_gzip(raw, DEFAULT_INPUT_BUFFER)?;
        Ok(Self {
            reader,
            pending_header: None,
            eof: false,
        })
    }

    pub(crate) fn read(&mut self) -> Option<RawKseqRecord> {
        self.try_read().ok().flatten()
    }

    fn try_read(&mut self) -> io::Result<Option<RawKseqRecord>> {
        if self.eof {
            return Ok(None);
        }
        let header = if let Some(header) = self.pending_header.take() {
            header
        } else {
            let mut line = Vec::new();
            loop {
                line.clear();
                let n = self.reader.read_until(b'\n', &mut line)?;
                if n == 0 {
                    self.eof = true;
                    return Ok(None);
                }
                if let Some(pos) = line.iter().position(|&c| c == b'>' || c == b'@') {
                    break line[pos + 1..].to_vec();
                }
            }
        };
        if header.is_empty() {
            self.eof = true;
            return Ok(None);
        }
        let name_end = header
            .iter()
            .position(|&c| is_kseq_space(c))
            .unwrap_or(header.len());
        let name = header[..name_end].to_vec();
        let mut seq = Vec::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = self.reader.read_until(b'\n', &mut line)?;
            if n == 0 {
                self.eof = true;
                break;
            }
            if line[0] == b'\n' {
                continue;
            }
            if line.first().is_some_and(|&c| c == b'>' || c == b'@') {
                self.pending_header = Some(line[1..].to_vec());
                break;
            }
            if line.first() == Some(&b'+') {
                // A truncated or wrong-length quality is an error (DECISIONS D1),
                // not a silent end of input.
                if !line.ends_with(b"\n") {
                    self.eof = true;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "FASTQ record '{}' is missing the quality line",
                            String::from_utf8_lossy(&name)
                        ),
                    ));
                }
                let mut qual_len = 0usize;
                let mut trailing_cr = 0usize;
                loop {
                    line.clear();
                    if self.reader.read_until(b'\n', &mut line)? == 0 {
                        self.eof = true;
                        break;
                    }
                    let bytes = line.strip_suffix(b"\n").unwrap_or(&line);
                    qual_len += bytes.len();
                    // Track the trailing CR run without saving the quality bytes.
                    let line_cr = bytes
                        .iter()
                        .rev()
                        .take_while(|&&byte| byte == b'\r')
                        .count();
                    trailing_cr = if line_cr == bytes.len() {
                        trailing_cr + line_cr
                    } else {
                        line_cr
                    };
                    if qual_len > 1 && trailing_cr > 0 {
                        qual_len -= 1;
                        trailing_cr -= 1;
                    }
                    if qual_len >= seq.len() {
                        break;
                    }
                }
                if qual_len != seq.len() {
                    self.eof = true;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "FASTQ record '{}' has {} bases and {} quality bytes",
                            String::from_utf8_lossy(&name),
                            seq.len(),
                            qual_len
                        ),
                    ));
                }
                break;
            }
            append_kseq_seq_line(&mut seq, &line);
        }
        Ok(Some(RawKseqRecord { name, seq }))
    }
}

fn cstr_bytes(path: &[u8]) -> &[u8] {
    let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
    &path[..end]
}

fn encode_nt4(seq: &[u8]) -> Vec<u8> {
    seq.iter().map(|&c| KOM_NT4_TABLE[c as usize]).collect()
}

fn ks_put_c_bytes(out: &mut kstring_t, bytes: &[u8]) {
    let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
    ks_put_bytes(out, &bytes[..end]);
}

fn ks_put_bytes(out: &mut kstring_t, bytes: &[u8]) {
    let end = out.l + bytes.len();
    if end + 1 > out.s.len() {
        out.s.resize(end + 1, 0);
        out.m = out.s.len();
    }
    out.s[out.l..end].copy_from_slice(bytes);
    out.l = end;
    out.s[out.l] = 0;
}

fn ks_put_u64(out: &mut kstring_t, mut x: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (x % 10) as u8;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    ks_put_bytes(out, &buf[i..]);
}

fn ks_put_i64(out: &mut kstring_t, x: i64) {
    if x < 0 {
        ks_put_bytes(out, b"-");
        ks_put_u64(out, x.unsigned_abs());
    } else {
        ks_put_u64(out, x as u64);
    }
}

fn ks_put_i32(out: &mut kstring_t, x: i32) {
    ks_put_i64(out, x as i64);
}

fn emit_kstring(
    out: &kstring_t,
    emitted: &mut Vec<u8>,
    output_writer: &mut Option<&mut dyn Write>,
) -> io::Result<()> {
    if let Some(writer) = output_writer.as_deref_mut() {
        writer.write_all(&out.s[..out.l])?;
    } else {
        emitted.extend_from_slice(&out.s[..out.l]);
    }
    Ok(())
}

/// Original C static function `batch_smem` from `minibwa/fastmap.c:17`.
pub fn batch_smem(idx: &mb_idx_t, n: i32, t: &mut [batch_seq1_t], min_len: i32, min_occ: i32) {
    let mut tq = tiny_queue_t::default();
    let _ = batch_smem_with_queue(idx, n, t, min_len, min_occ, &mut tq);
}

fn batch_smem_with_queue(
    idx: &mb_idx_t,
    n: i32,
    t: &mut [batch_seq1_t],
    min_len: i32,
    min_occ: i32,
    tq: &mut tiny_queue_t,
) -> io::Result<()> {
    if n < 0 || n as usize > t.len() || !(1..=i32::MAX / 2).contains(&min_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid SMEM batch size or seed length",
        ));
    }
    let mut v = Vec::with_capacity(n as usize);
    for ti in t.iter_mut().take(n as usize) {
        mb_sai_v_clear(&mut ti.v);
        v.push(std::mem::take(&mut ti.v));
    }
    let mut s = Vec::with_capacity(n as usize);
    let v_ptr = v.as_mut_ptr();
    for (i, ti) in t.iter().take(n as usize).enumerate() {
        if ti.l_seq < 0 || ti.l_seq as usize > ti.seq.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid SMEM query length",
            ));
        }
        s.push(mb_smem_entry_ref {
            min_len,
            min_occ,
            st: 0,
            en: ti.l_seq,
            q: ti.seq.as_ptr(),
            v: unsafe { v_ptr.add(i) },
            stage: 0,
            x: 0,
            i: 0,
            kmer: 0,
            p: mb_sai_t::default(),
        });
    }
    // SAFETY: the query lengths are checked above. Each output entry
    // points to a separate element in v, which stays allocated here.
    unsafe { mb_bwt_smem_batch_ref_with_queue((), &idx.bwt, n, &mut s, tq) };
    for (ti, vi) in t.iter_mut().zip(v.into_iter()).take(n as usize) {
        ti.v = vi;
    }
    Ok(())
}

/// Original C static function `write_intv` from `minibwa/fastmap.c:35`.
pub fn write_intv(
    idx: &mb_idx_t,
    p: &mb_sai_t,
    max_size_out: i32,
    sa: &mut [u64],
    out: &mut kstring_t,
) {
    let len = (p.info & 0xffff_ffff).wrapping_sub(p.info >> 32);
    ks_put_bytes(out, b"EM\t");
    ks_put_u64(out, p.info >> 32);
    ks_put_bytes(out, b"\t");
    ks_put_u64(out, p.info & 0xffff_ffff);
    ks_put_bytes(out, b"\t");
    ks_put_u64(out, p.size);
    if p.size <= max_size_out as u64 {
        let n_sa = p.size as usize;
        for (j, slot) in sa.iter_mut().take(n_sa).enumerate() {
            *slot = p.x[0] + j as u64;
        }
        mb_bwt_sa_batch((), &idx.bwt, p.size as i64, sa);
        for &pos in sa.iter().take(n_sa) {
            let mut rev = 0;
            let mut cst = 0i64;
            let cid = l2b_intv2cid(&idx.l2b, pos, pos + len, &mut cst, &mut rev);
            if cid < 0 {
                ks_put_bytes(out, b"\t.");
            } else {
                let name = &idx.l2b.ctg[cid as usize].name;
                ks_put_bytes(out, b"\t");
                ks_put_c_bytes(out, name);
                ks_put_bytes(out, if rev != 0 { b":-" } else { b":+" });
                ks_put_i64(out, cst + 1);
            }
        }
    } else {
        ks_put_bytes(out, b"\t*");
    }
    ks_put_bytes(out, b"\n");
}

/// Original C static function `process_batch` from `minibwa/fastmap.c:56`.
pub fn process_batch(
    idx: &mb_idx_t,
    n: i32,
    t: &mut [batch_seq1_t],
    min_len: i32,
    min_occ: i32,
    max_size_out: i32,
    sa: &mut [u64],
    out: &mut kstring_t,
) -> Vec<u8> {
    let mut emitted = Vec::new();
    let mut tq = tiny_queue_t::default();
    let mut output_writer = None;
    if process_batch_append(
        idx,
        n,
        t,
        min_len,
        min_occ,
        max_size_out,
        sa,
        out,
        &mut emitted,
        &mut tq,
        &mut output_writer,
    )
    .is_ok()
    {
        emitted
    } else {
        Vec::new()
    }
}

fn process_batch_append(
    idx: &mb_idx_t,
    n: i32,
    t: &mut [batch_seq1_t],
    min_len: i32,
    min_occ: i32,
    max_size_out: i32,
    sa: &mut [u64],
    out: &mut kstring_t,
    emitted: &mut Vec<u8>,
    tq: &mut tiny_queue_t,
    output_writer: &mut Option<&mut dyn Write>,
) -> io::Result<()> {
    batch_smem_with_queue(idx, n, t, min_len, min_occ, tq)?;
    for ti in t.iter_mut().take(n as usize) {
        out.l = 0;
        ks_put_bytes(out, b"SQ\t");
        ks_put_c_bytes(out, &ti.name);
        ks_put_bytes(out, b"\t");
        ks_put_i32(out, ti.l_seq);
        ks_put_bytes(out, b"\n");
        for p in ti.v.a.iter().take(ti.v.n) {
            write_intv(idx, p, max_size_out, sa, out);
        }
        ks_put_bytes(out, b"//\n");
        emit_kstring(out, emitted, output_writer)?;
    }
    Ok(())
}

/// Original C static function `usage_fastmap` from `minibwa/fastmap.c:63`.
pub fn usage_fastmap(
    to_stdout: bool,
    min_len: i32,
    min_occ: i32,
    max_size_out: i32,
    max_seq: i32,
) -> (i32, String) {
    let text = format!(
            "Usage: minibwa fastmap [options] <idx-prefix> <in.fq>\nOptions:\n  -l INT     min seed length [{min_len}]\n  -s INT     min interval size [{min_occ}]\n  -w INT     max interval size to output coordinates [{max_size_out}]\n  -b INT     batch size [{max_seq}]\n  --help     print this help message\n"
        );
    (if to_stdout { 0 } else { 1 }, text)
}

/// Original C global function `main_fastmap` from `minibwa/fastmap.c:73`.
///
/// Arguments are raw bytes (`String`, `&str` and `Vec<u8>` all work). Returns
/// the status and the output, or the message text, as raw bytes.
pub fn main_fastmap<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
    main_fastmap_inner(&args_to_bytes(argv), None)
}

/// [`main_fastmap`] writing the output to `output_writer`.
pub fn main_fastmap_write<A: AsRef<[u8]>>(
    argv: &[A],
    output_writer: &mut dyn Write,
) -> (i32, Vec<u8>) {
    main_fastmap_inner(&args_to_bytes(argv), Some(output_writer))
}

fn args_to_bytes<A: AsRef<[u8]>>(argv: &[A]) -> Vec<Vec<u8>> {
    argv.iter().map(|arg| arg.as_ref().to_vec()).collect()
}

fn fastmap_message(parts: &[&[u8]]) -> (i32, Vec<u8>) {
    (1, parts.concat())
}

fn main_fastmap_inner(
    argv: &[Vec<u8>],
    mut output_writer: Option<&mut dyn Write>,
) -> (i32, Vec<u8>) {
    let long_opts = [ko_longopt_t {
        name: Some("help".into()),
        has_arg: 0,
        val: 901,
    }];
    let argc = argv.len() as i32;
    let mut args = argv.to_vec();
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut min_len = 19;
    let mut min_occ = 1;
    let mut max_size_out = 20;
    let mut max_seq = 1;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "l:s:w:b:", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 'l' as i32 {
            min_len = kom_atoi(&String::from_utf8_lossy(o.arg.as_deref().unwrap_or(b"0")));
        } else if c == 's' as i32 {
            min_occ = kom_atoi(&String::from_utf8_lossy(o.arg.as_deref().unwrap_or(b"0")));
        } else if c == 'w' as i32 {
            max_size_out = kom_atoi(&String::from_utf8_lossy(o.arg.as_deref().unwrap_or(b"0")));
        } else if c == 'b' as i32 {
            max_seq = kom_atoi(&String::from_utf8_lossy(o.arg.as_deref().unwrap_or(b"0")));
        } else if c == 901 {
            let (ret, text) = usage_fastmap(true, min_len, min_occ, max_size_out, max_seq);
            return (ret, text.into_bytes());
        }
    }
    if argc - o.ind < 2 {
        let (ret, text) = usage_fastmap(false, min_len, min_occ, max_size_out, max_seq);
        return (ret, text.into_bytes());
    }
    if !(1..=i32::MAX / 2).contains(&min_len) {
        return (1, b"[ERROR] invalid minimum seed length\n".to_vec());
    }
    if max_size_out < 0 {
        return (
            1,
            b"[ERROR] maximum coordinate interval size must be nonnegative\n".to_vec(),
        );
    }
    // With `-s` below 1, C keeps extending through empty intervals and reads
    // past the BWT (UPSTREAM_BUGS D3); the results would be meaningless.
    if min_occ < 1 {
        return (
            1,
            b"[ERROR] minimum interval size must be positive\n".to_vec(),
        );
    }
    let prefix = cstr_bytes(&args[o.ind as usize]);
    let Some(idx) = mb_idx_load(&crate::kommon::c_bytes_path(prefix), 0) else {
        return fastmap_message(&[b"[ERROR] failed to load index '", prefix, b"'\n"]);
    };
    if max_size_out > 0 && idx.bwt.sa.is_empty() {
        return fastmap_message(&[
            b"[ERROR] index '",
            prefix,
            b"' has no sampled suffix array\n",
        ]);
    }
    let reads_path = cstr_bytes(&args[o.ind as usize + 1]);
    let mut fp = match RawKseqReader::try_open(reads_path) {
        Ok(fp) => fp,
        Err(error) => {
            return fastmap_message(&[
                b"[ERROR] failed to open read file '",
                reads_path,
                format!("': {error}\n").as_bytes(),
            ]);
        }
    };
    let mut emitted = Vec::new();
    let mut out = kstring_t::default();
    let mut sa = vec![0u64; max_size_out as usize];
    let mut tq = tiny_queue_t::default();
    let mut n_seq = 0;
    // Grow as records arrive: C's calloc of `-b` slots costs nothing until used,
    // while filling `-b` default slots up front would touch ~90 bytes each.
    let mut batch: Vec<batch_seq1_t> = Vec::new();
    loop {
        let r = match fp.try_read() {
            Ok(Some(record)) => record,
            Ok(None) => break,
            Err(error) => {
                return fastmap_message(&[
                    b"[ERROR] failed to read '",
                    reads_path,
                    format!("': {error}\n").as_bytes(),
                ]);
            }
        };
        if max_seq > 1 {
            if n_seq == max_seq {
                if let Err(error) = process_batch_append(
                    &idx,
                    n_seq,
                    &mut batch,
                    min_len,
                    min_occ,
                    max_size_out,
                    &mut sa,
                    &mut out,
                    &mut emitted,
                    &mut tq,
                    &mut output_writer,
                ) {
                    return (
                        1,
                        format!("[ERROR] failed to write fastmap output: {error}\n").into_bytes(),
                    );
                }
                n_seq = 0;
            }
            if batch.len() <= n_seq as usize {
                batch.push(batch_seq1_t::default());
            }
            let slot = &mut batch[n_seq as usize];
            n_seq += 1;
            slot.name.clear();
            slot.name.extend_from_slice(&r.name);
            slot.l_seq = r.seq.len() as i32;
            slot.seq = encode_nt4(&r.seq);
        } else {
            let seq = encode_nt4(&r.seq);
            out.l = 0;
            ks_put_bytes(&mut out, b"SQ\t");
            ks_put_c_bytes(&mut out, &r.name);
            ks_put_bytes(&mut out, b"\t");
            ks_put_u64(&mut out, r.seq.len() as u64);
            ks_put_bytes(&mut out, b"\n");
            let mut x = 0i64;
            let mut a = Vec::<mb_sai_t>::new();
            while x < r.seq.len() as i64 {
                let mut p = mb_sai_t::default();
                x = mb_bwt_smem(
                    &idx.bwt,
                    r.seq.len() as u32,
                    &seq,
                    x,
                    min_len as i64,
                    min_occ as i64,
                    &mut p,
                );
                if p.size > 0 {
                    a.push(p);
                }
            }
            for p in &a {
                write_intv(&idx, p, max_size_out, &mut sa, &mut out);
            }
            ks_put_bytes(&mut out, b"//\n");
            if let Err(error) = emit_kstring(&out, &mut emitted, &mut output_writer) {
                return (
                    1,
                    format!("[ERROR] failed to write fastmap output: {error}\n").into_bytes(),
                );
            }
        }
    }
    if max_seq > 1 && n_seq > 0 {
        if let Err(error) = process_batch_append(
            &idx,
            n_seq,
            &mut batch,
            min_len,
            min_occ,
            max_size_out,
            &mut sa,
            &mut out,
            &mut emitted,
            &mut tq,
            &mut output_writer,
        ) {
            return (
                1,
                format!("[ERROR] failed to write fastmap output: {error}\n").into_bytes(),
            );
        }
    }
    if let Some(writer) = output_writer {
        if let Err(error) = writer.flush() {
            return (
                1,
                format!("[ERROR] failed to write fastmap output: {error}\n").into_bytes(),
            );
        }
    }
    (0, emitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bwt::mb_bwt_init;
    use crate::l2bit::{l2b_ctg_t, l2b_t};

    #[test]
    fn raw_fastmap_reader_uses_kseq_crlf_handling_for_wrapped_records() {
        let mut reader = RawKseqReader {
            reader: Box::new(&b"@r\r\nAC\r\n\r\nGT\r\n+\r\n!!\r\n\r\n##\r\n"[..]),
            pending_header: None,
            eof: false,
        };
        assert_eq!(reader.try_read().unwrap().unwrap().seq, b"ACGT");
        assert!(reader.try_read().unwrap().is_none());
    }

    #[test]
    fn raw_fastmap_reader_checks_first_quality_line_for_empty_reads() {
        let input = &b"@empty\n\n+\n@next\nACGT\n+\n!!!!\n"[..];
        let mut reader = RawKseqReader {
            reader: Box::new(input),
            pending_header: None,
            eof: false,
        };
        let error = reader.try_read().unwrap_err();
        assert!(error.to_string().contains("0 bases and 5 quality bytes"), "{error}");
    }

    #[test]
    fn fastmap_rejects_zero_seed_length_in_both_modes() {
        for batch_size in ["1", "2"] {
            let args = ["fastmap", "-l", "0", "-b", batch_size, "index", "reads"].map(String::from);
            let (status, error) = main_fastmap(&args);
            let error = String::from_utf8(error).unwrap();
            assert_eq!(status, 1);
            assert!(error.contains("invalid minimum seed length"), "{error}");
        }
    }

    #[test]
    fn fastmap_rejects_nonpositive_min_interval_size() {
        for value in ["0", "-1"] {
            let args = ["fastmap", "-s", value, "index", "reads"].map(String::from);
            let (status, error) = main_fastmap(&args);
            assert_eq!(status, 1);
            assert_eq!(error, b"[ERROR] minimum interval size must be positive\n");
        }
    }

    #[test]
    fn fastmap_rejects_negative_coordinate_limit_and_missing_index() {
        let args = ["fastmap", "-w", "-1", "index", "reads"].map(String::from);
        assert_eq!(
            main_fastmap(&args),
            (
                1,
                b"[ERROR] maximum coordinate interval size must be nonnegative\n".to_vec()
            )
        );
        let args = ["fastmap", "/nonexistent/idx", "reads"].map(String::from);
        assert_eq!(
            main_fastmap(&args),
            (
                1,
                b"[ERROR] failed to load index '/nonexistent/idx'\n".to_vec()
            )
        );
    }

    #[test]
    fn write_intv_emits_interval_summary_and_size_cutoff() {
        let idx = mb_idx_t {
            is_meth: 0,
            l2b: l2b_t {
                tot_len: 100,
                n_ctg: 1,
                ctg: vec![l2b_ctg_t {
                    name: b"ctg".to_vec(),
                    len: 100,
                    off: 0,
                    ..Default::default()
                }],
                ..Default::default()
            },
            bwt: mb_bwt_init(),
        };
        let p = mb_sai_t {
            x: [5, 0],
            size: 3,
            info: (2 << 32) | 8,
        };
        let mut out = kstring_t::default();
        let mut sa = vec![0; 3];
        write_intv(&idx, &p, 2, &mut sa, &mut out);
        assert_eq!(String::from_utf8_lossy(&out.s[..out.l]), "EM\t2\t8\t3\t*\n");
    }

    #[test]
    fn fastmap_c_string_writer_truncates_at_nul() {
        let mut out = kstring_t::default();
        ks_put_c_bytes(&mut out, b"ctg\0hidden");
        assert_eq!(&out.s[..out.l], b"ctg");
    }

    #[test]
    fn usage_fastmap_formats_defaults_and_status() {
        let (status, text) = usage_fastmap(false, 19, 1, 20, 1);
        assert_eq!(status, 1);
        assert!(text.contains("Usage: minibwa fastmap"));
        assert!(text.contains("-l INT     min seed length [19]"));
    }

    #[test]
    fn main_fastmap_emits_smems_on_real_chrm_fixture() {
        let mut fq = std::env::temp_dir();
        fq.push(format!(
            "minibwa_rs_fastmap_{}_{}.fq",
            std::process::id(),
            crate::kommon::kom_realtime().to_bits()
        ));
        std::fs::write(
                &fq,
                b"@r0\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
            )
            .unwrap();
        let args = vec![
            "fastmap".to_string(),
            "-l".to_string(),
            "19".to_string(),
            "-w".to_string(),
            "2".to_string(),
            "minibwa/chrM-human".to_string(),
            fq.to_string_lossy().into_owned(),
        ];
        let (ret, out) = main_fastmap(&args);
        let out = String::from_utf8(out).unwrap();
        assert_eq!(ret, 0);
        assert!(out.starts_with("SQ\tr0\t"));
        assert!(out.contains("\nEM\t"));
        assert!(out.ends_with("//\n"));
        let _ = std::fs::remove_file(fq);
    }

    #[test]
    fn raw_kseq_reader_preserves_u_bases_for_fastmap_input() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_fastmap_raw_u_{}.fq",
            std::process::id()
        ));
        std::fs::write(&path, b"@r0 comment\nACUuT\n+\nIIIII\n").unwrap();

        let mut reader = RawKseqReader::open(&path.to_string_lossy()).expect("open raw fastq");
        let rec = reader.read().expect("read record");
        assert_eq!(rec.name, b"r0");
        assert_eq!(rec.seq, b"ACUuT");
        assert_eq!(encode_nt4(&rec.seq), vec![0, 1, 4, 4, 3]);
        assert!(reader.read().is_none());

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn raw_kseq_reader_preserves_non_utf8_name_and_sequence_bytes() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_fastmap_raw_bytes_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b">r\xff comment\nAC\xfeT\n").unwrap();

        let mut reader = RawKseqReader::open(&path.to_string_lossy()).expect("open raw fasta");
        let rec = reader.read().expect("read record");
        assert_eq!(rec.name, b"r\xff");
        assert_eq!(rec.seq, b"AC\xfeT");
        assert_eq!(encode_nt4(&rec.seq), vec![0, 1, 4, 3]);
        assert!(reader.read().is_none());

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn raw_kseq_reader_open_path_stops_at_nul_like_gzopen() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_fastmap_nul_path_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b">r0\nACGT\n").unwrap();
        let nul_path = format!("{}\0hidden", path.to_string_lossy());

        let mut reader = RawKseqReader::open(&nul_path).expect("open C-truncated path");
        let rec = reader.read().expect("read record");
        assert_eq!(rec.name, b"r0");
        assert_eq!(rec.seq, b"ACGT");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn raw_kseq_reader_seeks_header_inside_leading_garbage_like_kseq() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_fastmap_seek_header_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b"ignored bytes before >r0 comment\nACGT\n").unwrap();

        let mut reader = RawKseqReader::open(&path.to_string_lossy()).expect("open raw fasta");
        let rec = reader.read().expect("read record");
        assert_eq!(rec.name, b"r0");
        assert_eq!(rec.seq, b"ACGT");
        assert!(reader.read().is_none());

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn raw_kseq_reader_rejects_overlong_fastq_quality_like_kseq() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_fastmap_overlong_{}.fq",
            std::process::id()
        ));
        std::fs::write(&path, b"@bad\nACGT\n+\nFFFFF\n@next\nACGT\n+\nFFFF\n").unwrap();

        let mut reader = RawKseqReader::open(&path.to_string_lossy()).expect("open raw fastq");
        assert!(reader.read().is_none());

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn main_fastmap_returns_non_utf8_read_names_unchanged() {
        let fa = std::env::temp_dir().join(format!(
            "minibwa_rs_fastmap_raw_name_{}.fa",
            std::process::id()
        ));
        std::fs::write(
            &fa,
            b">r\xe9 c\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n",
        )
        .unwrap();
        let fa_arg = fa.to_str().unwrap().as_bytes().to_vec();
        let (ret, out) =
            main_fastmap(&[b"fastmap".to_vec(), b"minibwa/chrM-human".to_vec(), fa_arg]);
        let _ = std::fs::remove_file(&fa);
        assert_eq!(ret, 0);
        assert!(out.starts_with(b"SQ\tr\xe9\t50\n"));

        let (ret, out) = main_fastmap(&[&b"fastmap"[..], b"idx\xff", b"reads"]);
        assert_eq!(ret, 1);
        assert_eq!(out, b"[ERROR] failed to load index 'idx\xff'\n");
    }
}
