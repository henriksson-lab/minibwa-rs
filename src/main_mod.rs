#![allow(unused_variables, dead_code, non_snake_case, non_camel_case_types)]

use crate::bwt::{mb_bwt_destroy, mb_bwt_load, mb_bwt_rank2a, mb_bwt_sa, mb_bwt_sa_batch};
use crate::fastmap::main_fastmap;
use crate::index::{main_fa2bit, main_genbwt, main_genraw, main_gensa, main_index, main_raw2bwt};
use crate::ketopt::{ketopt, ketopt_t, ko_longopt_t};
use crate::kommon::{
    kom_atoi, kom_cputime, kom_parse_num, kom_peakrss, kom_realtime, kom_splitmix64,
};
use crate::l2bit::{l2b_getseq, l2b_load};
use crate::map_main::{main_map, main_mem};
use std::io::{self, Write};

pub const MB_VERSION: &str = "0.7-r429-dirty";

fn c_bytes(s: &[u8]) -> &[u8] {
    let len = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    &s[..len]
}

fn c_str_eq(s: &[u8], expected: &str) -> bool {
    c_bytes(s) == expected.as_bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum mb_bench_type_t {
    MB_BENCH_2A = 0,
    MB_BENCH_SA = 1,
    MB_BENCH_MSA = 2,
}

/// Original C static function `usage` from `minibwa/main.c:23`.
pub fn usage(to_stdout: bool, is_long: i32) -> (i32, String) {
    let mut out = String::new();
    out.push_str("Usage: minibwa <command> <arguments>\n");
    out.push_str("Commands:\n");
    if is_long != 0 {
        out.push_str("  General:\n");
        out.push_str("    index      index reference FASTA\n");
        out.push_str("    map        read alignment\n");
        out.push_str("    mem        legacy bwa-mem CLI (not recommended)\n");
        out.push_str("    version    print the version number\n");
        out.push_str("  Separate indexing routines:\n");
        out.push_str("    fa2bit     convert FASTA to the long-2bit format\n");
        out.push_str("    genraw     generate BWT from pac with the BWT-SW algorithm\n");
        out.push_str("    raw2bwt    recode bwtgen raw BWT\n");
        out.push_str("    gensa      generate sampled SA from BWT\n");
        out.push_str("    genbwt     generate BWT+SSA from long-2bit with libsais\n");
        out.push_str("  Debugging:\n");
        out.push_str("    bench      performance evaluation\n");
        out.push_str("    fastmap    test seeding strategies\n");
        out.push_str("    getref     get the reference genome from .l2b\n");
        out.push_str("  Help:\n");
        out.push_str("    --help     print this help message\n");
    } else {
        out.push_str("  index      index reference FASTA\n");
        out.push_str("  map        read alignment\n");
        out.push_str("  mem        legacy bwa-mem CLI (not recommended)\n");
        out.push_str("  version    print the version number\n");
    }
    (if to_stdout { 0 } else { 1 }, out)
}

/// Original C global function `main` from `minibwa/main.c:49`.
pub fn main<A: AsRef<[u8]>>(argv: &[A]) -> i32 {
    let argc = argv.len();
    let argv = argv.iter().map(|arg| arg.as_ref()).collect::<Vec<_>>();
    let _ = kom_realtime();
    if argc <= 1 {
        return usage(true, 0).0;
    }
    let ret = if c_str_eq(argv[1], "index") {
        main_index(&argv[1..]).0
    } else if c_str_eq(argv[1], "map") {
        main_map(&argv[1..]).0
    } else if c_str_eq(argv[1], "mem") {
        main_mem(&argv[1..]).0
    } else if c_str_eq(argv[1], "fa2bit") {
        main_fa2bit(&argv[1..]).0
    } else if c_str_eq(argv[1], "genraw") {
        main_genraw(&argv[1..]).0
    } else if c_str_eq(argv[1], "raw2bwt") {
        main_raw2bwt(&argv[1..]).0
    } else if c_str_eq(argv[1], "genbwt") {
        main_genbwt(&argv[1..]).0
    } else if c_str_eq(argv[1], "gensa") {
        main_gensa(&argv[1..]).0
    } else if c_str_eq(argv[1], "getref") {
        main_getref(&argv[1..]).0
    } else if c_str_eq(argv[1], "bench") {
        main_bench(&argv[1..]).0
    } else if c_str_eq(argv[1], "fastmap") {
        main_fastmap(&argv[1..]).0
    } else if c_str_eq(argv[1], "--help") {
        return usage(true, 1).0;
    } else if c_str_eq(argv[1], "version") {
        return 0;
    } else {
        return 1;
    };
    let _ = (kom_cputime(), kom_peakrss());
    ret
}

pub fn usage_getref(to_stdout: bool) -> (i32, String) {
    (
        if to_stdout { 0 } else { 1 },
        "Usage: minibwa getref <ref.l2b>\n".to_string(),
    )
}

/// `getref`, writing the reference FASTA to `writer`.
///
/// Arguments are raw bytes (`String`, `&str` and `Vec<u8>` all work), so file
/// names need not be valid UTF-8. Returns the status and the stderr text.
pub fn main_getref_write<A: AsRef<[u8]>, W: Write>(argv: &[A], writer: &mut W) -> (i32, Vec<u8>) {
    let Some(path) = argv.get(1).map(|arg| c_bytes(arg.as_ref())) else {
        let (ret, text) = usage_getref(false);
        return (ret, text.into_bytes());
    };
    let Some(l2b) = l2b_load(crate::kommon::c_bytes_path(path)) else {
        return (
            1,
            [
                &b"[ERROR] failed to load the long-2bit reference '"[..],
                path,
                b"'\n",
            ]
            .concat(),
        );
    };
    for (i, ctg) in l2b.ctg.iter().take(l2b.n_ctg as usize).enumerate() {
        let header = writer
            .write_all(b">")
            .and_then(|()| writer.write_all(&ctg.name))
            .and_then(|()| writer.write_all(b"\n"));
        if let Err(error) = header {
            return (
                1,
                format!("[ERROR] failed to write reference: {error}\n").into_bytes(),
            );
        }
        let mut seq = vec![0u8; ctg.len as usize];
        l2b_getseq(&l2b, i as i64, 0, ctg.len as i64, &mut seq);
        for base in &mut seq {
            *base = b"ACGTN"[*base as usize];
        }
        if let Err(error) = writer
            .write_all(&seq)
            .and_then(|()| writer.write_all(b"\n"))
        {
            return (
                1,
                format!("[ERROR] failed to write reference: {error}\n").into_bytes(),
            );
        }
    }
    (0, Vec::new())
}

/// `getref`: returns the status and, on success, the reference FASTA bytes
/// (contig names are passed through unchanged); on failure, the error text.
pub fn main_getref<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>) {
    let mut out = Vec::new();
    let (ret, err) = main_getref_write(argv, &mut out);
    if ret == 0 {
        (ret, out)
    } else {
        (ret, err)
    }
}

