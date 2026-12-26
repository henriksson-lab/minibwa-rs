use crate::diag::{Diag, LEVEL_MESSAGE};
use std::ffi::OsStr;
use std::io::{self, BufWriter, Write};

fn write_to<W: Write>(writer: &mut W, text: impl AsRef<[u8]>) -> io::Result<()> {
    let text = text.as_ref();
    if text.is_empty() {
        Ok(())
    } else {
        writer.write_all(text)
    }
}

fn c_bytes(s: &[u8]) -> &[u8] {
    let len = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    &s[..len]
}

fn c_str_eq(s: &[u8], expected: &str) -> bool {
    c_bytes(s) == expected.as_bytes()
}

fn write_command_result<W: Write, E: Write>(
    ret: i32,
    out: &[u8],
    stdout: &mut W,
    stderr: &mut E,
) -> io::Result<()> {
    if ret == 0 {
        write_to(stdout, out)
    } else {
        write_to(stderr, out)
    }
}

/// Run the minibwa-compatible command-line dispatcher with captured writers.
///
/// `argv` must include the executable name at `argv[0]`, matching
/// `std::env::args_os()`. Arguments may be `String`s, `OsString`s or other
/// OS strings; on Unix their raw bytes are used, so file names and `-R`/`-H`
/// values that are not valid UTF-8 work as in C. The returned integer is the
/// process status a binary wrapper should pass to `std::process::exit`.
///
/// Mapping diagnostics, including messages from worker threads, are collected
/// and written to `stderr` in order when the command finishes. Debug dumps
/// enabled with `--dbg` and stage timing still go to the process stderr.
pub fn run_with_writers<A: AsRef<OsStr>, W: Write, E: Write>(
    argv: &[A],
    stdout: &mut W,
    stderr: &mut E,
) -> io::Result<i32> {
    run_with_diag(&arg_bytes(argv), stdout, stderr, &Diag::buffered())
}

fn arg_bytes<A: AsRef<OsStr>>(argv: &[A]) -> Vec<Vec<u8>> {
    argv.iter()
        .map(|arg| crate::kommon::os_str_bytes(arg.as_ref()).into_owned())
        .collect()
}

fn run_with_diag<W: Write, E: Write>(
    argv: &[Vec<u8>],
    stdout: &mut W,
    stderr: &mut E,
    diag: &Diag,
) -> io::Result<i32> {
    let argc = argv.len();
    if argc == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "argv must include the executable name",
        ));
    }
    let _ = crate::kommon::kom_realtime();
    crate::stage_time::init_from_env();

    let mut command_ret = None;
    let mut skip_main_footer = false;
    // C's subcommands permute main()'s argv in place; capture that order for
    // the CMD line below.
    let (status, permuted) = crate::ketopt::capture_permuted_argv(|| -> io::Result<i32> {
        Ok(if argc == 1 {
            let (ret, out) = crate::main::usage(true, 0);
            write_to(stdout, &out)?;
            ret
        } else if c_str_eq(&argv[1], "map") {
            let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
            let (ret, out) =
                crate::map_main::main_map_write_diag(&argv[1..], &mut buffered_stdout, diag);
            buffered_stdout.flush()?;
            stderr.write_all(&diag.take_buffered())?;
            if !out.is_empty() && (ret == 0 || out.starts_with(b"@HD\t")) {
                write_to(buffered_stdout.get_mut(), &out)?;
            } else if !out.is_empty() {
                write_to(stderr, &out)?;
            }
            skip_main_footer =
                ret == 0 && out == format!("{}\n", crate::main::MB_VERSION).as_bytes();
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "mem") {
            let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
            let (ret, out) =
                crate::map_main::main_mem_write_diag(&argv[1..], &mut buffered_stdout, diag);
            buffered_stdout.flush()?;
            stderr.write_all(&diag.take_buffered())?;
            if !out.is_empty() && (ret == 0 || out.starts_with(b"@HD\t")) {
                write_to(buffered_stdout.get_mut(), &out)?;
            } else if !out.is_empty() {
                write_to(stderr, &out)?;
            }
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "fastmap") {
            let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
            let (ret, out) = crate::fastmap::main_fastmap_write(&argv[1..], &mut buffered_stdout);
            buffered_stdout.flush()?;
            if !out.is_empty() && ret == 0 {
                write_to(buffered_stdout.get_mut(), &out)?;
            } else if !out.is_empty() {
                write_to(stderr, &out)?;
            }
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "--help") {
            let (ret, out) = crate::main::usage(true, 1);
            write_to(stdout, &out)?;
            ret
        } else if c_str_eq(&argv[1], "version") {
            writeln!(stdout, "{}", crate::main::MB_VERSION)?;
            0
        } else if c_str_eq(&argv[1], "index") {
            let (ret, out) = crate::index::main_index(&argv[1..]);
            write_command_result(ret, &out, stdout, stderr)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "fa2bit") {
            let (ret, out) = crate::index::main_fa2bit(&argv[1..]);
            write_command_result(ret, &out, stdout, stderr)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "genraw") {
            let (ret, out) = crate::index::main_genraw(&argv[1..]);
            write_command_result(ret, &out, stdout, stderr)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "raw2bwt") {
            let (ret, out) = crate::index::main_raw2bwt(&argv[1..]);
            write_command_result(ret, &out, stdout, stderr)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "genbwt") {
            let (ret, out) = crate::index::main_genbwt(&argv[1..]);
            write_command_result(ret, &out, stdout, stderr)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "gensa") {
            let (ret, out) = crate::index::main_gensa(&argv[1..]);
            write_command_result(ret, &out, stdout, stderr)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "getref") {
            let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
            let (ret, err) = crate::main::main_getref_write(&argv[1..], &mut buffered_stdout);
            buffered_stdout.flush()?;
            write_to(stderr, &err)?;
            command_ret = Some(ret);
            0
        } else if c_str_eq(&argv[1], "bench") {
            let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
            let (ret, out, err) = crate::main::main_bench_write(&argv[1..], &mut buffered_stdout)?;
            write_to(&mut buffered_stdout, &out)?;
            buffered_stdout.flush()?;
            write_to(stderr, &err)?;
            command_ret = Some(ret);
            0
        } else {
            write!(stderr, "ERROR: unknown command '")?;
            stderr.write_all(c_bytes(&argv[1]))?;
            writeln!(stderr, "'")?;
            1
        })
    });
    let status = status?;

    stderr.write_all(&diag.take_buffered())?;
    if let Some(error) = diag.take_error() {
        return Err(io::Error::new(
            error.kind(),
            format!("failed to write diagnostics: {error}"),
        ));
    }
    if argc > 2 && command_ret == Some(0) && !skip_main_footer && diag.enabled(LEVEL_MESSAGE) {
        writeln!(stderr, "[M::main] Version: {}", crate::main::MB_VERSION)?;
        write!(stderr, "[M::main] CMD:")?;
        let cmd_argv = match &permuted {
            Some(sub) if sub.len() == argc - 1 => std::iter::once(&argv[0])
                .chain(sub.iter())
                .collect::<Vec<_>>(),
            _ => argv.iter().collect(),
        };
        for arg in cmd_argv {
            stderr.write_all(b" ")?;
            stderr.write_all(c_bytes(arg))?;
        }
        writeln!(
            stderr,
            "\n[M::main] Real time: {:.3} sec; CPU: {:.3} sec; Peak RSS: {:.3} GB",
            crate::kommon::kom_realtime(),
            crate::kommon::kom_cputime(),
            crate::kommon::kom_peakrss() as f64 / 1024.0 / 1024.0 / 1024.0
        )?;
        crate::stage_time::report();
    }

    Ok(command_ret.unwrap_or(status))
}

