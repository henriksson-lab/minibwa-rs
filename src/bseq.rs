#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::diag::{diagln, Diag, LEVEL_ALWAYS};
use crate::gzip::{open_maybe_gzip, DEFAULT_INPUT_BUFFER};
use crate::mbpriv::mb_cstr_bytes;
use std::alloc::{alloc, dealloc, handle_alloc_error, Layout};
use std::fs::File;
use std::io::{self, BufRead, Read};
use std::ptr::NonNull;

const CHECK_PAIR_THRES: u64 = 1000000;

pub struct mb_opt_str_t {
    ptr: NonNull<u8>,
}

unsafe impl Send for mb_opt_str_t {}
unsafe impl Sync for mb_opt_str_t {}

impl mb_opt_str_t {
    #[inline]
    pub fn from_string(s: String) -> Self {
        let bytes = s.into_bytes();
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        let header = std::mem::size_of::<usize>();
        let size = header + bytes.len();
        let layout = Layout::from_size_align(size.max(header), std::mem::align_of::<usize>())
            .expect("valid optional string layout");
        let base = unsafe { alloc(layout) };
        let Some(base) = NonNull::new(base) else {
            handle_alloc_error(layout);
        };
        unsafe {
            (base.as_ptr() as *mut usize).write(bytes.len());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.as_ptr().add(header), bytes.len());
            Self {
                ptr: NonNull::new_unchecked(base.as_ptr().add(header)),
            }
        }
    }

    #[inline]
    fn len(&self) -> usize {
        unsafe {
            let header = std::mem::size_of::<usize>();
            *((self.ptr.as_ptr().sub(header)) as *const usize)
        }
    }

    #[inline]
    pub fn as_str(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(self.as_bytes())
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len()) }
    }
}

impl Clone for mb_opt_str_t {
    fn clone(&self) -> Self {
        Self::from_bytes(self.as_bytes())
    }
}

impl Drop for mb_opt_str_t {
    fn drop(&mut self) {
        let header = std::mem::size_of::<usize>();
        let len = self.len();
        let layout =
            Layout::from_size_align((header + len).max(header), std::mem::align_of::<usize>())
                .expect("valid optional string layout");
        unsafe {
            dealloc(self.ptr.as_ptr().sub(header), layout);
        }
    }
}

impl std::fmt::Debug for mb_opt_str_t {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        String::from_utf8_lossy(self.as_bytes()).fmt(f)
    }
}