/// Original C static function `usage_bench` from `minibwa/main.c:78`.
pub fn usage_bench(to_stdout: bool, intv: i32) -> (i32, String) {
    let mut out = String::new();
    out.push_str("Usage: minibwa bench [options] <in.mbw>\n");
    out.push_str("Options:\n");
    out.push_str("  -b STR         type: 2a, sa or msa [2a]\n");
    out.push_str("  -n NUM         number of data points [1m]\n");
    out.push_str(&format!(
        "  -v INT         interval size for msa [{}]\n",
        intv
    ));
    out.push_str("  -p             print results for each data point\n");
    out.push_str("  -1             use unbatched sa for msa\n");
    out.push_str("  --help         print this help message\n");
    (if to_stdout { 0 } else { 1 }, out)
}

/// Original C global function `main_bench` from `minibwa/main.c:85`.
///
/// Returns the status, the stdout bytes and the stderr bytes.
pub fn main_bench<A: AsRef<[u8]>>(argv: &[A]) -> (i32, Vec<u8>, Vec<u8>) {
    let mut values = Vec::new();
    match main_bench_write(argv, &mut values) {
        Ok((ret, out, err)) => {
            values.extend_from_slice(&out);
            (ret, values, err)
        }
        Err(error) => (1, Vec::new(), format!("ERROR: {error}\n").into_bytes()),
    }
}