/// Run the minibwa-compatible command-line dispatcher with the process arguments.
pub fn run_from_env() -> i32 {
    let argv = arg_bytes(&std::env::args_os().collect::<Vec<_>>());
    let stdout = io::stdout();
    let mut stdout = stdout.lock();
    // Mapping workers can write diagnostics to process stderr during dispatch.
    let mut stderr = io::stderr();
    match run_with_diag(&argv, &mut stdout, &mut stderr, &Diag::process()) {
        Ok(status) => status,
        Err(err) => {
            let _ = writeln!(stderr, "ERROR: {err}");
            1
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    #[test]
    fn non_utf8_arguments_keep_their_bytes() {
        let argv = [
            OsString::from("minibwa"),
            OsString::from_vec(vec![b'x', 0xff]),
        ];
        assert_eq!(
            arg_bytes(&argv),
            vec![b"minibwa".to_vec(), vec![b'x', 0xff]]
        );
    }

    #[test]
    fn unknown_command_is_echoed_raw() {
        let argv = [
            OsString::from("minibwa"),
            OsString::from_vec(vec![b'z', 0xe9]),
        ];
        let mut stderr = Vec::new();
        let status = run_with_writers(&argv, &mut Vec::new(), &mut stderr).unwrap();
        assert_eq!(status, 1);
        assert_eq!(stderr, b"ERROR: unknown command 'z\xe9'\n");
    }

    fn cmd_line(stderr: &[u8]) -> String {
        String::from_utf8_lossy(stderr)
            .lines()
            .find_map(|l| l.strip_prefix("[M::main] CMD: ").map(str::to_string))
            .expect("CMD line")
    }

    #[test]
    fn cmd_line_prints_argv_as_permuted_by_ketopt_like_c() {
        // C's ketopt permutes main()'s argv in place, so options come first.
        let idx = "minibwa/chrM-human";
        let reads = "minibwa/test/chrM-read_1.fa.gz";
        let mut stderr = Vec::new();
        let argv = ["minibwa", "map", idx, reads, "--chain-only", "-y", "-R", "x"];
        let status = run_with_writers(&argv, &mut Vec::new(), &mut stderr).unwrap();
        assert_eq!(status, 0);
        assert_eq!(
            cmd_line(&stderr),
            format!("minibwa map --chain-only -y -R x {idx} {reads}")
        );

        // `--` ends the options and is moved ahead of the positional arguments.
        let mut stderr = Vec::new();
        let argv = ["minibwa", "fastmap", idx, "-l", "30", "--", reads];
        let status = run_with_writers(&argv, &mut Vec::new(), &mut stderr).unwrap();
        assert_eq!(status, 0);
        assert_eq!(
            cmd_line(&stderr),
            format!("minibwa fastmap -l 30 -- {idx} {reads}")
        );
    }
}