impl PartialEq for mb_opt_str_t {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for mb_opt_str_t {}

impl From<String> for mb_opt_str_t {
    fn from(value: String) -> Self {
        Self::from_string(value)
    }
}

impl From<&str> for mb_opt_str_t {
    fn from(value: &str) -> Self {
        Self::from_bytes(value.as_bytes())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct mb_bseq1_t {
    pub l_seq: u64,
    pub id: u64,
    pub name: Box<[u8]>,
    pub seq: Box<[u8]>,
    pub qual: Option<mb_opt_str_t>,
    pub comment: Option<mb_opt_str_t>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct kvec_t<T> {
    pub n: usize,
    pub m: usize,
    pub a: Vec<T>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct kseq_t {
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
    pub seq: Vec<u8>,
    pub qual: Vec<u8>,
}

pub struct mb_bseq_file_s {
    pub records: Vec<kseq_t>,
    pub pos: usize,
    pub s: Option<mb_bseq1_t>,
    reader: Box<dyn BufRead + Send>,
    pub(crate) is_regular_file: bool,
    pending_header: Option<(u8, Vec<u8>)>,
    last_record_name: Option<Vec<u8>>,
    eof: bool,
    pub parse_error: bool,
    pub parse_error_after: Option<String>,
    pub parse_error_reported: bool,
    pub suppress_parse_warnings: bool,
    pub(crate) diag: Diag,
}
pub type mb_bseq_file_t = mb_bseq_file_s;

/// Original C global function `kvec_t` from `minibwa/bseq.c:8`.
pub fn kvec_t<T>() -> kvec_t<T> {
    kvec_t {
        n: 0,
        m: 0,
        a: Vec::new(),
    }
}

/// Original C static function `mb_qname_len` from `minibwa/bseq.h:26`.
pub fn mb_qname_len(s: &[u8]) -> i32 {
    let b = s;
    let l = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    if l >= 3 && b[l - 1].is_ascii_digit() && b[l - 2] == b'/' {
        (l - 2) as i32
    } else {
        l as i32
    }
}

/// Original C static function `mb_qname_same` from `minibwa/bseq.h:33`.
pub fn mb_qname_same(s1: &[u8], s2: &[u8]) -> i32 {
    let l1 = mb_qname_len(s1) as usize;
    let l2 = mb_qname_len(s2) as usize;
    (l1 == l2 && s1[..l1] == s2[..l2]) as i32
}

/// Original C global function `mb_bseq_open` from `minibwa/bseq.c:43`.
pub fn mb_bseq_open(fn_: Option<&str>) -> Option<mb_bseq_file_t> {
    try_mb_bseq_open(fn_).ok()
}

/// Open a plain or gzip sequence file, or read from stdin when given `None` or `"-"`.
pub fn try_mb_bseq_open(fn_: Option<&str>) -> io::Result<mb_bseq_file_t> {
    try_mb_bseq_open_bytes(fn_.map(str::as_bytes))
}

/// Like [`try_mb_bseq_open`], with the file name given as raw bytes, as C
/// receives it. On Unix, names that are not valid UTF-8 open as given.
pub fn try_mb_bseq_open_bytes(fn_: Option<&[u8]>) -> io::Result<mb_bseq_file_t> {
    let (raw, is_regular_file): (Box<dyn Read + Send>, bool) = match fn_ {
        Some(path) if cstr_bytes(path) != b"-" => {
            let file = File::open(crate::kommon::c_bytes_path(path))?;
            let is_regular_file = file.metadata().is_ok_and(|metadata| metadata.is_file());
            (Box::new(file), is_regular_file)
        }
        _ => (Box::new(io::stdin()), false),
    };
    let mut reader = open_bseq_reader(raw)?;
    reader.is_regular_file = is_regular_file;
    Ok(reader)
}

fn open_bseq_reader(raw: Box<dyn Read + Send>) -> io::Result<mb_bseq_file_t> {
    let reader = open_maybe_gzip(raw, DEFAULT_INPUT_BUFFER)?;
    Ok(mb_bseq_file_t {
        records: Vec::new(),
        pos: 0,
        s: None,
        reader,
        is_regular_file: false,
        pending_header: None,
        last_record_name: None,
        eof: false,
        parse_error: false,
        parse_error_after: None,
        parse_error_reported: false,
        suppress_parse_warnings: false,
        diag: Diag::process(),
    })
}

fn cstr_bytes(path: &[u8]) -> &[u8] {
    let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
    &path[..end]
}

/// Original C global function `mb_bseq_close` from `minibwa/bseq.c:55`.
pub fn mb_bseq_close(fp: Option<mb_bseq_file_t>) {
    drop(fp);
}

/// Original C static function `kstrdup` from `minibwa/bseq.c:62`.
pub fn kstrdup(s: &str) -> String {
    s.to_string()
}

/// Original C static function `kseq2bseq` from `minibwa/bseq.c:70`.
pub fn kseq2bseq(ks: kseq_t, s: &mut mb_bseq1_t, with_qual: i32, with_comment: i32) {
    kseq_to_bseq(ks, s, with_qual, with_comment, &Diag::process());
}

fn kseq_to_bseq(ks: kseq_t, s: &mut mb_bseq1_t, with_qual: i32, with_comment: i32, diag: &Diag) {
    if ks.name.is_empty() {
        diagln!(
            diag,
            LEVEL_ALWAYS,
            "[WARNING]\u{1b}[1;31m empty sequence name in the input.\u{1b}[0m"
        );
    }
    s.name = ks.name.into_boxed_slice();
    let mut seq = ks.seq;
    for c in &mut seq {
        if *c == b'u' || *c == b'U' {
            *c -= 1;
        }
    }
    s.l_seq = seq.len() as u64;
    s.seq = seq.into_boxed_slice();
    s.qual = if with_qual != 0 && !ks.qual.is_empty() {
        Some(mb_opt_str_t::from_bytes(&ks.qual))
    } else {
        None
    };
    s.comment = if with_comment != 0 && !ks.comment.is_empty() {
        Some(mb_opt_str_t::from_bytes(&ks.comment))
    } else {
        None
    };
}

pub(crate) fn append_kseq_line(field: &mut Vec<u8>, line: &[u8]) {
    field.extend_from_slice(line.strip_suffix(b"\n").unwrap_or(line));
    // kseq removes a trailing CR using the length of the accumulated field.
    if field.len() > 1 && field.last() == Some(&b'\r') {
        field.pop();
    }
}

/// Append one sequence line the way `kseq_read` does: the first byte is
/// consumed with `ks_getc` and the rest with `ks_getuntil2(..., append=1)`.
/// When that first byte is the last byte of the stream, `ks_getuntil2`
/// returns early without its trailing-CR trim, so a final lone `\r` is kept.
///
/// This matches C for every input length except exact multiples of kseq's
/// 16 KiB buffer, where C trims that `\r` too: `ks_getuntil2` only sees EOF
/// after a short read (UPSTREAM_BUGS D5). Rust keeps the size-independent
/// behaviour.
pub(crate) fn append_kseq_seq_line(field: &mut Vec<u8>, line: &[u8]) {
    if line.len() == 1 && line[0] != b'\n' {
        field.push(line[0]);
    } else {
        append_kseq_line(field, line);
    }
}

pub(crate) fn is_kseq_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

fn read_record<const FALLIBLE: bool>(fp: &mut mb_bseq_file_t) -> io::Result<Option<kseq_t>> {
    if fp.parse_error || fp.eof {
        return Ok(None);
    }
    let (start_ch, header) = if let Some(header) = fp.pending_header.take() {
        header
    } else {
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = fp.reader.read_until(b'\n', &mut line)?;
            if n == 0 {
                fp.eof = true;
                return Ok(None);
            }
            if let Some(pos) = line.iter().position(|&c| c == b'>' || c == b'@') {
                break (line[pos], line[pos + 1..].to_vec());
            }
        }
    };
    // A `>`/`@` with nothing after it starts no record. Like the final lone
    // `\r` above, C differs only when the input length is an exact multiple of
    // 16 KiB (UPSTREAM_BUGS D5).
    if header.is_empty() {
        fp.eof = true;
        return Ok(None);
    }
    let split = header
        .iter()
        .position(|&c| is_kseq_space(c))
        .unwrap_or(header.len());
    let name = header[..split].to_vec();
    let mut comment = Vec::new();
    if let Some(rest) = header.get(split + 1..) {
        append_kseq_line(&mut comment, rest);
    }
    let mut seq = Vec::new();
    let mut plus_complete = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = fp.reader.read_until(b'\n', &mut line)?;
        if n == 0 {
            fp.eof = true;
            break;
        }
        if line.first() == Some(&b'\n') {
            continue;
        }
        if line[0] == b'>' || line[0] == b'@' {
            fp.pending_header = Some((line[0], line[1..].to_vec()));
            break;
        }
        if line[0] == b'+' {
            plus_complete = Some(line.ends_with(b"\n"));
            break;
        }
        append_kseq_seq_line(&mut seq, &line);
    }
    let validate = FALLIBLE && cfg!(feature = "validateinput");
    if validate && start_ch == b'@' && plus_complete.is_none() {
        fp.parse_error = true;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "FASTQ record '{}' is missing the '+' separator",
                String::from_utf8_lossy(&name)
            ),
        ));
    }
    let mut qual = Vec::new();
    if let Some(plus_complete) = plus_complete {
        let mut saw_quality = false;
        if plus_complete {
            loop {
                line.clear();
                if fp.reader.read_until(b'\n', &mut line)? == 0 {
                    fp.eof = true;
                    break;
                }
                saw_quality = true;
                append_kseq_line(&mut qual, &line);
                if qual.len() >= seq.len() {
                    break;
                }
            }
        }
        // A truncated or wrong-length quality is always an error (DECISIONS D1):
        // without one, every later record would be dropped with exit 0.
        if !plus_complete || (validate && !saw_quality) {
            fp.parse_error = true;
            if FALLIBLE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "FASTQ record '{}' is missing the quality line",
                        String::from_utf8_lossy(&name)
                    ),
                ));
            }
            return Ok(None);
        }
        if qual.len() != seq.len() {
            fp.parse_error = true;
            if FALLIBLE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "FASTQ record '{}' has {} bases and {} quality bytes",
                        String::from_utf8_lossy(&name),
                        seq.len(),
                        qual.len()
                    ),
                ));
            }
            return Ok(None);
        }
    }
    let rec = kseq_t {
        name,
        comment,
        seq,
        qual,
    };
    fp.pos += 1;
    fp.last_record_name = Some(rec.name.clone());
    Ok(Some(rec))
}