/// `bench`, writing the `-p` values to `values` as they are computed.
///
/// Returns the status, any other stdout text (usage), and the stderr text.
/// Failures to write `values` are returned as errors.
pub fn main_bench_write<A: AsRef<[u8]>>(
    argv: &[A],
    values: &mut dyn Write,
) -> io::Result<(i32, Vec<u8>, Vec<u8>)> {
    let long_opts = [ko_longopt_t {
        name: Some("help".into()),
        has_arg: 0,
        val: 901,
    }];
    let argc = argv.len() as i32;
    let mut args = argv
        .iter()
        .map(|arg| arg.as_ref().to_vec())
        .collect::<Vec<_>>();
    let mut o = ketopt_t::<Vec<u8>>::init();
    let mut type_ = mb_bench_type_t::MB_BENCH_2A;
    let mut x = 11u64;
    let mut cs = 1u64;
    let mut n = 1_000_000i64;
    let mut print_val = 0;
    let mut use_single = 0;
    let mut intv = 20i32;
    loop {
        let c = ketopt(&mut o, argc, &mut args, 1, "pn:b:v:1", Some(&long_opts));
        if c < 0 {
            break;
        }
        if c == 'n' as i32 {
            n = kom_parse_num(&String::from_utf8_lossy(o.arg.as_deref().unwrap_or(b"0"))).0;
        } else if c == 'p' as i32 {
            print_val = 1;
        } else if c == '1' as i32 {
            use_single = 1;
        } else if c == 'v' as i32 {
            intv = kom_atoi(&String::from_utf8_lossy(o.arg.as_deref().unwrap_or(b"0")));
        } else if c == 'b' as i32 {
            let arg = o.arg.as_deref().unwrap_or(b"2a");
            type_ = if c_str_eq(arg, "2a") {
                mb_bench_type_t::MB_BENCH_2A
            } else if c_str_eq(arg, "sa") {
                mb_bench_type_t::MB_BENCH_SA
            } else if c_str_eq(arg, "msa") {
                mb_bench_type_t::MB_BENCH_MSA
            } else {
                return Ok((
                    1,
                    Vec::new(),
                    [&b"[ERROR] unknown benchmark type '"[..], arg, b"'\n"].concat(),
                ));
            };
        } else if c == 901 {
            let (ret, out) = usage_bench(true, intv);
            return Ok((ret, out.into_bytes(), Vec::new()));
        }
    }
    if argc - o.ind < 1 {
        let (ret, err) = usage_bench(false, intv);
        return Ok((ret, Vec::new(), err.into_bytes()));
    }
    let path = c_bytes(&args[o.ind as usize]);
    let Some(bwt) = mb_bwt_load(crate::kommon::c_bytes_path(path)) else {
        return Ok((
            1,
            Vec::new(),
            [&b"[ERROR] failed to load BWT '"[..], path, b"'\n"].concat(),
        ));
    };
    if n > 0 && bwt.seq_len == 0 {
        return Ok((
            1,
            Vec::new(),
            [&b"[ERROR] empty BWT '"[..], path, b"'\n"].concat(),
        ));
    }
    if n > 0 && type_ != mb_bench_type_t::MB_BENCH_2A && bwt.sa.is_empty() {
        return Ok((
            1,
            Vec::new(),
            [&b"[ERROR] BWT '"[..], path, b"' has no sampled suffix array\n"].concat(),
        ));
    }
    if n > 0 && type_ == mb_bench_type_t::MB_BENCH_MSA && intv < 0 {
        return Ok((
            1,
            Vec::new(),
            b"[ERROR] benchmark interval size must be nonnegative\n".to_vec(),
        ));
    }
    let t = kom_cputime();
    if type_ == mb_bench_type_t::MB_BENCH_2A {
        for _ in 0..n {
            let k = kom_splitmix64(&mut x) % bwt.seq_len;
            let l = kom_splitmix64(&mut x) % bwt.seq_len;
            let mut cntk = [0u64; 4];
            let mut cntl = [0u64; 4];
            mb_bwt_rank2a(&bwt, k, l, &mut cntk, &mut cntl);
            cs = cs.wrapping_mul(cntk[1]).wrapping_add(cntl[0]);
            if print_val != 0 {
                writeln!(values, "{}", cntk[1] as i64)?;
            }
        }
    } else if type_ == mb_bench_type_t::MB_BENCH_SA {
        for _ in 0..n {
            let k = kom_splitmix64(&mut x) % bwt.seq_len;
            let s = mb_bwt_sa(&bwt, k);
            cs = cs.wrapping_mul(0xbf58476d1ce4e5b9) ^ s;
            if print_val != 0 {
                writeln!(values, "{}", s as i64)?;
            }
        }
    } else {
        for _ in 0..n {
            let k = kom_splitmix64(&mut x) % bwt.seq_len;
            let l = k.saturating_add(intv as u64).min(bwt.seq_len);
            let mut xor = 0u64;
            if use_single != 0 {
                for j in k..l {
                    xor ^= mb_bwt_sa(&bwt, j);
                }
            } else {
                let n_sa = (l - k) as usize;
                let mut sa = (0..n_sa).map(|j| k + j as u64).collect::<Vec<_>>();
                mb_bwt_sa_batch((), &bwt, (l - k) as i64, &mut sa);
                for s in sa {
                    xor ^= s;
                }
            }
            cs = cs.wrapping_mul(0xbf58476d1ce4e5b9) ^ xor;
            if print_val != 0 {
                writeln!(values, "{}", xor as i64)?;
            }
        }
    }
    mb_bwt_destroy(Some(bwt));
    let err = format!("checksum = {cs:x}\nt = {:.3}\n", kom_cputime() - t);
    Ok((0, Vec::new(), err.into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_formats_short_and_long_command_lists() {
        let (ret, short) = usage(true, 0);
        assert_eq!(ret, 0);
        assert!(short.contains("Usage: minibwa <command> <arguments>\n"));
        assert!(short.contains("  map        read alignment\n"));
        assert!(short.contains("  mem        legacy bwa-mem CLI (not recommended)\n"));
        assert!(!short.contains("Separate indexing routines"));

        let (ret, long) = usage(false, 1);
        assert_eq!(ret, 1);
        assert!(long.contains("    mem        legacy bwa-mem CLI (not recommended)\n"));
        assert!(long.contains("    genbwt     generate BWT+SSA from long-2bit with libsais\n"));
        assert!(long.contains("    fastmap    test seeding strategies\n"));
        assert!(long.contains("    getref     get the reference genome from .l2b\n"));
    }

    #[test]
    fn main_getref_emits_reference_fasta() {
        let args = vec!["getref".to_string(), "minibwa/chrM-human.l2b".to_string()];
        let (ret, out) = main_getref(&args);
        let out = String::from_utf8(out).unwrap();
        assert_eq!(ret, 0);
        assert!(out.starts_with(">chrM\n"));
        let mut lines = out.lines();
        assert_eq!(lines.next(), Some(">chrM"));
        let seq = lines.next().expect("sequence line");
        assert_eq!(seq.len(), 16569);
        assert!(seq.bytes().all(|b| b"ACGTN".contains(&b)));
        assert_eq!(lines.next(), None);
    }

    #[test]
    fn usage_bench_formats_options() {
        assert_eq!(
            (
                mb_bench_type_t::MB_BENCH_2A as i32,
                mb_bench_type_t::MB_BENCH_SA as i32,
                mb_bench_type_t::MB_BENCH_MSA as i32,
            ),
            (0, 1, 2)
        );
        let (ret, out) = usage_bench(false, 20);
        assert_eq!(ret, 1);
        assert!(out.contains("Usage: minibwa bench [options] <in.mbw>\n"));
        assert!(out.contains("  -v INT         interval size for msa [20]\n"));
        assert!(out.contains("  --help         print this help message\n"));
    }

    #[test]
    fn bench_type_option_stops_at_embedded_nul_like_strcmp() {
        let accepted = [
            "bench".to_string(),
            "-b".to_string(),
            "sa\0hidden".to_string(),
            "--help".to_string(),
        ];
        let (ret, out, err) = main_bench(&accepted);
        assert_eq!(ret, 0);
        assert!(out.starts_with(b"Usage: minibwa bench [options] <in.mbw>\n"));
        assert!(err.is_empty());
    }

    #[test]
    fn bench_reports_empty_bwt_and_missing_suffix_samples() {
        let path = std::env::temp_dir().join(format!(
            "minibwa_rs_bench_without_sa_{}.mbw",
            std::process::id()
        ));
        let args = [
            "bench".to_string(),
            "-b".to_string(),
            "sa".to_string(),
            path.to_string_lossy().into_owned(),
        ];
        for (raw, primary, diagnostic) in [
            (&b""[..], 0, "empty BWT"),
            // BWT of "AC" ([C, $, A]); a genuine BWT, so it also passes the
            // inverse-Psi check under `validateinput`.
            (&[1u8, 0][..], 1, "no sampled suffix array"),
        ] {
            let bwt = crate::bwt::mb_bwt_init_from_raw(1, raw, raw.len() as u64, primary);
            assert_eq!(crate::bwt::mb_bwt_save(&path, &bwt), 0);
            let (ret, out, err) = main_bench(&args);
            let err = String::from_utf8(err).unwrap();
            assert_eq!(ret, 1);
            assert!(out.is_empty());
            assert!(err.contains(diagnostic), "diagnostic: {err}");
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn getref_and_bench_keep_non_utf8_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "minibwa_rs_getref_raw_name_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fa = dir.join("ref.fa");
        let l2b = dir.join("ref.l2b");
        std::fs::write(&fa, b">ctg\xe9 c\xff\nACGTTGCA\n").unwrap();
        let fa2bit = [&b"fa2bit"[..], fa.to_str().unwrap().as_bytes(), l2b.to_str().unwrap().as_bytes()];
        assert_eq!(crate::index::main_fa2bit(&fa2bit).0, 0);
        let (ret, out) = main_getref(&[&b"getref"[..], l2b.to_str().unwrap().as_bytes()]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(ret, 0);
        assert_eq!(out, b">ctg\xe9\nACGTTGCA\n");

        let (ret, err) = main_getref(&[&b"getref"[..], b"missing\xfe.l2b"]);
        assert_eq!(ret, 1);
        assert_eq!(err, b"[ERROR] failed to load the long-2bit reference 'missing\xfe.l2b'\n");

        let (ret, out, err) = main_bench(&[&b"bench"[..], b"-b", b"x\xff", b"in.mbw"]);
        assert_eq!((ret, out.as_slice()), (1, &b""[..]));
        assert_eq!(err, b"[ERROR] unknown benchmark type 'x\xff'\n");
        let (ret, _, err) = main_bench(&[&b"bench"[..], b"missing\xfe.mbw"]);
        assert_eq!(ret, 1);
        assert_eq!(err, b"[ERROR] failed to load BWT 'missing\xfe.mbw'\n");
    }
}
