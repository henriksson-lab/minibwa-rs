use crate::diag::{Diag, LEVEL_MESSAGE};
use std::ffi::OsStr;
use std::io::{self, BufWriter, Write};

fn write_to<W: Write>(writer: &mut W, text: &str) -> io::Result<()> {
    if text.is_empty() {
        Ok(())
    } else {
        writer.write_all(text.as_bytes())
    }
}

fn c_bytes(s: &[u8]) -> &[u8] {
    let len = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    &s[..len]
}

fn c_str_eq(s: &[u8], expected: &str) -> bool {
    c_bytes(s) == expected.as_bytes()
}

/// Arguments for the commands that still take `String` arguments. These
/// commands reject arguments that are not valid UTF-8.
fn string_args(argv: &[Vec<u8>], first_index: usize) -> io::Result<Vec<String>> {
    argv.iter()
        .enumerate()
        .map(|(index, arg)| {
            String::from_utf8(arg.clone()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "command-line argument {} is not valid UTF-8",
                        first_index + index
                    ),
                )
            })
        })
        .collect()
}

fn write_command_result<W: Write, E: Write>(
    ret: i32,
    out: &str,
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
    let status = if argc == 1 {
        let (ret, out) = crate::main::usage(true, 0);
        write_to(stdout, &out)?;
        ret
    } else if c_str_eq(&argv[1], "map") {
        let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
        let (ret, out) =
            crate::map_main::main_map_write_diag(&argv[1..], &mut buffered_stdout, diag);
        buffered_stdout.flush()?;
        stderr.write_all(&diag.take_buffered())?;
        if !out.is_empty() && (ret == 0 || out.starts_with("@HD\t")) {
            write_to(buffered_stdout.get_mut(), &out)?;
        } else if !out.is_empty() {
            write_to(stderr, &out)?;
        }
        skip_main_footer = ret == 0 && out == format!("{}\n", crate::main::MB_VERSION);
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "mem") {
        let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
        let (ret, out) =
            crate::map_main::main_mem_write_diag(&argv[1..], &mut buffered_stdout, diag);
        buffered_stdout.flush()?;
        stderr.write_all(&diag.take_buffered())?;
        if !out.is_empty() && (ret == 0 || out.starts_with("@HD\t")) {
            write_to(buffered_stdout.get_mut(), &out)?;
        } else if !out.is_empty() {
            write_to(stderr, &out)?;
        }
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "fastmap") {
        let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
        let (ret, out) = crate::fastmap::main_fastmap_write_bytes(&argv[1..], &mut buffered_stdout);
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
        let (ret, out) = crate::index::main_index(&string_args(&argv[1..], 1)?);
        write_command_result(ret, &out, stdout, stderr)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "fa2bit") {
        let (ret, out) = crate::index::main_fa2bit(&string_args(&argv[1..], 1)?);
        write_command_result(ret, &out, stdout, stderr)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "genraw") {
        let (ret, out) = crate::index::main_genraw(&string_args(&argv[1..], 1)?);
        write_command_result(ret, &out, stdout, stderr)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "raw2bwt") {
        let (ret, out) = crate::index::main_raw2bwt(&string_args(&argv[1..], 1)?);
        write_command_result(ret, &out, stdout, stderr)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "genbwt") {
        let (ret, out) = crate::index::main_genbwt(&string_args(&argv[1..], 1)?);
        write_command_result(ret, &out, stdout, stderr)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "gensa") {
        let (ret, out) = crate::index::main_gensa(&string_args(&argv[1..], 1)?);
        write_command_result(ret, &out, stdout, stderr)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "getref") {
        let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
        let (ret, err) = crate::main::main_getref_write_bytes(&argv[1..], &mut buffered_stdout);
        buffered_stdout.flush()?;
        write_to(stderr, &err)?;
        command_ret = Some(ret);
        0
    } else if c_str_eq(&argv[1], "bench") {
        let mut buffered_stdout = BufWriter::with_capacity(1 << 20, stdout);
        let args = string_args(&argv[1..], 1)?;
        let (ret, out, err) = crate::main::main_bench_write(&args, &mut buffered_stdout)?;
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
    };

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
        for arg in argv {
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
    fn string_only_commands_report_the_non_utf8_argument() {
        let error = string_args(&[b"index".to_vec(), vec![0xff]], 1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("argument 2"));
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
}