fn next_record<const FALLIBLE: bool>(fp: &mut mb_bseq_file_t) -> io::Result<Option<kseq_t>> {
    match read_record::<FALLIBLE>(fp) {
        Ok(record) => Ok(record),
        Err(error) => {
            fp.eof = true;
            if FALLIBLE {
                Err(error)
            } else {
                Ok(None)
            }
        }
    }
}

/// Original C global function `mb_bseq_read` from `minibwa/bseq.c:85`.
pub fn mb_bseq_read(
    fp: &mut mb_bseq_file_t,
    chunk_size: i64,
    with_qual: i32,
    with_comment: i32,
    frag_mode: i32,
    min_cnt: i32,
    max_chunk_size: i64,
    n_: &mut i32,
) -> Vec<mb_bseq1_t> {
    let records = read_chunk::<false>(
        fp,
        chunk_size,
        with_qual,
        with_comment,
        frag_mode,
        min_cnt,
        max_chunk_size,
    )
    .unwrap_or_default();
    *n_ = records.len() as i32;
    records
}

/// Read a batch of sequences and report I/O failures. With `validateinput`,
/// malformed FASTQ records also return `InvalidData`.
pub fn try_mb_bseq_read(
    fp: &mut mb_bseq_file_t,
    chunk_size: i64,
    with_qual: i32,
    with_comment: i32,
    frag_mode: i32,
    min_cnt: i32,
    max_chunk_size: i64,
) -> io::Result<Vec<mb_bseq1_t>> {
    read_chunk::<true>(
        fp,
        chunk_size,
        with_qual,
        with_comment,
        frag_mode,
        min_cnt,
        max_chunk_size,
    )
}

fn read_chunk<const FALLIBLE: bool>(
    fp: &mut mb_bseq_file_t,
    chunk_size: i64,
    with_qual: i32,
    with_comment: i32,
    frag_mode: i32,
    min_cnt: i32,
    mut max_chunk_size: i64,
) -> io::Result<Vec<mb_bseq1_t>> {
    let mut size = 0i64;
    let mut a = Vec::new();
    if let Some(s) = fp.s.take() {
        size = s.l_seq as i64;
        a.push(s);
    }
    if max_chunk_size < chunk_size {
        max_chunk_size = chunk_size;
    }
    while let Some(ks) = next_record::<FALLIBLE>(fp)? {
        let mut s = mb_bseq1_t::default();
        kseq_to_bseq(ks, &mut s, with_qual, with_comment, &fp.diag);
        size += s.l_seq as i64;
        a.push(s);
        let to_stop = chunk_size <= 0
            || max_chunk_size <= 0
            || size >= max_chunk_size
            || (size >= chunk_size && a.len() >= min_cnt as usize);
        if to_stop {
            if frag_mode != 0
                && a.last()
                    .map(|x| x.l_seq < CHECK_PAIR_THRES)
                    .unwrap_or(false)
            {
                while let Some(ks) = next_record::<FALLIBLE>(fp)? {
                    let mut s = mb_bseq1_t::default();
                    kseq_to_bseq(ks, &mut s, with_qual, with_comment, &fp.diag);
                    if mb_qname_same(&s.name, &a[a.len() - 1].name) != 0 {
                        a.push(s);
                    } else {
                        fp.s = Some(s);
                        break;
                    }
                }
            }
            break;
        }
    }
    if fp.parse_error && !fp.parse_error_reported && !fp.suppress_parse_warnings {
        if let Some(last) = a.last() {
            // C prints the name with `%s`: raw bytes, up to the first NUL.
            let mut line =
                b"[WARNING]\x1b[1;31m failed to parse the FASTA/FASTQ record next to '".to_vec();
            line.extend_from_slice(mb_cstr_bytes(&last.name));
            line.extend_from_slice(b"'. Continue anyway.\x1b[0m\n");
            fp.diag.emit_bytes(LEVEL_ALWAYS, &line);
        } else {
            diagln!(
                fp.diag,
                LEVEL_ALWAYS,
                "[WARNING]\u{1b}[1;31m failed to parse the first FASTA/FASTQ record. Continue anyway.\u{1b}[0m"
            );
        }
        fp.parse_error_reported = true;
    }
    Ok(a)
}

/// Original C global function `mb_bseq_read_frag` from `minibwa/bseq.c:133`.
pub fn mb_bseq_read_frag(
    n_fp: i32,
    fp: &mut [mb_bseq_file_t],
    chunk_size: i64,
    with_qual: i32,
    with_comment: i32,
    n_: &mut i32,
) -> Vec<mb_bseq1_t> {
    let count = (n_fp.max(0) as usize).min(fp.len());
    let records = read_fragments::<false>(&mut fp[..count], chunk_size, with_qual, with_comment)
        .unwrap_or_default();
    *n_ = records.len() as i32;
    records
}

/// Read corresponding sequences across input files and report I/O failures.
/// With `validateinput`, malformed FASTQ records and unequal input record
/// counts also return `InvalidData`.
pub fn try_mb_bseq_read_frag(
    fp: &mut [mb_bseq_file_t],
    chunk_size: i64,
    with_qual: i32,
    with_comment: i32,
) -> io::Result<Vec<mb_bseq1_t>> {
    read_fragments::<true>(fp, chunk_size, with_qual, with_comment)
}

fn read_fragments<const FALLIBLE: bool>(
    fp: &mut [mb_bseq_file_t],
    chunk_size: i64,
    with_qual: i32,
    with_comment: i32,
) -> io::Result<Vec<mb_bseq1_t>> {
    let mut size = 0i64;
    let mut a = Vec::new();
    let n_fp = fp.len();
    if n_fp == 0 {
        return Ok(a);
    }
    let diag = fp[0].diag.clone();
    loop {
        let mut read = Vec::with_capacity(n_fp);
        let mut n_read = 0;
        for f in &mut *fp {
            let rec = next_record::<FALLIBLE>(f)?;
            if rec.is_some() {
                n_read += 1;
            }
            read.push(rec);
        }
        if n_read < n_fp {
            if n_read > 0 {
                if FALLIBLE && cfg!(feature = "validateinput") {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "query files have different number of records",
                    ));
                }
                diagln!(
                    diag,
                    LEVEL_ALWAYS,
                    "[W::mb_bseq_read_frag]\u{1b}[1;31m query files have different number of records; extra records skipped.\u{1b}[0m"
                );
            }
            break;
        }
        for rec in read.into_iter().flatten() {
            let mut s = mb_bseq1_t::default();
            kseq_to_bseq(rec, &mut s, with_qual, with_comment, &diag);
            size += s.l_seq as i64;
            a.push(s);
        }
        if size >= chunk_size {
            break;
        }
    }
    Ok(a)
}

/// Original C global function `mb_bseq_eof` from `minibwa/bseq.c:163`.
pub fn mb_bseq_eof(fp: &mb_bseq_file_t) -> i32 {
    (fp.eof && fp.s.is_none()) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_fastq_uses_kseq_crlf_handling_for_each_field() {
        let input = &b"@r\r\nAC\r\n\r\nGT\r\n+\r\n!!\r\n\r\n##\r\n"[..];
        let mut reader = open_bseq_reader(Box::new(input)).unwrap();
        let records = try_mb_bseq_read(&mut reader, 100, 1, 0, 0, 0, 100).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(&*records[0].seq, b"ACGT");
        assert_eq!(records[0].qual.as_ref().unwrap().as_bytes(), b"!!##");
    }

    #[test]
    fn optional_text_checks_utf8_without_altering_bytes() {
        let value = mb_opt_str_t::from_bytes(b"comment\xff");
        assert_eq!(value.as_bytes(), b"comment\xff");
        assert!(value.as_str().is_err());
        assert_eq!(
            mb_opt_str_t::from("valid text").as_str().unwrap(),
            "valid text"
        );
    }

    #[test]
    fn fallible_read_reports_io_errors() {
        struct ReadThenFail(Option<&'static [u8]>);

        impl Read for ReadThenFail {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let mut bytes = self.0.take().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::ConnectionReset, "test input failure")
                })?;
                bytes.read(buf)
            }
        }

        let mut reader =
            open_bseq_reader(Box::new(ReadThenFail(Some(b">read\nACGT\n")))).expect("open fixture");
        let error = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    }

    #[test]
    fn non_utf8_sequence_and_name_bytes_are_kept_raw() {
        let mut reader = open_bseq_reader(Box::new(&b">r\xe9ad\nAC\xffT\n>next\nACGT\n"[..]))
            .expect("open fixture");
        let records = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).expect("read records");
        assert_eq!(records.len(), 2);
        assert_eq!(&*records[0].name, b"r\xe9ad");
        assert_eq!(&*records[0].seq, b"AC\xffT");
        assert_eq!(records[0].l_seq, 4);
        assert_eq!(&*records[1].name, b"next");
    }

    #[test]
    fn final_lone_carriage_return_in_sequence_is_kept_like_kseq() {
        // kseq_read reads the first byte of a sequence line with ks_getc; at
        // EOF ks_getuntil2 then returns before trimming the CR. This is C's
        // behaviour except when the input is an exact multiple of 16 KiB,
        // where C trims the CR (UPSTREAM_BUGS D5); Rust does not copy that.
        let mut reader = open_bseq_reader(Box::new(&b">a\nACGT\n\r"[..])).expect("open fixture");
        let records = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).unwrap();
        assert_eq!(&*records[0].seq, b"ACGT\r");

        // A longer last line without a newline still loses one CR.
        let mut reader = open_bseq_reader(Box::new(&b">a\nACGT\nAC\r"[..])).expect("open fixture");
        let records = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).unwrap();
        assert_eq!(&*records[0].seq, b"ACGTAC");

        // A lone CR line followed by a newline is trimmed.
        let mut reader = open_bseq_reader(Box::new(&b">a\nACGT\n\r\n"[..])).expect("open fixture");
        let records = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).unwrap();
        assert_eq!(&*records[0].seq, b"ACGT");
    }

    #[test]
    fn parse_warning_prints_raw_name_bytes_up_to_nul() {
        // C prints the last good name with `%s`: raw bytes, stopping at NUL.
        let input = &b"@r\xe9ad\0tail c\nACGTACGTAC\n+\nIIIIIIIIII\n@bad\nACGT\n+\nII\n"[..];
        let mut reader = open_bseq_reader(Box::new(input)).unwrap();
        reader.diag = Diag::buffered();
        let mut n = 0;
        let records = mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100, &mut n);
        assert_eq!(records.len(), 1);
        assert_eq!(
            reader.diag.take_buffered(),
            b"[WARNING]\x1b[1;31m failed to parse the FASTA/FASTQ record next to 'r\xe9ad'. Continue anyway.\x1b[0m\n"
        );
    }

    #[test]
    fn kseq_name_stops_at_vertical_tab() {
        let mut reader =
            open_bseq_reader(Box::new(&b">read\x0bcomment\nACGT\n"[..])).expect("open fixture");
        let records = try_mb_bseq_read(&mut reader, 100, 0, 1, 0, 0, 100).expect("read sequence");
        assert_eq!(&*records[0].name, b"read");
        assert_eq!(records[0].comment.as_ref().unwrap().as_bytes(), b"comment");
    }

    #[test]
    fn kseq_trims_carriage_return_based_on_comment_length() {
        let input = &b">first \r\nACGT\n>second a\r\nACGT\n>"[..];
        let mut reader = open_bseq_reader(Box::new(input)).unwrap();
        let records = try_mb_bseq_read(&mut reader, 100, 0, 1, 0, 0, 100).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].comment.as_ref().unwrap().as_bytes(), b"\r");
        assert_eq!(records[1].comment.as_ref().unwrap().as_bytes(), b"a");
    }

    #[test]
    fn zero_length_fastq_record_consumes_its_quality_line() {
        let input = &b"@empty\n\n+\n\n@next\nACGT\n+\n!!!!\n"[..];
        let mut reader = open_bseq_reader(Box::new(input)).unwrap();
        let records = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).unwrap();
        assert_eq!(records.len(), 2);
        assert!(records[0].seq.is_empty());
        assert_eq!(&*records[1].name, b"next");
    }

    #[cfg(feature = "validateinput")]
    #[test]
    fn fallible_reads_reject_malformed_fastq_with_validation() {
        for (src, diagnostic) in [
            (&b"@read\nACGT\n"[..], "missing the '+' separator"),
            (&b"@read\n+"[..], "missing the quality line"),
            (&b"@read\n+\n"[..], "missing the quality line"),
            (&b"@read\n+\n@after\n"[..], "0 bases and 6 quality bytes"),
            (&b"@read\nACGT\n+\n!!\n"[..], "4 bases and 2 quality bytes"),
            (
                &b"@read\nACGT\n+\n!!!!!\n"[..],
                "4 bases and 5 quality bytes",
            ),
        ] {
            let mut reader = open_bseq_reader(Box::new(src)).expect("open fixture");
            let error = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains(diagnostic));

            let mut readers = [
                open_bseq_reader(Box::new(&b"@read\nACGT\n+\n!!!!\n"[..])).expect("open mate"),
                open_bseq_reader(Box::new(src)).expect("open fixture"),
            ];
            let error = try_mb_bseq_read_frag(&mut readers, 100, 0, 0).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains(diagnostic));
        }
    }

    #[cfg(not(feature = "validateinput"))]
    #[test]
    fn fallible_read_accepts_fastq_without_separator_by_default() {
        let mut reader = open_bseq_reader(Box::new(&b"@read\nACGT\n"[..])).expect("open fixture");
        let records = try_mb_bseq_read(&mut reader, 100, 0, 0, 0, 0, 100).expect("read sequence");
        assert_eq!(records.len(), 1);
        assert_eq!(&*records[0].seq, b"ACGT");
    }

    #[test]
    fn qname_helpers_strip_pair_suffixes() {
        assert_eq!(mb_qname_len(b"read/1"), 4);
        assert_eq!(mb_qname_len(b"read/x"), 6);
        assert_eq!(mb_qname_same(b"read/1", b"read/2"), 1);
        assert_eq!(mb_qname_same(b"read/1", b"readx/2"), 0);
    }

    #[test]
    fn qname_helpers_stop_at_nul_like_strlen() {
        assert_eq!(mb_qname_len(b"read\0hidden/1"), 4);
        assert_eq!(mb_qname_same(b"read\0left/1", b"read\0right/2"), 1);
        assert_eq!(mb_qname_same(b"read1\0x", b"read2\0x"), 0);
    }

    #[test]
    fn read_real_chrm_fasta_chunk() {
        let mut fp = mb_bseq_open(Some("minibwa/test/chrM-human.fa.gz")).expect("open fasta");
        let mut n = 0;
        let reads = mb_bseq_read(&mut fp, 1_000_000, 0, 1, 0, 1, 1_000_000, &mut n);
        assert_eq!(n, 1);
        assert_eq!(&*reads[0].name, b"chrM");
        assert_eq!(reads[0].l_seq, 16569);
        assert!(reads[0].seq.starts_with(b"GATCACAGGTCTATCACCCT"));
        assert_eq!(mb_bseq_eof(&fp), 1);
    }

    #[test]
    fn read_real_paired_fragments_from_two_files() {
        let fp1 = mb_bseq_open(Some("minibwa/test/chrM-read_1.fa.gz")).expect("open read1");
        let fp2 = mb_bseq_open(Some("minibwa/test/chrM-read_2.fa.gz")).expect("open read2");
        let mut fps = vec![fp1, fp2];
        let mut n = 0;
        let reads = mb_bseq_read_frag(2, &mut fps, 200, 0, 0, &mut n);
        assert_eq!(n, 2);
        assert_eq!(reads.len(), 2);
        assert_eq!(mb_qname_same(&reads[0].name, &reads[1].name), 1);
        assert!(reads[0].l_seq > 0);
        assert!(reads[1].l_seq > 0);
    }

    #[test]
    fn read_sequence_keeps_internal_marker_characters() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_internal_markers_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b">r0\nAC@GT+AC\n>r1\nTT\n").unwrap();
        let mut fp = mb_bseq_open(Some(&path.to_string_lossy())).expect("open marker fasta");
        let mut n = 0;
        let reads = mb_bseq_read(&mut fp, 1_000_000, 0, 0, 0, 1, 1_000_000, &mut n);
        assert_eq!(n, 2);
        assert_eq!(&*reads[0].name, b"r0");
        assert_eq!(&*reads[0].seq, b"AC@GT+AC");
        assert_eq!(&*reads[1].name, b"r1");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn read_sequence_strips_only_one_cr_before_lf_like_kseq() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_extra_cr_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b">r0\nAC\r\r\n").unwrap();
        let mut fp = mb_bseq_open(Some(&path.to_string_lossy())).expect("open CR fasta");
        let mut n = 0;
        let reads = mb_bseq_read(&mut fp, 1_000_000, 0, 0, 0, 1, 1_000_000, &mut n);
        assert_eq!(n, 1);
        assert_eq!(&*reads[0].seq, b"AC\r");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn read_fastq_preserves_raw_quality_and_comment_bytes() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_raw_qual_comment_{}.fq",
            std::process::id()
        ));
        std::fs::write(&path, b"@r0 comment\xff\nACGT\n+\n!\xff#$\n").unwrap();
        let mut fp = mb_bseq_open(Some(&path.to_string_lossy())).expect("open raw fastq");
        let mut n = 0;
        let reads = mb_bseq_read(&mut fp, 1_000_000, 1, 1, 0, 1, 1_000_000, &mut n);
        assert_eq!(n, 1);
        assert_eq!(&*reads[0].name, b"r0");
        assert_eq!(
            reads[0].comment.as_ref().unwrap().as_bytes(),
            b"comment\xff"
        );
        assert_eq!(reads[0].qual.as_ref().unwrap().as_bytes(), b"!\xff#$");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn bseq_open_path_stops_at_nul_like_gzopen() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_nul_path_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b">r0\nACGT\n").unwrap();
        let nul_path = format!("{}\0hidden", path.to_string_lossy());

        let mut fp = mb_bseq_open(Some(&nul_path)).expect("open C-truncated path");
        let mut n = 0;
        let reads = mb_bseq_read(&mut fp, 1_000_000, 0, 0, 0, 1, 1_000_000, &mut n);
        assert_eq!(n, 1);
        assert_eq!(&*reads[0].name, b"r0");
        assert_eq!(&*reads[0].seq, b"ACGT");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn fasta_header_plus_line_reads_quality_like_kseq() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_fasta_plus_quality_{}.fa",
            std::process::id()
        ));
        std::fs::write(&path, b">r0\nACGT\n+\n!!!!\n").unwrap();
        let mut fp = mb_bseq_open(Some(&path.to_string_lossy())).expect("open plus fasta");
        let mut n = 0;
        let reads = mb_bseq_read(&mut fp, 1_000_000, 1, 0, 0, 1, 1_000_000, &mut n);
        assert_eq!(n, 1);
        assert_eq!(&*reads[0].seq, b"ACGT");
        assert_eq!(reads[0].qual.as_ref().unwrap().as_bytes(), b"!!!!");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn read_frag_does_not_report_truncated_quality_warning_state() {
        let good = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_frag_good_{}.fq",
            std::process::id()
        ));
        let bad = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_frag_bad_{}.fq",
            std::process::id()
        ));
        std::fs::write(&good, b"@r0\nACGT\n+\n!!!!\n").unwrap();
        std::fs::write(&bad, b"@r0\nACGT\n+\n!!\n").unwrap();
        let fp1 = mb_bseq_open(Some(&good.to_string_lossy())).expect("open good fastq");
        let fp2 = mb_bseq_open(Some(&bad.to_string_lossy())).expect("open bad fastq");
        let mut fps = vec![fp1, fp2];
        let mut n = 0;
        let reads = mb_bseq_read_frag(2, &mut fps, 1_000_000, 1, 0, &mut n);
        assert_eq!(n, 0);
        assert!(reads.is_empty());
        assert!(fps[1].parse_error);
        assert!(!fps[1].parse_error_reported);
        let _ = std::fs::remove_file(good);
        let _ = std::fs::remove_file(bad);
    }

    #[test]
    fn read_parse_error_after_chunk_boundary_is_first_record_state() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bseq_parse_boundary_{}.fq",
            std::process::id()
        ));
        std::fs::write(&path, b"@good\nACGT\n+\nFFFF\n@bad\nACGTACGT\n+\nFFFF\n").unwrap();
        let mut fp = mb_bseq_open(Some(&path.to_string_lossy())).expect("open fastq");
        let mut n = 0;

        let first = mb_bseq_read(&mut fp, 4, 1, 0, 0, 1, 4, &mut n);
        assert_eq!(n, 1);
        assert_eq!(&*first[0].name, b"good");
        assert!(!fp.parse_error);

        let second = mb_bseq_read(&mut fp, 4, 1, 0, 0, 1, 4, &mut n);
        assert_eq!(n, 0);
        assert!(second.is_empty());
        assert!(fp.parse_error);
        assert!(fp.parse_error_after.is_none());

        let _ = std::fs::remove_file(path);
    }
}
