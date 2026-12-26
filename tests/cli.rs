use std::io::Write;
use std::process::{Command, Stdio};

use minibwa_rs::cli::run_with_writers;

/// Upstream omits the trailing match count when MD:Z ends in a mismatch or
/// deletion (UPSTREAM_BUGS.md A7); minibwa-rs always prints it. Append the
/// missing `0` to upstream output so the rest can be compared byte for byte.
fn fix_upstream_md(out: &[u8]) -> Vec<u8> {
    let mut fixed = Vec::with_capacity(out.len() + 64);
    for line in out.split_inclusive(|&c| c == b'\n') {
        let (body, nl) = match line.strip_suffix(b"\n") {
            Some(body) => (body, &b"\n"[..]),
            None => (line, &b""[..]),
        };
        let mut fields = Vec::new();
        for field in body.split(|&c| c == b'\t') {
            let mut field = field.to_vec();
            if field.starts_with(b"MD:Z:") && field.last().is_some_and(|c| !c.is_ascii_digit()) {
                field.push(b'0');
            }
            fields.push(field);
        }
        fixed.extend(fields.join(&b'\t'));
        fixed.extend(nl);
    }
    fixed
}

fn assert_cli_error(args: &[&str], diagnostic: &str) {
    let result = Command::new(env!("CARGO_BIN_EXE_minibwa-rs"))
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "status for {args:?}");
    assert!(result.stdout.is_empty(), "stdout for {args:?}");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains(diagnostic), "stderr for {args:?}: {stderr}");
}

#[test]
fn cli_prints_translated_top_level_usage_and_version() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");

    let usage = Command::new(rust_bin).output().unwrap();
    assert_eq!(usage.status.code(), Some(0));
    let usage_stdout = String::from_utf8(usage.stdout).unwrap();
    assert!(usage_stdout.starts_with("Usage: minibwa <command> <arguments>\n"));
    assert!(usage_stdout.contains("  index      index reference FASTA\n"));
    assert!(usage.stderr.is_empty());

    let help = Command::new(rust_bin).arg("--help").output().unwrap();
    assert_eq!(help.status.code(), Some(0));
    let help_stdout = String::from_utf8(help.stdout).unwrap();
    assert!(help_stdout.contains("  Separate indexing routines:\n"));
    assert!(help_stdout.contains("    --help     print this help message\n"));
    assert!(help.stderr.is_empty());

    let version = Command::new(rust_bin).arg("version").output().unwrap();
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        "0.7-r429-dirty\n"
    );
    assert!(version.stderr.is_empty());
}

#[test]
fn cli_top_level_usage_version_and_unknown_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for args in [
        Vec::<&str>::new(),
        vec!["--help"],
        vec!["version"],
        vec!["definitely-not-a-command"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(
            rust.status.code(),
            original.status.code(),
            "status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
        assert_eq!(rust.stderr, original.stderr, "stderr for {args:?}");
    }
}

#[test]
fn cli_in_process_dispatch_and_footer_use_c_string_boundaries() {
    let argv = vec![
        "minibwa-rs\0argv-tail".to_string(),
        "map\0hidden-command".to_string(),
        "--help".to_string(),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_with_writers(&argv, &mut stdout, &mut stderr).unwrap();
    assert_eq!(status, 0);
    assert!(stdout.starts_with(b"Usage: minibwa map [options] <in.idx> <in.fastq>\n"));

    let stderr = String::from_utf8(stderr).unwrap();
    assert!(stderr.contains("[M::main] CMD: minibwa-rs map --help\n"));
    assert!(!stderr.contains("argv-tail"));
    assert!(!stderr.contains("hidden-command"));
}

#[test]
fn cli_in_process_unknown_command_diagnostic_uses_c_string_boundary() {
    let argv = vec![
        "minibwa-rs".to_string(),
        "not-a-command\0hidden-command".to_string(),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_with_writers(&argv, &mut stdout, &mut stderr).unwrap();
    assert_eq!(status, 1);
    assert!(stdout.is_empty());
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        "ERROR: unknown command 'not-a-command'\n"
    );
}

#[test]
fn cli_prints_translated_subcommand_text() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");

    let map_help = Command::new(rust_bin)
        .args(["map", "--help"])
        .output()
        .unwrap();
    assert_eq!(map_help.status.code(), Some(0));
    let map_stdout = String::from_utf8(map_help.stdout).unwrap();
    assert!(map_stdout.starts_with("Usage: minibwa map [options] <in.idx> <in.fastq>\n"));
    assert!(map_stdout.contains("    --version        print version number\n"));
    assert!(String::from_utf8(map_help.stderr)
        .unwrap()
        .starts_with("[M::main] Version: "));

    let fastmap_help = Command::new(rust_bin)
        .args(["fastmap", "--help"])
        .output()
        .unwrap();
    assert_eq!(fastmap_help.status.code(), Some(0));
    let fastmap_stdout = String::from_utf8(fastmap_help.stdout).unwrap();
    assert!(fastmap_stdout.starts_with("Usage: minibwa fastmap [options] <idx-prefix> <in.fq>\n"));
    assert!(fastmap_stdout.contains("  --help     print this help message\n"));
    assert!(String::from_utf8(fastmap_help.stderr)
        .unwrap()
        .starts_with("[M::main] Version: "));
}

#[test]
fn cli_map_and_fastmap_help_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for args in [
        vec!["map", "--help"],
        vec!["map", "-k", "21", "-w", "9", "-A", "3", "--help"],
        vec!["fastmap", "--help"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

#[test]
fn cli_map_and_mem_version_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for (command, status) in [("map", 0), ("mem", 1)] {
        let rust = Command::new(rust_bin)
            .args([command, "--version"])
            .output()
            .unwrap();
        let original = Command::new(original_bin)
            .args([command, "--version"])
            .output()
            .unwrap();
        assert_eq!(
            rust.status.code(),
            Some(status),
            "rust status for {command}"
        );
        assert_eq!(
            original.status.code(),
            Some(status),
            "original status for {command}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {command}");
        // Upstream `mem` silently ignores unknown options; the Rust port warns.
        let mut expected_stderr = if command == "mem" {
            b"[W::main_mem] unknown option '--version' ignored\n".to_vec()
        } else {
            Vec::new()
        };
        expected_stderr.extend_from_slice(&original.stderr);
        assert_eq!(rust.stderr, expected_stderr, "stderr for {command}");
    }
}

#[test]
fn cli_prints_translated_index_subcommand_usage() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");

    for (command, usage) in [
        (
            "index",
            "Usage: minibwa index [options] <in.fasta> [out.prefix]\n",
        ),
        (
            "fa2bit",
            "Usage: minibwa fa2bit [options] <in.fa> <out.l2b>\n",
        ),
        (
            "genraw",
            "Usage: minibwa genraw [options] <in.pac> <out.raw-bwt>\n",
        ),
        ("raw2bwt", "Usage: minibwa raw2bwt <raw.bwt> <recode.bwt>\n"),
        (
            "genbwt",
            "Usage: minibwa genbwt [options] <in.l2b> <out.bwt>\n",
        ),
        (
            "gensa",
            "Usage: minibwa gensa [options] <in.bwt> <out.bwt>\n",
        ),
    ] {
        let help = Command::new(rust_bin)
            .args([command, "--help"])
            .output()
            .unwrap();
        assert_eq!(help.status.code(), Some(0), "help status for {command}");
        assert!(
            String::from_utf8(help.stdout).unwrap().starts_with(usage),
            "help stdout for {command}"
        );
        assert!(
            String::from_utf8(help.stderr)
                .unwrap()
                .starts_with("[M::main] Version: "),
            "help stderr for {command}"
        );

        let missing = Command::new(rust_bin).arg(command).output().unwrap();
        assert_eq!(
            missing.status.code(),
            Some(1),
            "missing-args status for {command}"
        );
        assert!(
            String::from_utf8(missing.stderr)
                .unwrap()
                .starts_with(usage),
            "missing-args stderr for {command}"
        );
    }
}

#[test]
fn cli_index_stage_help_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for args in [
        vec!["index", "--help"],
        vec!["fa2bit", "--help"],
        vec!["fa2bit", "-s", "7", "--help"],
        vec!["genraw", "--help"],
        vec!["genraw", "--meth", "--help"],
        vec!["raw2bwt", "--help"],
        vec!["genbwt", "--help"],
        vec!["genbwt", "--meth", "--help"],
        vec!["genbwt", "-u", "3", "-t", "2", "--help"],
        vec!["gensa", "--help"],
        vec!["gensa", "--meth", "--help"],
        vec!["gensa", "-u", "6", "--help"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

#[test]
fn cli_index_stage_option_usage_errors_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for args in [
        vec!["index", "-u"],
        vec!["index", "--unknown"],
        vec!["fa2bit", "-s"],
        vec!["fa2bit", "--unknown"],
        vec!["genraw", "-b"],
        vec!["genraw", "--meth"],
        vec!["genraw", "--unknown"],
        vec!["genbwt", "-u"],
        vec!["genbwt", "--meth"],
        vec!["genbwt", "--unknown"],
        vec!["gensa", "-u"],
        vec!["gensa", "--meth"],
        vec!["gensa", "--unknown"],
        vec!["raw2bwt", "--unknown"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(
            rust.status.code(),
            original.status.code(),
            "status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
        assert_eq!(rust.stderr, original.stderr, "stderr for {args:?}");
    }
}

#[test]
fn cli_fa2bit_missing_input_returns_error() {
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_missing_fa2bit_{}", std::process::id()));
    let missing = dir.join("missing.fa").to_string_lossy().into_owned();
    let out = dir.join("out").to_string_lossy().into_owned();

    for args in [
        vec!["fa2bit", &missing, &out],
        vec!["fa2bit", "-p", &missing, &out],
    ] {
        assert_cli_error(&args, "could not read input");
    }
}

#[test]
fn cli_genraw_missing_input_diagnostic_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_genraw_missing_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("missing.pac");
    let empty = dir.join("empty.pac");
    let out = dir.join("out.raw");
    std::fs::write(&empty, b"").unwrap();

    for input in [&missing, &empty] {
        let args = ["genraw", &input.to_string_lossy(), &out.to_string_lossy()];
        let rust = Command::new(rust_bin).args(args).output().unwrap();
        let original = Command::new(original_bin).args(args).output().unwrap();
        assert_eq!(rust.status.code(), original.status.code());
        assert_eq!(rust.stdout, original.stdout);
        assert_eq!(rust.stderr, original.stderr);
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_genraw_accepts_single_strand_pac_shorter_than_a_word() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_genraw_single_pac_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let pac = dir.join("in.pac");
    let rust_raw = dir.join("rust.raw");
    std::fs::write(&fasta, b">ctg\nACGTACGT\n").unwrap();
    let fa2bit = Command::new(rust_bin)
        .args([
            "fa2bit",
            "-p",
            &fasta.to_string_lossy(),
            &pac.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(fa2bit.status.code(), Some(0));

    let rust = Command::new(rust_bin)
        .args([
            "genraw",
            &pac.to_string_lossy(),
            &rust_raw.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        rust.status.success(),
        "{}",
        String::from_utf8_lossy(&rust.stderr)
    );
    // Primary row 2, two occurrences per base, and the packed BWT TTAACCGG.
    let mut expected = [2u64, 2, 4, 6, 8]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect::<Vec<_>>();
    expected.extend_from_slice(&0xf05a_0000u32.to_le_bytes());
    assert_eq!(std::fs::read(&rust_raw).unwrap(), expected);

    let full = std::path::Path::new("/dev/full");
    if full.exists() {
        assert_cli_error(
            &["genraw", &pac.to_string_lossy(), "/dev/full"],
            "Error writing to /dev/full",
        );
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_genraw_output_open_failure_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_genraw_output_failure_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let pac = dir.join("in.pac");
    let out = dir.join("missing-dir").join("out.raw");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGTACGTACGTACGTACGTACGT\n").unwrap();
    let fa2bit = Command::new(rust_bin)
        .args([
            "fa2bit",
            "-p",
            "-2",
            &fasta.to_string_lossy(),
            &pac.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(fa2bit.status.code(), Some(0));

    let args = ["genraw", &pac.to_string_lossy(), &out.to_string_lossy()];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), original.status.code());
    assert_eq!(rust.stdout, original.stdout);
    assert_eq!(rust.stderr, original.stderr);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_bench_help_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    let rust = Command::new(rust_bin)
        .args(["bench", "--help"])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args(["bench", "--help"])
        .output()
        .unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_bench_usage_errors_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for args in [
        vec!["bench"],
        vec!["bench", "-n"],
        vec!["bench", "--unknown"],
        vec!["bench", "-v"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(
            rust.status.code(),
            original.status.code(),
            "status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
        assert_eq!(rust.stderr, original.stderr, "stderr for {args:?}");
    }
}

#[test]
fn cli_bench_unknown_type_returns_error() {
    assert_cli_error(&["bench", "-b", "unknown"], "unknown benchmark type");
}

#[test]
fn cli_bench_missing_bwt_returns_error() {
    let missing = std::env::temp_dir().join(format!(
        "minibwa_rs_missing_bench_bwt_{}",
        std::process::id()
    ));
    assert_cli_error(&["bench", missing.to_str().unwrap()], "failed to load BWT");
}

#[test]
fn cli_index_stages_return_errors_for_missing_inputs() {
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_missing_index_stage_{}",
        std::process::id()
    ));
    let missing = dir.join("missing");
    let output = dir.join("out");
    let input = missing.to_str().unwrap();
    let output = output.to_str().unwrap();

    for args in [
        vec!["raw2bwt", input, output],
        vec!["gensa", input, output],
        vec!["gensa", "-r", input, output],
        vec!["genbwt", input, output],
        vec!["index", input, output],
    ] {
        assert_cli_error(&args, "could not read input");
    }
}

#[test]
fn cli_index_stages_return_errors_for_truncated_inputs() {
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_truncated_index_bin_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let magic_l2b = dir.join("magic-only.l2b");
    let short_raw = dir.join("short.raw");
    let output = dir.join("out");
    std::fs::write(&magic_l2b, b"L2B\x01").unwrap();
    std::fs::write(&short_raw, [0u8; 8]).unwrap();

    for (command, input) in [("genbwt", magic_l2b), ("raw2bwt", short_raw)] {
        assert_cli_error(
            &[command, input.to_str().unwrap(), output.to_str().unwrap()],
            "could not read input",
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_genraw_rejects_invalid_pac_trailer() {
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_truncated_genraw_pac_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let pac = dir.join("short.pac");
    let out = dir.join("out.raw");
    std::fs::write(&pac, [0u8, 4]).unwrap();
    assert_cli_error(
        &["genraw", pac.to_str().unwrap(), out.to_str().unwrap()],
        "invalid packed reference trailer",
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_missing_index_returns_error() {
    let missing =
        std::env::temp_dir().join(format!("minibwa_rs_missing_index_{}", std::process::id()));
    assert_cli_error(
        &["map", missing.to_str().unwrap(), "reads.fa"],
        "failed to load index",
    );
}

#[test]
fn cli_prints_translated_bench_usage_and_real_output() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let mbw = format!("{manifest_dir}/minibwa/chrM-human.mbw");

    let help = Command::new(rust_bin)
        .args(["bench", "--help"])
        .output()
        .unwrap();
    assert_eq!(help.status.code(), Some(0));
    let help_stdout = String::from_utf8(help.stdout).unwrap();
    assert!(help_stdout.starts_with("Usage: minibwa bench [options] <in.mbw>\n"));
    assert!(help_stdout.contains("  --help         print this help message\n"));
    assert!(String::from_utf8(help.stderr)
        .unwrap()
        .starts_with("[M::main] Version: "));

    let output = Command::new(rust_bin)
        .args(["bench", "-n", "3", "-p", &mbw])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8(output.stdout).unwrap().lines().count(), 3);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("checksum = "));
    assert!(stderr.contains("\nt = "));
}

#[test]
fn cli_bench_values_match_original_real_fixture_vectors() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let mbw = format!("{manifest_dir}/minibwa/chrM-human.mbw");

    for (args, stdout, checksum) in [
        (
            vec!["bench", "-n", "5", "-p"],
            "4800\n6913\n2458\n378\n977\n",
            "checksum = 71ff6660b4bb79\n",
        ),
        (
            vec!["bench", "-b", "sa", "-n", "5", "-p"],
            "26041\n2767\n672\n23577\n14291\n",
            "checksum = 6b6eeb2a6d826425\n",
        ),
        (
            vec!["bench", "-b", "msa", "-n", "5", "-p", "-v", "4"],
            "14346\n15735\n878\n7117\n31745\n",
            "checksum = 893e3c2e7d9b9c26\n",
        ),
    ] {
        let mut full_args = args;
        full_args.push(&mbw);
        let output = Command::new(rust_bin).args(full_args).output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(String::from_utf8(output.stdout).unwrap(), stdout);
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .starts_with(checksum),
            "stderr checksum did not start with {checksum:?}"
        );
    }
}

#[test]
fn cli_runs_translated_fastmap_on_real_fixture() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let output = Command::new(rust_bin)
        .args(["fastmap", "-l", "19", "-w", "2", &index, &reads])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("SQ\t"));
    assert!(stdout.contains("\nEM\t"));
    assert!(stdout.contains("//\n"));
}

#[test]
fn cli_fastmap_stdout_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = ["fastmap", "-l", "19", "-w", "2", &index, &reads];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    if rust.stdout != original.stdout {
        let first_diff = rust
            .stdout
            .iter()
            .zip(original.stdout.iter())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| rust.stdout.len().min(original.stdout.len()));
        panic!(
            "fastmap stdout mismatch: rust_len={} original_len={} first_diff={}",
            rust.stdout.len(),
            original.stdout.len(),
            first_diff
        );
    }
}

#[test]
fn cli_fastmap_batch_stdout_matches_original_on_real_index_reads() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = ["fastmap", "-l", "19", "-w", "2", "-b", "7", &index, &reads];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_fastmap_option_matrix_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for extra in [
        vec!["-s", "2"],
        vec!["-l", "30"],
        vec!["-w", "1"],
        vec!["-b", "1"],
        vec!["-b", "25"],
        vec!["-l", "21", "-s", "2", "-w", "3", "-b", "11"],
    ] {
        let mut args = vec!["fastmap".to_string()];
        args.extend(extra.iter().map(|s| s.to_string()));
        args.extend([index.clone(), reads.clone()]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

#[test]
fn cli_fastmap_stdin_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let input = b">stdin_read\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n";

    let mut rust_child = Command::new(rust_bin)
        .args(["fastmap", "-l", "19", "-w", "2", &index, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rust_child.stdin.take().unwrap().write_all(input).unwrap();
    let rust = rust_child.wait_with_output().unwrap();

    let mut original_child = Command::new(original_bin)
        .args(["fastmap", "-l", "19", "-w", "2", &index, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    original_child
        .stdin
        .take()
        .unwrap()
        .write_all(input)
        .unwrap();
    let original = original_child.wait_with_output().unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_fastmap_rejects_malformed_fastq() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_fastmap_malformed_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("next.fq");
    std::fs::write(&reads, b"@good\nACGT\n+\nFFFF\n@bad\nACGTACGT\n+\nFFFF\n").unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    let args = ["fastmap", "-l", "2", "-w", "2", &index, &reads_s];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    // Upstream stops silently with exit 0; Rust reports the record (DECISIONS D1).
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.status.code(), Some(1));
    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    assert!(
        rust_stderr.contains("FASTQ record 'bad' has 8 bases and 4 quality bytes"),
        "{rust_stderr}"
    );
    // The records before the bad one are printed as upstream prints them.
    assert!(original.stdout.starts_with(&rust.stdout));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_fastmap_raw_non_utf8_read_name_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_fastmap_raw_name_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("raw.fa");
    std::fs::write(
        &reads,
        b">r\xff comment\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n",
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    let args = ["fastmap", "-l", "19", "-w", "2", &index, &reads_s];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_fastmap_rejects_overlong_fastq_quality() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_fastmap_overlong_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("overlong.fq");
    std::fs::write(
        &reads,
        b"@bad\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n+\nFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n",
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    let args = ["fastmap", "-l", "19", "-w", "2", &index, &reads_s];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    // Upstream prints nothing and exits 0; Rust reports the record (DECISIONS D1).
    assert_eq!(original.status.code(), Some(0));
    assert!(original.stdout.is_empty());
    assert_eq!(rust.status.code(), Some(1));
    assert!(rust.stdout.is_empty());
    let rust_stderr = String::from_utf8_lossy(&rust.stderr);
    assert!(rust_stderr.contains("FASTQ record 'bad'"), "{rust_stderr}");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_fastmap_usage_errors_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");

    for args in [
        vec!["fastmap"],
        vec!["fastmap", "-l"],
        vec!["fastmap", "--unknown"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(
            rust.status.code(),
            original.status.code(),
            "status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
        assert_eq!(rust.stderr, original.stderr, "stderr for {args:?}");
    }
}

#[test]
fn cli_fastmap_missing_inputs_return_errors() {
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_fastmap_missing_{}", std::process::id()));
    let missing_index = dir.join("missing-index");
    let missing_reads = dir.join("missing.fa");
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");

    assert_cli_error(
        &[
            "fastmap",
            missing_index.to_str().unwrap(),
            missing_reads.to_str().unwrap(),
        ],
        "failed to load index",
    );
    assert_cli_error(
        &["fastmap", index, missing_reads.to_str().unwrap()],
        "failed to open read file",
    );
}

#[test]
fn cli_map_chain_only_stdout_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = [
        "map",
        "-f",
        "--chain-only",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &reads,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    if rust.stdout != original.stdout {
        let first_diff = rust
            .stdout
            .iter()
            .zip(original.stdout.iter())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| rust.stdout.len().min(original.stdout.len()));
        panic!(
            "map stdout mismatch: rust_len={} original_len={} first_diff={}",
            rust.stdout.len(),
            original.stdout.len(),
            first_diff
        );
    }
}

#[test]
fn cli_map_stdin_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let input = b">stdin_read\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n";

    let mut rust_child = Command::new(rust_bin)
        .args([
            "map",
            "-f",
            "--chain-only",
            "-t",
            "1",
            "-K",
            "1k,1k",
            &index,
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rust_child.stdin.take().unwrap().write_all(input).unwrap();
    let rust = rust_child.wait_with_output().unwrap();

    let mut original_child = Command::new(original_bin)
        .args([
            "map",
            "-f",
            "--chain-only",
            "-t",
            "1",
            "-K",
            "1k,1k",
            &index,
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    original_child
        .stdin
        .take()
        .unwrap()
        .write_all(input)
        .unwrap();
    let original = original_child.wait_with_output().unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_map_debug_seed_anchor_stderr_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = [
        "map",
        "-f",
        "--dbg-qname",
        "--dbg-seed",
        "--dbg-anchor",
        "--chain-only",
        &index,
        &reads,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    let rust_debug = rust_stderr
        .lines()
        .filter(|l| l.starts_with("QN\t") || l.starts_with("SD\t") || l.starts_with("AC\t"))
        .collect::<Vec<_>>();
    let original_debug = original_stderr
        .lines()
        .filter(|l| l.starts_with("QN\t") || l.starts_with("SD\t") || l.starts_with("AC\t"))
        .collect::<Vec<_>>();
    assert_eq!(rust_debug, original_debug);
    assert!(!rust_debug.is_empty());
}

#[test]
fn cli_map_debug_alignment_stderr_matches_original_on_real_index_reads() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");

    let args = [
        "map",
        "--dbg-aln-seq",
        "-a",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &read1,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    let rust_debug = rust_stderr
        .lines()
        .filter(|l| {
            l.starts_with("===>")
                || l.starts_with("cigar=")
                || !l.is_empty()
                    && l.bytes()
                        .all(|b| matches!(b, b'A' | b'C' | b'G' | b'T' | b'N'))
        })
        .collect::<Vec<_>>();
    let original_debug = original_stderr
        .lines()
        .filter(|l| {
            l.starts_with("===>")
                || l.starts_with("cigar=")
                || !l.is_empty()
                    && l.bytes()
                        .all(|b| matches!(b, b'A' | b'C' | b'G' | b'T' | b'N'))
        })
        .collect::<Vec<_>>();
    assert_eq!(rust_debug, original_debug);
    assert!(!rust_debug.is_empty());

    let args = [
        "map",
        "--dbg-aln-pe",
        "-a",
        "-I",
        "400,100,800,50",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &read1,
        &read2,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    let rust_debug = rust_stderr
        .lines()
        .filter(|l| {
            l.starts_with("===>")
                || l.starts_with("max=")
                || !l.is_empty()
                    && l.bytes()
                        .all(|b| matches!(b, b'A' | b'C' | b'G' | b'T' | b'N'))
        })
        .collect::<Vec<_>>();
    let original_debug = original_stderr
        .lines()
        .filter(|l| {
            l.starts_with("===>")
                || l.starts_with("max=")
                || !l.is_empty()
                    && l.bytes()
                        .all(|b| matches!(b, b'A' | b'C' | b'G' | b'T' | b'N'))
        })
        .collect::<Vec<_>>();
    assert_eq!(rust_debug, original_debug);
    assert!(!rust_debug.is_empty());
}

#[test]
fn cli_map_debug_anchor_positions_stderr_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = [
        "map",
        "--dbg-qname",
        "--dbg-an-pos",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &reads,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    let rust_debug = rust_stderr
        .lines()
        .filter(|l| l.starts_with("QN\t") || l.starts_with("AF\t") || l.starts_with("AD\t"))
        .collect::<Vec<_>>();
    let original_debug = original_stderr
        .lines()
        .filter(|l| l.starts_with("QN\t") || l.starts_with("AF\t") || l.starts_with("AD\t"))
        .collect::<Vec<_>>();
    assert_eq!(rust_debug, original_debug);
    assert!(rust_debug.iter().any(|l| l.starts_with("AF\t")));
    assert!(rust_debug.iter().any(|l| l.starts_with("AD\t")));
}

#[test]
fn cli_parallel_paired_mapping_can_write_worker_diagnostics() {
    use std::{
        thread,
        time::{Duration, Instant},
    };

    let mut child = Command::new(env!("CARGO_BIN_EXE_minibwa-rs"))
        .args([
            "map",
            "-t",
            "2",
            "minibwa/chrM-human",
            "minibwa/test/chrM-read_1.fa.gz",
            "minibwa/test/chrM-read_2.fa.gz",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "paired mapping timed out: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("[M::mb_pestat::FR]"), "{stderr}");
}

#[test]
fn cli_map_warns_like_original_for_unbalanced_paired_inputs() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_unbalanced_pairs_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let r1 = dir.join("r1.fa");
    let r2 = dir.join("r2.fa");
    std::fs::write(
        &r1,
        b">A00744:46:HV3C3DSXX:2:2452:16161:4210\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n>A00744:46:HV3C3DSXX:2:1614:12373:19727\nATCTGACAACAGAGGCTTACGACCCCTTATTTACCGAGAAAGCTCACAAGAACTGCTAACTCATGCCCCCATGTCTAACAACATGGCTTTCTCAACTTTTAAAGGATAACAGCTATCCATTGGTCTTAGGCCCCAAAAATTTTGGTGCAAC\n",
    )
    .unwrap();
    std::fs::write(
        &r2,
        b">A00744:46:HV3C3DSXX:2:2452:16161:4210\nACCTCATGGGCTACACCTTGACCTAACGTCTTTACGTGGGTACTTGCGCTTACTTTGTAGCCTTCATCAGGGTTTGCTGAAGATGGCGGTATATAGGCTGAGCAAGAGGTGGTGAGGTTGATCGGGGTTTATCGATTACAGAACAGGCTCC\n",
    )
    .unwrap();

    let args = [
        "map",
        "-f",
        "--chain-only",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &r1.to_string_lossy(),
        &r2.to_string_lossy(),
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    let warning =
        "[W::mb_bseq_read_frag]\u{1b}[1;31m query files have different number of records; extra records skipped.\u{1b}[0m";
    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    assert!(original.status.success());
    assert!(original_stderr.contains(warning));
    if cfg!(feature = "validateinput") {
        assert_eq!(rust.status.code(), Some(1));
        assert!(rust_stderr.contains("ERROR: query files have different number of records"));
    } else {
        assert!(rust.status.success());
        assert_eq!(rust.stdout, original.stdout);
        assert_eq!(rust_stderr.matches(warning).count(), 1);
    }
}

#[test]
fn cli_map_warns_like_original_for_empty_sequence_name() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_empty_name_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("empty-name.fa");
    std::fs::write(
        &reads,
        b">\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n",
    )
    .unwrap();

    let args = [
        "map",
        "-f",
        "--chain-only",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &reads.to_string_lossy(),
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let warning = "[WARNING]\u{1b}[1;31m empty sequence name in the input.\u{1b}[0m";
    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    assert!(rust_stderr.contains(warning));
    assert!(original_stderr.contains(warning));
}

#[test]
fn cli_map_rejects_truncated_fastq_quality() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_truncated_fastq_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("first.fq");
    let next = dir.join("next.fq");
    let overlong = dir.join("overlong.fq");
    std::fs::write(&first, b"@bad\nACGTACGT\n+\nFFFF\n").unwrap();
    std::fs::write(&next, b"@good\nACGT\n+\nFFFF\n@bad\nACGTACGT\n+\nFFFF\n").unwrap();
    std::fs::write(&overlong, b"@bad\nACGT\n+\nFFFFFF\n").unwrap();
    let middle = dir.join("middle.fq");
    std::fs::write(
        &middle,
        b"@r1\nACGTACGT\n+\nIIIIIIII\n@bad\nACGTACGT\n+\nIIII\n@r3\nACGTACGT\n+\nIIIIIIII\n",
    )
    .unwrap();

    for (reads, chunk_size, warning) in [
        (
            &first,
            "1k,1k",
            "[WARNING]\u{1b}[1;31m failed to parse the first FASTA/FASTQ record. Continue anyway.\u{1b}[0m",
        ),
        (
            &next,
            "1k,1k",
            "[WARNING]\u{1b}[1;31m failed to parse the FASTA/FASTQ record next to 'good'. Continue anyway.\u{1b}[0m",
        ),
        (
            &overlong,
            "1k,1k",
            "[WARNING]\u{1b}[1;31m failed to parse the first FASTA/FASTQ record. Continue anyway.\u{1b}[0m",
        ),
        (
            &middle,
            "1k,1k",
            "[WARNING]\u{1b}[1;31m failed to parse the FASTA/FASTQ record next to 'r1'. Continue anyway.\u{1b}[0m",
        ),
    ] {
        let reads_s = reads.to_string_lossy().into_owned();
        let args = [
            "map",
            "-f",
            "--chain-only",
            "-t",
            "1",
            "-K",
            chunk_size,
            &index,
            &reads_s,
        ];
        let rust = Command::new(rust_bin).args(args).output().unwrap();
        let original = Command::new(original_bin).args(args).output().unwrap();
        // Upstream warns, resynchronizes and exits 0; Rust fails (DECISIONS D1)
        // in every build, so later records are never silently dropped.
        assert_eq!(rust.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&rust.stderr);
        assert!(stderr.contains("FASTQ record 'bad'"), "{stderr}");
        assert!(stderr.contains("quality bytes"), "{stderr}");
        assert_eq!(original.status.code(), Some(0));
        let original_stderr = String::from_utf8(original.stderr).unwrap();
        assert!(original_stderr.contains(warning));
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_full_alignment_stdout_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = ["map", "-t", "1", "-K", "1k,1k", &index, &reads];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_mem_alias_stdout_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for extra in [Vec::<&str>::new(), vec!["-a"]] {
        let mut args = vec!["mem"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(
            rust.stdout,
            fix_upstream_md(&original.stdout),
            "stdout for {args:?}"
        );
    }
}

#[test]
fn cli_mem_alias_paired_stdout_matches_original_on_real_index_reads() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");

    for extra in [Vec::<&str>::new(), vec!["-a"]] {
        let mut args = vec!["mem"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &read1, &read2]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(
            rust.stdout,
            fix_upstream_md(&original.stdout),
            "stdout for {args:?}"
        );
    }
}

#[test]
fn cli_map_output_file_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_cli_map_o_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    for (mode, extra) in [("paf", Vec::<&str>::new()), ("sam", vec!["-a"])] {
        let out_path = dir.join(format!("shared.{mode}"));
        let mut rust_args = vec!["map".to_string()];
        rust_args.extend(extra.iter().map(|s| s.to_string()));
        rust_args.extend([
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            "-o".to_string(),
            out_path.to_string_lossy().into_owned(),
            index.clone(),
            reads.clone(),
        ]);
        let mut original_args = vec!["map".to_string()];
        original_args.extend(extra.iter().map(|s| s.to_string()));
        original_args.extend([
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            "-o".to_string(),
            out_path.to_string_lossy().into_owned(),
            index.clone(),
            reads.clone(),
        ]);
        let rust = Command::new(rust_bin).args(&rust_args).output().unwrap();
        let rust_file = std::fs::read(&out_path).unwrap();
        let original = Command::new(original_bin)
            .args(&original_args)
            .output()
            .unwrap();
        let original_file = std::fs::read(&out_path).unwrap();
        assert_eq!(rust.status.code(), Some(0));
        assert_eq!(original.status.code(), Some(0));
        assert_eq!(rust.stdout, original.stdout);
        assert_eq!(rust_file, original_file);
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_output_file_open_failure_exits_1_unlike_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_map_o_fail_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("read.fa");
    std::fs::write(
        &reads,
        b">r\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n",
    )
    .unwrap();

    for extra in [Vec::<&str>::new(), vec!["-a"]] {
        let out = dir.join("missing-dir").join("out");
        let out_s = out.to_string_lossy().into_owned();
        let reads_s = reads.to_string_lossy().into_owned();
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", "-o", &out_s, &index, &reads_s]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        // Upstream exits 0 silently (UPSTREAM_BUGS.md B5).
        assert_eq!(rust.status.code(), Some(1), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_paired_sam_stdout_matches_original_on_real_index_reads() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");

    let args = [
        "map", "-a", "-t", "1", "-K", "1k,1k", &index, &read1, &read2,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_map_paired_names_stop_at_nul_like_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_pair_nul_name_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let r1 = dir.join("r1.fa");
    let r2 = dir.join("r2.fa");
    std::fs::write(
        &r1,
        b">pair\0left/1\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n",
    )
    .unwrap();
    std::fs::write(
        &r2,
        b">pair\0right/2\nACCTCATGGGCTACACCTTGACCTAACGTCTTTACGTGGGTACTTGCGCTTACTTTGTAGCCTTCATCAGGGTTTGCTGAAGATGGCGGTATATAGGCTGAGCAAGAGGTGGTGAGGTTGATCGGGGTTTATCGATTACAGAACAGGCTCC\n",
    )
    .unwrap();
    let r1_s = r1.to_string_lossy().into_owned();
    let r2_s = r2.to_string_lossy().into_owned();

    let args = ["map", "-a", "-t", "1", "-K", "1k,1k", &index, &r1_s, &r2_s];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_sam_tag_modes_match_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for extra in [
        vec!["-b", "cs"],
        vec!["-b", "md"],
        vec!["-b", "MD"],
        vec!["-b", "ds"],
        vec!["--eqx"],
    ] {
        let mut args = vec!["map", "-a"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0));
        assert_eq!(original.status.code(), Some(0));
        assert_eq!(rust.stdout, fix_upstream_md(&original.stdout));
    }
}

#[test]
fn cli_map_read_group_output_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    let args = [
        "map",
        "-a",
        "-R",
        "@RG\\tID:grp1\\tSM:sample",
        "-t",
        "1",
        "-K",
        "1k,1k",
        &index,
        &reads,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let stdout = String::from_utf8(rust.stdout).unwrap();
    assert!(stdout.contains("@RG\tID:grp1\tSM:sample\n"));
    assert!(stdout.contains("\tRG:Z:grp1\t"));
}

#[test]
fn cli_map_read_group_diagnostics_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let long_id = format!("@RG\\tID:{}", "a".repeat(256));

    for (rg, diagnostic) in [
        ("XX\\tID:foo".to_string(), "[ERROR] the read group line is not started with @RG"),
        (
            "@RG\tID:foo".to_string(),
            "[ERROR] the read group line contained literal <tab> characters -- replace with escaped tabs: \\t",
        ),
        ("@RG\\tSM:bar".to_string(), "[ERROR] no ID within the read group line"),
        (long_id, "[ERROR] @RG:ID is longer than 255 characters"),
    ] {
        let args = ["map", "-a", "-R", &rg, "-t", "1", "-K", "1k,1k", &index, &reads];
        let rust = Command::new(rust_bin).args(args).output().unwrap();
        let original = Command::new(original_bin).args(args).output().unwrap();
        assert_eq!(rust.status.code(), Some(1), "rust status for {rg:?}");
        assert_eq!(
            original.status.code(),
            Some(1),
            "original status for {rg:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {rg:?}");

        let rust_stderr = String::from_utf8(rust.stderr).unwrap();
        let original_stderr = String::from_utf8(original.stderr).unwrap();
        assert!(rust_stderr.contains(diagnostic), "rust stderr for {rg:?}");
        assert!(
            original_stderr.contains(diagnostic),
            "original stderr for {rg:?}"
        );
    }
}

#[test]
fn cli_map_copy_comment_matches_original_for_fasta_comment() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_copy_comment_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("comment.fa");
    std::fs::write(
        &reads,
        b">commented sample=chrM lane=1\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n",
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    for extra in [Vec::<&str>::new(), vec!["-a"]] {
        let mut args = vec!["map", "-y"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads_s]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0));
        assert_eq!(original.status.code(), Some(0));
        assert_eq!(rust.stdout, original.stdout);
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_copy_comment_embedded_nul_truncates_like_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_copy_comment_nul_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("nul-comment.fa");
    std::fs::write(
        &reads,
        b">nulled cc:Z:ok\0hidden\nACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC\n",
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    for extra in [Vec::<&str>::new(), vec!["-a"]] {
        let mut args = vec!["map", "-y"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads_s]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0));
        assert_eq!(original.status.code(), Some(0));
        assert_eq!(rust.stdout, original.stdout);
        assert!(!rust.stdout.windows(b"hidden".len()).any(|w| w == b"hidden"));
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_converts_u_to_t_like_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_u_to_t_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("u.fa");
    std::fs::write(
        &reads,
        b">rna_style\nACUCACCUCAGUUGUAAAAAACUCCAGUUGACACAAAAUAGACUACGAAAGUGGCUUUAACAUAUCUGAACACACAAUAGCUAAGACCCAAACUGGGAUUAGAUACCCCACUAUGCUUAGCCCUAAACCUCAACAGUUAAAUCAACAAAAC\n",
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    for extra in [Vec::<&str>::new(), vec!["-a"], vec!["-f", "--chain-only"]] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads_s]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_fastq_quality_output_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_fastq_qual_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("reads.fq");
    let seq = "ACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC";
    let alphabet =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#$%&()*+,-./:;<=>?@[]^_`{|}~";
    let qual = alphabet.repeat(seq.len() / alphabet.len() + 1);
    let qual = &qual[..seq.len()];
    std::fs::write(
        &reads,
        format!("@fq_read comment=qual\n{seq}\n+\n{qual}\n").as_bytes(),
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    for extra in [Vec::<&str>::new(), vec!["-a"], vec!["-a", "-y"]] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads_s]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_wrapped_fasta_fastq_records_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_wrapped_reads_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let seq = "ACTCACCTGAGTTGTAAAAAACTCCAGTTGACACAAAATAGACTACGAAAGTGGCTTTAACATATCTGAACACACAATAGCTAAGACCCAAACTGGGATTAGATACCCCACTATGCTTAGCCCTAAACCTCAACAGTTAAATCAACAAAAC";
    let (seq_a, seq_b) = seq.split_at(73);

    let fasta = dir.join("wrapped.fa");
    std::fs::write(
        &fasta,
        format!(">wrapped_fa comment=fasta\r\n{seq_a}\r\n\r\n{seq_b}\r\n").as_bytes(),
    )
    .unwrap();

    let fastq = dir.join("wrapped.fq");
    let alphabet =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#$%&()*+,-./:;<=>?@[]^_`{|}~";
    let qual = alphabet.repeat(seq.len() / alphabet.len() + 1);
    let qual = &qual[..seq.len()];
    let (qual_a, qual_b) = qual.split_at(73);
    std::fs::write(
        &fastq,
        format!("@wrapped_fq comment=fastq\r\n{seq_a}\r\n\r\n{seq_b}\r\n+\r\n{qual_a}\r\n\r\n{qual_b}\r\n")
            .as_bytes(),
    )
    .unwrap();

    for (reads, extra) in [
        (fasta.to_string_lossy().into_owned(), Vec::<&str>::new()),
        (fasta.to_string_lossy().into_owned(), vec!["-a", "-y"]),
        (fastq.to_string_lossy().into_owned(), Vec::<&str>::new()),
        (fastq.to_string_lossy().into_owned(), vec!["-a", "-y"]),
    ] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }

    for path in [&fasta, &fastq] {
        let args = ["fastmap", "-l", "19", &index, path.to_str().unwrap()];
        let rust = Command::new(rust_bin).args(args).output().unwrap();
        let original = Command::new(original_bin).args(args).output().unwrap();
        assert!(rust.status.success());
        assert!(original.status.success());
        assert_eq!(rust.stdout, original.stdout, "fastmap stdout for {path:?}");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_unmapped_output_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_unmapped_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("nohit.fa");
    std::fs::write(
        &reads,
        b">nohit\nNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNN\n",
    )
    .unwrap();
    let reads_s = reads.to_string_lossy().into_owned();

    for extra in [
        vec!["-f", "--chain-only"],
        vec!["-f", "--chain-only", "-u"],
        vec!["-a"],
    ] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads_s]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_map_option_diagnostics_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for args in [
        vec!["map", "-x", "unknown"],
        vec!["map", "-k"],
        vec!["map", "--definitely-not-an-option"],
        vec!["map", "--pe-predef"],
        vec!["map", "--pe-predef=no"],
        vec!["map", "--kalloc=maybe"],
        vec!["map", "--pe=maybe"],
        vec!["map", "--long=maybe"],
        vec!["map", "--adap=maybe"],
    ] {
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(1));
        assert_eq!(original.status.code(), Some(1));
        assert_eq!(rust.stdout, original.stdout);
        assert_eq!(rust.stderr, original.stderr);
    }

    let args = [
        "map", "-a", "-b", "bad", "-t", "1", "-K", "1k,1k", &index, &reads,
    ];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);
    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    let warning = "-b only takes 'cs', 'ds' or 'MD'. Invalid values are assumed to be 'cs'.";
    assert!(rust_stderr.contains(warning));
    assert!(original_stderr.contains(warning));
}

#[test]
fn cli_map_missing_query_file_diagnostic_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let missing = std::env::temp_dir().join(format!(
        "minibwa_rs_missing_query_{}.fa",
        std::process::id()
    ));
    let missing = missing.to_string_lossy().into_owned();

    let args = ["map", "-f", "--chain-only", &index, &missing];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    // Upstream prints the error but exits 0 (UPSTREAM_BUGS.md B5).
    assert_eq!(rust.status.code(), Some(1));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let expected = format!("ERROR: failed to open file '{missing}': No such file or directory");
    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    assert!(rust_stderr.contains(&expected));
    assert!(original_stderr.contains(&expected));
    assert!(original_stderr.contains("[M::main] Version: 0.7-r429-dirty\n"));
    assert!(!rust_stderr.contains("os error"));
    assert!(!original_stderr.contains("os error"));
}

#[test]
fn cli_map_bare_kalloc_returns_error() {
    assert_cli_error(
        &["map", "--chain-only", "--kalloc", "index", "reads.fa"],
        "--kalloc requires 'yes' or 'no'",
    );
}

#[test]
fn cli_map_nonpositive_threads_return_errors() {
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let reads = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/minibwa/test/chrM-read_1.fa.gz"
    );
    for threads in ["0", "-1"] {
        assert_cli_error(
            &["map", "--chain-only", "-t", threads, index, reads],
            "thread count must be positive",
        );
    }
}

#[test]
fn cli_map_rejects_scoring_options_that_make_the_mapper_undefined() {
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let reads = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/minibwa/test/chrM-read_1.fa.gz"
    );
    for (options, error) in [
        (&["-A", "0"][..], "match score must be"),
        (
            &["-E", "0,0", "-O", "1,1"][..],
            "gap extension penalties must be",
        ),
        (&["-c", "-2"][..], "seed occurrence limits must be"),
        (&["-A", "127", "-B", "127"][..], "one-base gap penalty"),
        (
            &["-O", "2147483647,2147483647"][..],
            "gap opening penalties must be",
        ),
        (
            &["-g", "-2147483648"][..],
            "gap size and bandwidths must be nonnegative",
        ),
        (
            &["-w", "-2147483648"][..],
            "gap size and bandwidths must be nonnegative",
        ),
    ] {
        let mut args = vec!["map"];
        args.extend_from_slice(options);
        args.extend([index, reads]);
        assert_cli_error(&args, error);
    }
}

#[test]
fn cli_map_handles_maximum_minimum_alignment_score() {
    let bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let reads = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/minibwa/test/chrM-read_1.fa.gz"
    );
    let out = Command::new(bin)
        .args(["map", "-f", "-u", "-s", "2147483647", index, reads])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
}

#[test]
fn cli_map_debug_prints_names_of_reads_without_seeds() {
    let bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let mut child = Command::new(bin)
        .args(["map", "-f", "--dbg-qname", index, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b">no_seed\nNNNNNNNNNNNNNNNNNNNN\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr)
        .lines()
        .any(|line| line == "QN\tno_seed"));
}

#[test]
fn cli_map_extends_an_even_seed_from_its_midpoint() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let run = |bin: &str| {
        let mut child = Command::new(bin)
            .args(["map", "-f", "-l", "10", "-m", "15", "-s", "10", index, "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b">q194\nATAAGGAAAGGTTAAAAAAA\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let original = run(original_bin);
    assert!(String::from_utf8_lossy(&original).contains("\tcg:Z:20M"));
    assert_eq!(run(rust_bin), original);
}

#[test]
fn cli_map_handles_maximum_unpaired_penalty() {
    let bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let out = Command::new(bin)
        .args([
            "map",
            "-f",
            "-U",
            "2147483647",
            "minibwa/chrM-human",
            "minibwa/test/chrM-read_1.fa.gz",
            "minibwa/test/chrM-read_2.fa.gz",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.stdout.is_empty());
}

#[test]
fn cli_map_accepts_maximum_chaining_distance_and_alignment_band() {
    let bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let reads = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/minibwa/test/chrM-read_1.fa.gz"
    );
    for opt in ["-w", "-g"] {
        let out = Command::new(bin)
            .args(["map", "-f", opt, "2147483647", index, reads])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{opt}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.stdout.is_empty(), "{opt}");
    }
}

#[test]
fn cli_map_output_open_failure_reports_error_and_exits_1() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let out = std::env::temp_dir()
        .join(format!("minibwa_rs_missing_out_dir_{}", std::process::id()))
        .join("out.paf");
    let out = out.to_string_lossy().into_owned();

    let args = ["map", "-f", "--chain-only", "-o", &out, &index, &reads];
    let rust = Command::new(rust_bin).args(args).output().unwrap();
    let original = Command::new(original_bin).args(args).output().unwrap();
    // Upstream exits 0 without a message (UPSTREAM_BUGS.md B5).
    assert_eq!(rust.status.code(), Some(1));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(rust.stdout, original.stdout);

    let rust_stderr = String::from_utf8(rust.stderr).unwrap();
    let original_stderr = String::from_utf8(original.stderr).unwrap();
    assert!(
        rust_stderr.contains(&format!("ERROR: failed to open file '{out}' for writing: ")),
        "{rust_stderr}"
    );
    assert!(original_stderr.contains("[M::main] Version: 0.7-r429-dirty\n"));
}

#[test]
fn cli_map_long_preset_matches_original_on_real_index_single_read() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for extra in [
        vec!["--long"],
        vec!["--long", "-a"],
        vec!["--long", "-f", "--chain-only"],
    ] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0));
        assert_eq!(original.status.code(), Some(0));
        assert_eq!(rust.stdout, original.stdout);
    }
}

#[test]
fn cli_map_scoring_and_chaining_option_matrix_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for extra in [
        // -O 3,9 -E 1,2 would be a degenerate two-piece model, where upstream
        // reports wrong scores (UPSTREAM_BUGS D7); use a real two-piece model.
        vec!["-A", "2", "-B", "6", "-O", "3,9", "-E", "2,1", "-a"],
        vec!["-k", "19", "-c", "500", "-g", "5k", "-w", "50", "-W", "200"],
        vec!["-m", "15", "-p", "0.75", "-N", "2"],
        vec!["-s", "10", "-a"],
        vec!["--eqx", "-a"],
    ] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

#[test]
fn cli_map_single_read_option_matrix_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");

    for extra in [
        vec!["--outn=1"],
        vec!["-u"],
        vec!["-5"],
        vec!["-Y", "-a"],
        vec!["--hic"],
        vec!["--rescue=0", "-a"],
        vec!["--kalloc=yes"],
        vec!["--kalloc=no"],
        vec!["--kalloc=y"],
        vec!["--kalloc=n"],
        vec!["--pe=yes"],
        vec!["--pe=no"],
        vec!["--pe=y"],
        vec!["--pe=n"],
        vec!["--adap=yes"],
        vec!["--adap=no"],
        vec!["--long=yes"],
        vec!["--long=no"],
        vec!["--long=y"],
        vec!["--long=n"],
        vec!["-I", "400,100,800,50", "-a"],
    ] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &reads]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

#[test]
fn cli_map_paired_option_matrix_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");

    for extra in [
        vec!["-I", "400,100,800,50"],
        vec!["--chain-only"],
        vec!["--rescue=0"],
        vec!["-P"],
        vec!["--pe=no"],
        vec!["--pe=yes"],
        vec!["--pe=n"],
        vec!["--pe=y"],
        vec!["--kalloc=no"],
        vec!["--kalloc=yes"],
        vec!["--kalloc=n"],
        vec!["--kalloc=y"],
        vec!["--adap=no"],
        vec!["--adap=yes"],
        vec!["--long=no"],
        vec!["--long=yes"],
        vec!["--hic"],
        vec!["--outn=1"],
        vec!["-Y"],
        vec!["-5"],
        vec!["-u"],
    ] {
        let mut args = vec!["map", "-a"];
        args.extend(extra);
        args.extend(["-t", "1", "-K", "1k,1k", &index, &read1, &read2]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

fn grch38_index_prefix_from_env_or_bench_default(impl_name: &str) -> String {
    if let Ok(prefix) = std::env::var(format!(
        "MINIBWA_GRCH38_{}_INDEX_PREFIX",
        impl_name.to_ascii_uppercase()
    )) {
        return prefix;
    }
    let bench_root = std::env::var("MINIBWA_GRCH38_BENCH_INDEX_ROOT").unwrap_or_else(|_| {
        "/big/temp/minibwa/zenodo-20097931-bench-mimalloc-t20-normal/index".to_string()
    });
    format!("{bench_root}/{impl_name}/ref.normal")
}

fn assert_grch38_index_available(prefix: &str) {
    for ext in ["l2b", "mbw"] {
        let path = format!("{prefix}.{ext}");
        assert!(
            std::path::Path::new(&path).exists(),
            "missing full GRCh38 index file {path}; set MINIBWA_GRCH38_BENCH_INDEX_ROOT or MINIBWA_GRCH38_C_INDEX_PREFIX/MINIBWA_GRCH38_RUST_INDEX_PREFIX"
        );
    }
}

#[test]
#[ignore = "requires full GRCh38 normal indexes from the Zenodo 20097931 benchmark"]
fn cli_map_zenodo_wgs_20thread_core_mismatch_fixture_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let c_index = grch38_index_prefix_from_env_or_bench_default("c");
    let rust_index = grch38_index_prefix_from_env_or_bench_default("rust");
    assert_grch38_index_available(&c_index);
    assert_grch38_index_available(&rust_index);
    let read1 =
        format!("{manifest_dir}/tests/fixtures/zenodo_20097931_parity/wgs_core_mismatch_1.fq");
    let read2 =
        format!("{manifest_dir}/tests/fixtures/zenodo_20097931_parity/wgs_core_mismatch_2.fq");

    let original = Command::new(original_bin)
        .args(["map", "-t", "20", &c_index, &read1, &read2])
        .output()
        .unwrap();
    let rust = Command::new(rust_bin)
        .args(["map", "-t", "20", &rust_index, &read1, &read2])
        .output()
        .unwrap();
    assert_eq!(original.status.code(), Some(0), "original status");
    assert_eq!(rust.status.code(), Some(0), "rust status");
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
#[ignore = "requires full GRCh38 normal indexes from the Zenodo 20097931 benchmark"]
fn cli_map_zenodo_ont_20thread_mapq_tag_fixture_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let c_index = grch38_index_prefix_from_env_or_bench_default("c");
    let rust_index = grch38_index_prefix_from_env_or_bench_default("rust");
    assert_grch38_index_available(&c_index);
    assert_grch38_index_available(&rust_index);
    let reads =
        format!("{manifest_dir}/tests/fixtures/zenodo_20097931_parity/ont_mapq_tag_mismatch.fa");

    let original = Command::new(original_bin)
        .args(["map", "-x", "lr", "-t", "20", &c_index, &reads])
        .output()
        .unwrap();
    let rust = Command::new(rust_bin)
        .args(["map", "-x", "lr", "-t", "20", &rust_index, &reads])
        .output()
        .unwrap();
    assert_eq!(original.status.code(), Some(0), "original status");
    assert_eq!(rust.status.code(), Some(0), "rust status");
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
#[ignore = "requires full GRCh38 normal indexes from the Zenodo 20097931 benchmark"]
fn cli_map_zenodo_wgs_20thread_mapq_tag_fixture_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let c_index = grch38_index_prefix_from_env_or_bench_default("c");
    let rust_index = grch38_index_prefix_from_env_or_bench_default("rust");
    assert_grch38_index_available(&c_index);
    assert_grch38_index_available(&rust_index);
    let read1 =
        format!("{manifest_dir}/tests/fixtures/zenodo_20097931_parity/wgs_mapq_tag_mismatch_1.fq");
    let read2 =
        format!("{manifest_dir}/tests/fixtures/zenodo_20097931_parity/wgs_mapq_tag_mismatch_2.fq");

    let original = Command::new(original_bin)
        .args(["map", "-t", "20", &c_index, &read1, &read2])
        .output()
        .unwrap();
    let rust = Command::new(rust_bin)
        .args(["map", "-t", "20", &rust_index, &read1, &read2])
        .output()
        .unwrap();
    assert_eq!(original.status.code(), Some(0), "original status");
    assert_eq!(rust.status.code(), Some(0), "rust status");
    assert_eq!(rust.stdout, original.stdout);
}

#[test]
fn cli_index_outputs_match_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!("minibwa_rs_cli_index_cmp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_prefix = dir.join("rust");
    let original_prefix = dir.join("original");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGT\n").unwrap();

    let rust = Command::new(rust_bin)
        .args([
            "index",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &rust_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "index",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &original_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("l2b")).unwrap(),
        std::fs::read(original_prefix.with_extension("l2b")).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("mbw")).unwrap(),
        std::fs::read(original_prefix.with_extension("mbw")).unwrap()
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_thread_count_is_validated_and_clamped() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_index_threads_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    std::fs::write(&fasta, b">ctg\nACGTACGTTTGACCAGTACGT\n").unwrap();
    let fasta = fasta.to_string_lossy().into_owned();
    for t in ["-1"] {
        let prefix = dir.join(format!("bad{t}")).to_string_lossy().into_owned();
        let out = Command::new(rust_bin)
            .args(["index", "-t", t, &fasta, &prefix])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "-t {t}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("thread count must be positive"), "{stderr}");
    }
    // -t 0 means "available parallelism" (like libsais/OpenMP) and a huge -t is
    // clamped to it; output is unchanged.
    let mut outputs = Vec::new();
    for t in ["1", "0", "100000"] {
        let prefix = dir.join(format!("t{t}")).to_string_lossy().into_owned();
        let out = Command::new(rust_bin)
            .args(["index", "-t", t, &fasta, &prefix])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let l2b = format!("{prefix}.l2b");
        let gen = Command::new(rust_bin)
            .args(["genbwt", "-t", t, &l2b, &format!("{prefix}.bwt")])
            .output()
            .unwrap();
        assert_eq!(gen.status.code(), Some(0));
        outputs.push((
            std::fs::read(format!("{prefix}.mbw")).unwrap(),
            std::fs::read(format!("{prefix}.bwt")).unwrap(),
        ));
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(outputs[0], outputs[2]);
    let gen = Command::new(rust_bin)
        .args([
            "genbwt",
            "-t",
            "-1",
            &format!("{}/t1.l2b", dir.display()),
            &format!("{}/x.bwt", dir.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(gen.status.code(), Some(1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_rejects_malformed_reference_fastq() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_index_badfq_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fq");
    let mut input = b"@c1\n".to_vec();
    input.extend(std::iter::repeat_n(b"ACGTTGCA".as_slice(), 40).flatten());
    input.extend_from_slice(b"\n+\n");
    input.extend_from_slice(&[b'I'; 320]);
    input.extend_from_slice(b"\n@c2\n\n+\n@@@\n>c3\nACGTACGTACGTAAAC\n");
    std::fs::write(&fasta, input).unwrap();
    let prefix = dir.join("out");
    let out = Command::new(rust_bin)
        .args(["index", &fasta.to_string_lossy(), &prefix.to_string_lossy()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("quality lengths differ"), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_low_memory_outputs_match_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_index_lowmem_cmp_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_prefix = dir.join("rust");
    let original_prefix = dir.join("original");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGTACGTACGTACGTACGTACGT\n").unwrap();

    let rust = Command::new(rust_bin)
        .args([
            "index",
            "-l",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &rust_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "index",
            "-l",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &original_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("l2b")).unwrap(),
        std::fs::read(original_prefix.with_extension("l2b")).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("mbw")).unwrap(),
        std::fs::read(original_prefix.with_extension("mbw")).unwrap()
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_low_memory_handles_short_and_singleton_blocks() {
    let bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_index_edge_blocks_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let normal = dir.join("normal");
    let low = dir.join("low");
    for (seq, block, meth) in [
        ("C", "16", true),
        ("nAgCnAt", "16", false),
        ("SNCtAStAa", "16", false),
        ("nAgCnAtctnGTcTG", "16", false),
        ("SaNnAncggGtcCtNcAcAACAaGGggNGgaTTNSCASGATctAgTttTcaGncnCGnTNTtTC", "64", true),
        ("nGSCACcGccaACTNncNCNntTTTctGaAaAaGgNgaTgNCANTTggnNtNcSgnGcnaGgacCCAatgTTAAtaGCctcSancGAnCaatgNtAcntcSccgtcGSaAnTgGcCCGTGCnSTCCGg", "16", false),
    ] {
        std::fs::write(&fasta, format!(">a comment\r\n{seq}\r\n\r\n")).unwrap();
        for (prefix, options) in [
            (&normal, &[][..]),
            (&low, &["-l", "-b", block][..]),
        ] {
            let mut cmd = Command::new(bin);
            cmd.arg("index").args(options);
            if meth {
                cmd.arg("--meth");
            }
            let out = cmd.arg(&fasta).arg(prefix).output().unwrap();
            assert!(out.status.success(), "{options:?}: {}", String::from_utf8_lossy(&out.stderr));
        }
        let suffixes = if meth { &["mbw", "meth.mbw"][..] } else { &["mbw"][..] };
        for suffix in suffixes {
            assert_eq!(
                std::fs::read(normal.with_extension(suffix)).unwrap(),
                std::fs::read(low.with_extension(suffix)).unwrap(),
                "reference length {}, block size {block}, {suffix}",
                seq.len()
            );
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_rejects_an_empty_reference() {
    let dir = std::env::temp_dir().join(format!("minibwa_rs_index_empty_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("empty.fa");
    let prefix = dir.join("idx");
    std::fs::write(&fasta, b">empty\n").unwrap();
    assert_cli_error(
        &["index", fasta.to_str().unwrap(), prefix.to_str().unwrap()],
        "contains no bases",
    );
    assert!(!prefix.with_extension("mbw").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_low_memory_meth_outputs_match_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_index_lowmem_meth_cmp_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_prefix = dir.join("rust");
    let original_prefix = dir.join("original");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGTACGTACGTACGTACGTACGT\n").unwrap();

    let rust = Command::new(rust_bin)
        .args([
            "index",
            "-l",
            "--meth",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &rust_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "index",
            "-l",
            "--meth",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &original_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));

    let original_restore_l2b = Command::new(original_bin)
        .args([
            "fa2bit",
            &fasta.to_string_lossy(),
            &original_prefix.with_extension("l2b").to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(original_restore_l2b.status.code(), Some(0));

    for ext in ["l2b", "mbw", "meth.mbw"] {
        assert_eq!(
            std::fs::read(rust_prefix.with_extension(ext)).unwrap(),
            std::fs::read(original_prefix.with_extension(ext)).unwrap(),
            "low-memory meth index mismatch for {ext}"
        );
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_outputs_match_original_for_real_chrm_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let fasta = format!("{manifest_dir}/minibwa/test/chrM-human.fa.gz");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_index_real_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let rust_prefix = dir.join("rust");
    let original_prefix = dir.join("original");

    let rust = Command::new(rust_bin)
        .args(["index", "-u", "2", &fasta, &rust_prefix.to_string_lossy()])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "index",
            "-u",
            "2",
            &fasta,
            &original_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("l2b")).unwrap(),
        std::fs::read(original_prefix.with_extension("l2b")).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("mbw")).unwrap(),
        std::fs::read(original_prefix.with_extension("mbw")).unwrap()
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_fa2bit_output_matches_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_fa2bit_cmp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_l2b = dir.join("rust.l2b");
    let original_l2b = dir.join("original.l2b");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGT\n").unwrap();

    let rust = Command::new(rust_bin)
        .args([
            "fa2bit",
            &fasta.to_string_lossy(),
            &rust_l2b.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "fa2bit",
            &fasta.to_string_lossy(),
            &original_l2b.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_l2b).unwrap(),
        std::fs::read(original_l2b).unwrap()
    );

    let rust_stdout = Command::new(rust_bin)
        .args(["fa2bit", &fasta.to_string_lossy(), "-"])
        .output()
        .unwrap();
    let original_stdout = Command::new(original_bin)
        .args(["fa2bit", &fasta.to_string_lossy(), "-"])
        .output()
        .unwrap();
    assert_eq!(rust_stdout.status.code(), Some(0));
    assert_eq!(original_stdout.status.code(), Some(0));
    assert_eq!(rust_stdout.stdout, original_stdout.stdout);

    let rust_pac_stdout = Command::new(rust_bin)
        .args(["fa2bit", "-p", "-2", &fasta.to_string_lossy(), "-"])
        .output()
        .unwrap();
    let original_pac_stdout = Command::new(original_bin)
        .args(["fa2bit", "-p", "-2", &fasta.to_string_lossy(), "-"])
        .output()
        .unwrap();
    assert_eq!(rust_pac_stdout.status.code(), Some(0));
    assert_eq!(original_pac_stdout.status.code(), Some(0));
    assert_eq!(rust_pac_stdout.stdout, original_pac_stdout.stdout);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_fa2bit_metadata_control_and_nul_bytes_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_fa2bit_nul_meta_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_l2b = dir.join("rust.l2b");
    let original_l2b = dir.join("original.l2b");
    std::fs::write(&fasta, b">ctg\x01raw\0hidden comment\0tail\nACGT\n").unwrap();

    let rust = Command::new(rust_bin)
        .args([
            "fa2bit",
            &fasta.to_string_lossy(),
            &rust_l2b.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "fa2bit",
            &fasta.to_string_lossy(),
            &original_l2b.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_l2b).unwrap(),
        std::fs::read(original_l2b).unwrap()
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_fa2bit_stdin_stdout_matches_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let input = b">ctg comment here\nACGTNNACGT\n";

    for extra in [Vec::<&str>::new(), vec!["-p", "-2"]] {
        let mut rust_args = vec!["fa2bit"];
        rust_args.extend(extra.iter().copied());
        rust_args.extend(["-", "-"]);
        let mut rust_child = Command::new(rust_bin)
            .args(&rust_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        rust_child.stdin.take().unwrap().write_all(input).unwrap();
        let rust = rust_child.wait_with_output().unwrap();

        let mut original_args = vec!["fa2bit"];
        original_args.extend(extra.iter().copied());
        original_args.extend(["-", "-"]);
        let mut original_child = Command::new(original_bin)
            .args(&original_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        original_child
            .stdin
            .take()
            .unwrap()
            .write_all(input)
            .unwrap();
        let original = original_child.wait_with_output().unwrap();

        assert_eq!(rust.status.code(), Some(0), "rust status for {rust_args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {original_args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {rust_args:?}");
    }
}

#[test]
fn cli_fa2bit_output_open_failure_returns_error() {
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_fa2bit_o_fail_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGT\n").unwrap();

    for extra in [Vec::<&str>::new(), vec!["-p", "-2"]] {
        let out = dir.join("missing-dir").join("out");
        let out_s = out.to_string_lossy().into_owned();
        let fasta_s = fasta.to_string_lossy().into_owned();
        let mut args = vec!["fa2bit".to_string()];
        args.extend(extra.iter().map(|s| s.to_string()));
        args.extend([fasta_s, out_s]);

        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        assert_cli_error(&args, "could not write");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_save_failures_return_errors() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_index_save_fail_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let l2b = dir.join("in.l2b");
    let pac = dir.join("in.pac");
    let raw = dir.join("in.raw");
    let bwt = dir.join("in.mbw");
    std::fs::write(&fasta, b">ctg\nACGTACGTNNACGTACGTACGTACGTACGT\n").unwrap();

    for args in [
        vec![
            "fa2bit".to_string(),
            fasta.to_string_lossy().into_owned(),
            l2b.to_string_lossy().into_owned(),
        ],
        vec![
            "fa2bit".to_string(),
            "-p".to_string(),
            "-2".to_string(),
            fasta.to_string_lossy().into_owned(),
            pac.to_string_lossy().into_owned(),
        ],
        vec![
            "genraw".to_string(),
            pac.to_string_lossy().into_owned(),
            raw.to_string_lossy().into_owned(),
        ],
        vec![
            "raw2bwt".to_string(),
            raw.to_string_lossy().into_owned(),
            bwt.to_string_lossy().into_owned(),
        ],
    ] {
        let output = Command::new(rust_bin).args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "setup command {args:?}");
    }

    for args in [
        vec![
            "raw2bwt".to_string(),
            raw.to_string_lossy().into_owned(),
            dir.join("missing-dir/raw2bwt.mbw")
                .to_string_lossy()
                .into_owned(),
        ],
        vec![
            "genbwt".to_string(),
            "-u".to_string(),
            "2".to_string(),
            l2b.to_string_lossy().into_owned(),
            dir.join("missing-dir/genbwt.mbw")
                .to_string_lossy()
                .into_owned(),
        ],
        vec![
            "gensa".to_string(),
            bwt.to_string_lossy().into_owned(),
            dir.join("missing-dir/gensa.mbw")
                .to_string_lossy()
                .into_owned(),
        ],
        vec![
            "gensa".to_string(),
            "-r".to_string(),
            raw.to_string_lossy().into_owned(),
            dir.join("missing-dir/gensa-raw.mbw")
                .to_string_lossy()
                .into_owned(),
        ],
        vec![
            "index".to_string(),
            fasta.to_string_lossy().into_owned(),
            dir.join("missing-dir/index").to_string_lossy().into_owned(),
        ],
        vec![
            "index".to_string(),
            "--meth".to_string(),
            fasta.to_string_lossy().into_owned(),
            dir.join("missing-dir/index-meth")
                .to_string_lossy()
                .into_owned(),
        ],
    ] {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        assert_cli_error(&args, "could not write");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_low_memory_missing_prefix_returns_error() {
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_cli_index_lowmem_fail_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let prefix = dir.join("missing-dir").join("index");
    std::fs::write(&fasta, b">ctg\nACGTACGTACGTACGTACGTACGTACGTACGT\n").unwrap();
    let args = [
        "index",
        "-l",
        &fasta.to_string_lossy(),
        &prefix.to_string_lossy(),
    ];

    assert_cli_error(&args, "could not write");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_genbwt_output_matches_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_genbwt_cmp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_l2b = dir.join("rust.l2b");
    let original_l2b = dir.join("original.l2b");
    std::fs::write(&fasta, b">ctg\nACGTACGTNNACGTACGTACGT\n").unwrap();

    for (bin, l2b) in [(rust_bin, &rust_l2b), (original_bin, &original_l2b)] {
        let output = Command::new(bin)
            .args(["fa2bit", &fasta.to_string_lossy(), &l2b.to_string_lossy()])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    for extra in [Vec::<&str>::new(), vec!["-1"]] {
        let suffix = if extra.is_empty() { "both" } else { "forward" };
        let rust_bwt = dir.join(format!("rust.{suffix}.mbw"));
        let original_bwt = dir.join(format!("original.{suffix}.mbw"));
        let mut rust_args = vec!["genbwt".to_string()];
        rust_args.extend(extra.iter().map(|x| x.to_string()));
        rust_args.extend([
            "-u".to_string(),
            "2".to_string(),
            rust_l2b.to_string_lossy().into_owned(),
            rust_bwt.to_string_lossy().into_owned(),
        ]);
        let mut original_args = vec!["genbwt".to_string()];
        original_args.extend(extra.into_iter().map(|x| x.to_string()));
        original_args.extend([
            "-u".to_string(),
            "2".to_string(),
            original_l2b.to_string_lossy().into_owned(),
            original_bwt.to_string_lossy().into_owned(),
        ]);

        let rust = Command::new(rust_bin).args(rust_args).output().unwrap();
        let original = Command::new(original_bin)
            .args(original_args)
            .output()
            .unwrap();
        assert_eq!(rust.status.code(), Some(0));
        assert_eq!(original.status.code(), Some(0));
        assert_eq!(
            std::fs::read(rust_bwt).unwrap(),
            std::fs::read(original_bwt).unwrap()
        );
    }

    let rust_stdin_bwt = dir.join("rust.stdin.mbw");
    let original_stdin_bwt = dir.join("original.stdin.mbw");
    let mut rust_child = Command::new(rust_bin)
        .args(["genbwt", "-u", "2", "-", &rust_stdin_bwt.to_string_lossy()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rust_child
        .stdin
        .take()
        .unwrap()
        .write_all(&std::fs::read(&rust_l2b).unwrap())
        .unwrap();
    let rust_stdin = rust_child.wait_with_output().unwrap();
    let mut original_child = Command::new(original_bin)
        .args([
            "genbwt",
            "-u",
            "2",
            "-",
            &original_stdin_bwt.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    original_child
        .stdin
        .take()
        .unwrap()
        .write_all(&std::fs::read(&original_l2b).unwrap())
        .unwrap();
    let original_stdin = original_child.wait_with_output().unwrap();
    assert_eq!(rust_stdin.status.code(), Some(0));
    assert_eq!(original_stdin.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_stdin_bwt).unwrap(),
        std::fs::read(original_stdin_bwt).unwrap()
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_standalone_bwt_stages_match_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_bwt_stages_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let rust_pac = dir.join("rust.pac");
    let original_pac = dir.join("original.pac");
    let rust_raw = dir.join("rust.raw");
    let original_raw = dir.join("original.raw");
    let rust_bwt = dir.join("rust.bwt");
    let original_bwt = dir.join("original.bwt");
    let rust_rsa = dir.join("rust.rsa");
    let original_rsa = dir.join("original.rsa");
    let rust_sa = dir.join("rust.sa");
    let original_sa = dir.join("original.sa");
    let rust_sa_u2 = dir.join("rust.u2.sa");
    let original_sa_u2 = dir.join("original.u2.sa");
    let rust_rsa_u3 = dir.join("rust.u3.rsa");
    let original_rsa_u3 = dir.join("original.u3.rsa");
    std::fs::write(&fasta, b">ctg\nACGTACGTNNACGTACGTACGT\n").unwrap();

    for (bin, pac) in [(rust_bin, &rust_pac), (original_bin, &original_pac)] {
        let output = Command::new(bin)
            .args([
                "fa2bit",
                "-p",
                "-2",
                &fasta.to_string_lossy(),
                &pac.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }
    assert_eq!(
        std::fs::read(&rust_pac).unwrap(),
        std::fs::read(&original_pac).unwrap()
    );

    for (bin, pac, raw) in [
        (rust_bin, &rust_pac, &rust_raw),
        (original_bin, &original_pac, &original_raw),
    ] {
        let output = Command::new(bin)
            .args(["genraw", &pac.to_string_lossy(), &raw.to_string_lossy()])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    for (bin, raw, bwt) in [
        (rust_bin, &rust_raw, &rust_bwt),
        (original_bin, &original_raw, &original_bwt),
    ] {
        let output = Command::new(bin)
            .args(["raw2bwt", &raw.to_string_lossy(), &bwt.to_string_lossy()])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    for (bin, raw, rsa) in [
        (rust_bin, &rust_raw, &rust_rsa),
        (original_bin, &original_raw, &original_rsa),
    ] {
        let output = Command::new(bin)
            .args([
                "gensa",
                "-r",
                &raw.to_string_lossy(),
                &rsa.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    for (bin, bwt, sa) in [
        (rust_bin, &rust_bwt, &rust_sa),
        (original_bin, &original_bwt, &original_sa),
    ] {
        let output = Command::new(bin)
            .args(["gensa", &bwt.to_string_lossy(), &sa.to_string_lossy()])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    for (bin, bwt, sa) in [
        (rust_bin, &rust_bwt, &rust_sa_u2),
        (original_bin, &original_bwt, &original_sa_u2),
    ] {
        let output = Command::new(bin)
            .args([
                "gensa",
                "-u",
                "2",
                &bwt.to_string_lossy(),
                &sa.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    for (bin, raw, rsa) in [
        (rust_bin, &rust_raw, &rust_rsa_u3),
        (original_bin, &original_raw, &original_rsa_u3),
    ] {
        let output = Command::new(bin)
            .args([
                "gensa",
                "-r",
                "-u",
                "3",
                &raw.to_string_lossy(),
                &rsa.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    assert_eq!(
        std::fs::read(rust_raw).unwrap(),
        std::fs::read(original_raw).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_bwt).unwrap(),
        std::fs::read(original_bwt).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_rsa).unwrap(),
        std::fs::read(original_rsa).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_sa).unwrap(),
        std::fs::read(original_sa).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_sa_u2).unwrap(),
        std::fs::read(original_sa_u2).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_rsa_u3).unwrap(),
        std::fs::read(original_rsa_u3).unwrap()
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_index_meth_outputs_match_original_for_small_fasta() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir =
        std::env::temp_dir().join(format!("minibwa_rs_cli_index_meth_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("in.fa");
    let reads = dir.join("reads.fa");
    let rust_prefix = dir.join("rust");
    let original_prefix = dir.join("original");
    std::fs::write(&fasta, b">ctg\nACGTCGACGTACGTCGACGTACGTACGTCGACGT\n").unwrap();
    std::fs::write(
        &reads,
        b">r1\nACGTCGACGTACGTCGACGT\n>r2\nTCGACGTACGTACGTCGACG\n",
    )
    .unwrap();

    let rust = Command::new(rust_bin)
        .args([
            "index",
            "--meth",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &rust_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let original = Command::new(original_bin)
        .args([
            "index",
            "--meth",
            "-u",
            "2",
            &fasta.to_string_lossy(),
            &original_prefix.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(original.status.code(), Some(0));
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("l2b")).unwrap(),
        std::fs::read(original_prefix.with_extension("l2b")).unwrap()
    );
    assert_eq!(
        std::fs::read(rust_prefix.with_extension("mbw")).unwrap(),
        std::fs::read(original_prefix.with_extension("mbw")).unwrap()
    );
    assert_eq!(
        std::fs::read(dir.join("rust.meth.mbw")).unwrap(),
        std::fs::read(dir.join("original.meth.mbw")).unwrap()
    );

    let map_prefix = rust_prefix.to_string_lossy().into_owned();
    let reads_s = reads.to_string_lossy().into_owned();
    for extra in [
        Vec::<&str>::new(),
        vec!["-a"],
        vec!["-f", "--chain-only"],
        vec!["--outn=1"],
    ] {
        let mut rust_args = vec!["map".to_string(), "--meth".to_string()];
        rust_args.extend(extra.iter().map(|s| s.to_string()));
        rust_args.extend([
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            map_prefix.clone(),
            reads_s.clone(),
        ]);
        let mut original_args = vec!["map".to_string(), "--meth".to_string()];
        original_args.extend(extra.iter().map(|s| s.to_string()));
        original_args.extend([
            "-t".to_string(),
            "1".to_string(),
            "-K".to_string(),
            "1k,1k".to_string(),
            map_prefix.clone(),
            reads_s.clone(),
        ]);

        let rust_map = Command::new(rust_bin).args(&rust_args).output().unwrap();
        let original_map = Command::new(original_bin)
            .args(&original_args)
            .output()
            .unwrap();
        assert_eq!(
            rust_map.status.code(),
            Some(0),
            "rust status for {rust_args:?}"
        );
        assert_eq!(
            original_map.status.code(),
            Some(0),
            "original status for {original_args:?}"
        );
        assert_eq!(
            rust_map.stdout, original_map.stdout,
            "stdout for {rust_args:?}"
        );
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "requires .tmp/compare-yeast-now fixtures prepared from the real yeast conformance data"]
fn cli_genbwt_threaded_matches_original_on_yeast() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let fixture_dir = std::path::Path::new(manifest_dir).join(".tmp/compare-yeast-now");
    let l2b = fixture_dir.join("ref.split.rust.l2b");
    let original_l2b = fixture_dir.join("ref.split.orig.l2b");
    let original_bwt = fixture_dir.join("ref.split.orig.mbw");
    let rust_bwt = fixture_dir.join("ref.split.rust.t4.test.mbw");

    assert!(l2b.exists(), "missing fixture {}", l2b.display());
    if !original_bwt.exists() {
        let original_input = if original_l2b.exists() {
            &original_l2b
        } else {
            &l2b
        };
        let original = Command::new(original_bin)
            .args([
                "genbwt",
                "-u",
                "2",
                "-t",
                "4",
                &original_input.to_string_lossy(),
                &original_bwt.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert_eq!(original.status.code(), Some(0));
    }

    let rust = Command::new(rust_bin)
        .args([
            "genbwt",
            "-u",
            "2",
            "-t",
            "4",
            &l2b.to_string_lossy(),
            &rust_bwt.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert_eq!(rust.status.code(), Some(0));
    assert_eq!(
        std::fs::read(&rust_bwt).unwrap(),
        std::fs::read(&original_bwt).unwrap()
    );
}

#[test]
#[ignore = "requires .tmp/large-real/yeast fixtures and the external yeast FASTQ"]
fn cli_map_full_alignment_matches_original_on_yeast_10k_subset() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/.tmp/large-real/yeast/ref.orig");
    let reads_src = "/data/henriksson/github/claude/star/.tmp/yeast_conformance/SRR10143877.fastq";
    let reads = std::path::Path::new(manifest_dir).join(".tmp/large-real/yeast/reads_10k.fq");

    if !reads.exists() {
        let data = std::fs::read_to_string(reads_src).expect("read external yeast FASTQ");
        let subset = data.lines().take(40_000).collect::<Vec<_>>().join("\n") + "\n";
        std::fs::write(&reads, subset).expect("write yeast subset");
    }
    for extra in [Vec::<&str>::new(), vec!["-a"]] {
        let mut args = vec!["map"];
        args.extend(extra);
        args.extend([
            "-t",
            "1",
            "-K",
            "1m,1m",
            &index,
            reads.to_str().expect("utf8 path"),
        ]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "rust status for {args:?}");
        assert_eq!(
            original.status.code(),
            Some(0),
            "original status for {args:?}"
        );
        assert_eq!(rust.stdout, original.stdout, "stdout for {args:?}");
    }
}

/// Replace C's elapsed-time fields so that two runs' stderr can be compared.
fn normalize_diagnostics(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(|line| {
            if line.starts_with("[M::main] Real time:") {
                return "[M::main] Real time: X".to_string();
            }
            if let Some(rest) = line.strip_prefix("[M::main] CMD: ") {
                let args = rest.split_once(' ').map_or("", |(_, args)| args);
                return format!("[M::main] CMD: BIN {args}");
            }
            match (line.find("::"), line.find(']')) {
                (Some(_), Some(end)) if line[..end].contains('*') => {
                    let start = line[..end].rfind("::").unwrap();
                    format!("{}::T{}", &line[..start], &line[end..])
                }
                _ => line.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn cli_mem_verbosity_and_pair_statistics_match_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");

    for verbose in [None, Some("0"), Some("2"), Some("3")] {
        let mut args = vec!["mem", "-t2"];
        if let Some(level) = verbose {
            args.extend(["-v", level]);
        }
        args.extend([index.as_str(), read1.as_str(), read2.as_str()]);
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "status for {args:?}");
        assert_eq!(original.status.code(), Some(0), "status for {args:?}");
        let rust_stderr = normalize_diagnostics(&rust.stderr);
        assert_eq!(
            rust_stderr,
            normalize_diagnostics(&original.stderr),
            "stderr for {args:?}"
        );
        let quiet = matches!(verbose, Some("0") | Some("2"));
        assert_eq!(rust_stderr.is_empty(), quiet, "stderr for {args:?}");
        if !quiet {
            assert!(rust_stderr.contains("] mapped 302000 bp in 2000 sequences"));
            assert!(rust_stderr.contains("[M::mb_pestat::FR] (25, 50, 75) percentile:"));
        }
    }
}

#[test]
fn cli_mem_verbosity_zero_suppresses_read_group_errors() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");

    let loud = Command::new(rust_bin)
        .args(["mem", "-R", "bad", &index, &reads])
        .output()
        .unwrap();
    assert_eq!(loud.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&loud.stderr)
        .contains("[ERROR] the read group line is not started with @RG\n"));

    let quiet = Command::new(rust_bin)
        .args(["mem", "-v", "0", "-R", "bad", &index, &reads])
        .output()
        .unwrap();
    assert_eq!(quiet.status.code(), Some(1));
    assert!(quiet.stderr.is_empty(), "{:?}", String::from_utf8_lossy(&quiet.stderr));
}

#[test]
fn run_with_writers_collects_worker_diagnostics_in_order() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");
    let argv = ["minibwa-rs", "map", "-t4", &index, &read1, &read2]
        .map(String::from)
        .to_vec();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_with_writers(&argv, &mut stdout, &mut stderr).unwrap();
    assert_eq!(status, 0);
    let stderr = normalize_diagnostics(&stderr);
    let lines = stderr.lines().collect::<Vec<_>>();
    assert_eq!(lines.first(), Some(&"[M::main_map::T] index loaded"));
    let pestat = lines
        .iter()
        .position(|l| l.starts_with("[M::mb_pestat] # candidate unique pairs"))
        .expect("pair statistics in the supplied writer");
    let mapped = lines
        .iter()
        .position(|l| l.starts_with("[M::worker_pipeline::T] mapped "))
        .expect("batch progress in the supplied writer");
    let footer = lines
        .iter()
        .position(|l| l.starts_with("[M::main] Version: "))
        .expect("footer");
    assert!(pestat < mapped && mapped < footer, "{stderr}");
}

#[test]
fn run_with_writers_mem_verbosity_zero_writes_no_diagnostics() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let read1 = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let read2 = format!("{manifest_dir}/minibwa/test/chrM-read_2.fa.gz");
    let mut stderr = Vec::new();
    let quiet = ["minibwa-rs", "mem", "-v", "0", &index, &read1, &read2]
        .map(String::from)
        .to_vec();
    assert_eq!(run_with_writers(&quiet, &mut Vec::new(), &mut stderr).unwrap(), 0);
    assert!(stderr.is_empty(), "{}", String::from_utf8_lossy(&stderr));

    // A later run in the same process starts again from the default level.
    let default = ["minibwa-rs", "mem", &index, &read1]
        .map(String::from)
        .to_vec();
    assert_eq!(run_with_writers(&default, &mut Vec::new(), &mut stderr).unwrap(), 0);
    assert!(String::from_utf8_lossy(&stderr).contains("] index loaded\n"));
}

#[cfg(target_os = "linux")]
#[test]
fn cli_reports_failed_diagnostic_writes_without_panicking() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let index = format!("{manifest_dir}/minibwa/chrM-human");
    let reads = format!("{manifest_dir}/minibwa/test/chrM-read_1.fa.gz");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_minibwa-rs"))
        .args(["mem", &index, &reads])
        .stderr(full)
        .output()
        .unwrap();
    // The process cannot report on a full stderr, but it must exit with an
    // error status rather than abort from a panic (status 101).
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn cli_bench_printed_values_match_original_including_negative_values() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let mbw = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human.mbw");
    for kind in ["2a", "sa", "msa"] {
        let args = ["bench", "-p", "-n", "6000", "-b", kind, mbw];
        let rust = Command::new(rust_bin).args(args).output().unwrap();
        let original = Command::new(original_bin).args(args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "status for {kind}");
        assert_eq!(rust.stdout, original.stdout, "stdout for {kind}");
    }
    // The sampled suffix array includes the sentinel, which C prints as -1.
    let sa = Command::new(rust_bin)
        .args(["bench", "-p", "-n", "6000", "-b", "sa", mbw])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&sa.stdout).lines().any(|v| v == "-1"));
}

#[cfg(target_os = "linux")]
#[test]
fn cli_bench_reports_failed_value_writes() {
    let mbw = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human.mbw");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_minibwa-rs"))
        .args(["bench", "-p", "-n", "100000", mbw])
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("ERROR: "));
}

#[test]
fn cli_map_and_mem_missing_read_file_exit_1() {
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let missing = std::env::temp_dir()
        .join(format!("minibwa_rs_missing_reads_{}", std::process::id()))
        .join("reads.fq");
    let missing = missing.to_str().unwrap();
    // Upstream prints the error but exits 0 (UPSTREAM_BUGS.md B5).
    for cmd in ["map", "mem"] {
        assert_cli_error(
            &[cmd, index, missing],
            &format!("ERROR: failed to open file '{missing}'"),
        );
    }
}

fn chrm_seq() -> Vec<u8> {
    use std::io::Read;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/test/chrM-human.fa.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut text)
        .unwrap();
    text.lines()
        .filter(|l| !l.starts_with('>'))
        .flat_map(|l| l.trim().bytes())
        .collect()
}

fn run_map(args: &[&str], reads: &str) -> String {
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let dir = std::env::temp_dir().join(format!(
        "minibwa_rs_edge_{}_{}",
        std::process::id(),
        reads.len()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.fq", args.join("_").replace(['/', ','], "-")));
    std::fs::write(&path, reads).unwrap();
    let mut full = vec!["map"];
    full.extend_from_slice(args);
    full.extend([index, path.to_str().unwrap()]);
    let out = Command::new(env!("CARGO_BIN_EXE_minibwa-rs"))
        .args(&full)
        .output()
        .unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('@'))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn cli_map_md_ends_with_number_and_nm_counts_mismatch_with_zero_penalty() {
    let chrm = chrm_seq();
    let mut read = chrm[1000..1100].to_vec();
    read[99] = if read[99] == b'A' { b'C' } else { b'A' };
    let reads = format!(">endmm\n{}\n", String::from_utf8(read).unwrap());
    let base = chrm[1099] as char;
    // Upstream: `MD:Z:99C` (A7) and, with -B 0, `NM:i:0` (A8).
    for args in [vec!["-b", "MD"], vec!["-b", "MD", "-B", "0"]] {
        let sam = run_map(&args, &reads);
        let f = sam.split('\t').collect::<Vec<_>>();
        assert_eq!(&f[2..6], &["chrM", "1001", "60", "100M"], "{args:?}: {sam}");
        assert!(sam.contains("\tNM:i:1\t"), "{args:?}: {sam}");
        assert!(
            sam.ends_with(&format!("\tMD:Z:99{base}0")),
            "{args:?}: {sam}"
        );
    }
}

#[test]
fn cli_map_empty_read_prints_star_seq() {
    // Upstream prints an empty SEQ field (UPSTREAM_BUGS.md A9).
    assert_eq!(
        run_map(&[], "@e\n\n+\n\n"),
        "e\t4\t*\t0\t0\t*\t*\t0\t0\t*\t*"
    );
    assert_eq!(run_map(&[], ">e\n\n"), "e\t4\t*\t0\t0\t*\t*\t0\t0\t*\t*");
}

#[test]
fn cli_map_zero_insert_std_scores_like_std_one() {
    // Upstream gives NaN pair scores for std 0 (UPSTREAM_BUGS.md A5).
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa");
    let index = format!("{dir}/chrM-human");
    let r1 = format!("{dir}/test/chrM-read_1.fa.gz");
    let r2 = format!("{dir}/test/chrM-read_2.fa.gz");
    let run = |ins: &str| {
        let out = Command::new(rust_bin)
            .args(["map", "-I", ins, &index, &r1, &r2])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with("@PG"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let zero = run("400,0,1200,1");
    assert_eq!(zero, run("400,1,1200,1"));
    let proper = zero
        .iter()
        .filter(|l| !l.starts_with('@'))
        .filter(|l| l.split('\t').nth(1).unwrap().parse::<u32>().unwrap() & 2 != 0)
        .count();
    assert!(proper > 0);
}

#[cfg(unix)]
#[test]
fn cli_non_utf8_bytes_flow_through_like_original() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!("minibwa-rs-cli-non-utf8-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut x = 12345u32;
    let reference = (0..3000)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            b"ACGT"[(x >> 16) as usize & 3]
        })
        .collect::<Vec<_>>();
    let mut fasta = b">chr\xe9 comm\xff\n".to_vec();
    fasta.extend_from_slice(&reference);
    fasta.push(b'\n');
    let ref_path = dir.join("ref.fa");
    std::fs::write(&ref_path, &fasta).unwrap();
    let prefix = dir.join("ref");
    let status = Command::new(rust_bin)
        .arg("index")
        .arg(&ref_path)
        .arg(&prefix)
        .output()
        .unwrap()
        .status;
    assert!(status.success());

    // A 0xFF base and raw read names; the final lone CR is part of the sequence.
    let mut fwd = reference[500..600].to_vec();
    fwd[40] = 0xff;
    let mut reads = b"@r\xe9ad c\xff\n".to_vec();
    reads.extend_from_slice(&fwd);
    reads.extend_from_slice(b"\n+\n");
    reads.extend_from_slice(&[b'I'; 100]);
    reads.extend_from_slice(b"\n>tail\xfe\n");
    reads.extend_from_slice(&reference[1000..1080]);
    reads.extend_from_slice(b"\n\r");
    let reads_path = dir.join("reads.fx");
    std::fs::write(&reads_path, &reads).unwrap();
    let hdr_path = dir.join("hdr.txt");
    std::fs::write(&hdr_path, b"@CO\tc\xe9\r\r\n@CO\tlast\r").unwrap();

    for command in ["map", "mem"] {
        let args = vec![
            OsString::from(command),
            OsString::from("-R"),
            OsString::from_vec(b"@RG\\tID:g\xe9\\tSM:s".to_vec()),
            OsString::from("-H"),
            hdr_path.clone().into_os_string(),
            prefix.clone().into_os_string(),
            reads_path.clone().into_os_string(),
        ];
        let rust = Command::new(rust_bin).args(&args).output().unwrap();
        let original = Command::new(original_bin).args(&args).output().unwrap();
        assert_eq!(rust.status.code(), Some(0), "{command}");
        assert_eq!(rust.status.code(), original.status.code(), "{command}");
        // Upstream ends MD with a letter after a final mismatch (UPSTREAM_BUGS.md A7).
        assert_eq!(rust.stdout, fix_upstream_md(&original.stdout), "{command} stdout");
        let stdout = &rust.stdout;
        for needle in [
            &b"@SQ\tSN:chr\xe9\t"[..],
            b"@RG\tID:g\xe9\tSM:s\n",
            b"@CO\tc\xe9\r\n",
            b"r\xe9ad\t0\tchr\xe9\t",
            b"RG:Z:g\xe9",
            b"tail\xfe\t",
        ] {
            assert!(
                stdout.windows(needle.len()).any(|w| w == needle),
                "{command}: missing {:?}",
                String::from_utf8_lossy(needle)
            );
        }
        assert!(stdout
            .windows(101)
            .any(|w| w[..100] == fwd[..] && w[100] == b'\t'));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn cli_map_accepts_non_utf8_file_names() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = std::env::temp_dir().join(format!("minibwa-rs-cli-raw-path-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join(OsStr::from_bytes(b"reads\xe9.fa"));
    let out = dir.join(OsStr::from_bytes(b"out\xfe.sam"));
    match std::fs::write(
        &reads,
        b">r\nGATCACAGGTCTATCACCCTATTAACCACTCACGGGAGCTCTCCATGCAT\n",
    ) {
        Ok(()) => {}
        // macOS APFS refuses file names that are not valid UTF-8.
        Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {
            eprintln!("skipping: the file system rejects non-UTF-8 file names ({error})");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        Err(error) => panic!("write reads: {error}"),
    }
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let result = Command::new(rust_bin)
        .args([
            OsStr::new("map"),
            OsStr::new("-o"),
            out.as_os_str(),
            OsStr::new(index),
        ])
        .arg(&reads)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0));
    let sam = std::fs::read(&out).unwrap();
    let needle = b"\nr\t0\tchrM\t1\t";
    assert!(sam.windows(needle.len()).any(|w| w == needle));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn cli_index_and_debug_commands_take_non_utf8_arguments() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let missing = OsStr::from_bytes(b"/nonexistent-minibwa-rs-dir/in\xff");
    let raw_name = &b"'/nonexistent-minibwa-rs-dir/in\xff'"[..];
    let cases: [(&[&str], &[u8]); 8] = [
        (&["index"], b"[E::main_index] could not read input "),
        (&["fa2bit"], b"[E::main_fa2bit] could not read input "),
        (&["genbwt"], b"[E::main_genbwt] could not read input "),
        (&["gensa"], b"[E::main_gensa] could not read input "),
        (&["gensa", "-r"], b"[E::main_gensa] could not read input "),
        (&["raw2bwt"], b"[E::main_raw2bwt] could not read input "),
        (&["getref"], b"[ERROR] failed to load the long-2bit reference "),
        (&["bench"], b"[ERROR] failed to load BWT "),
    ];
    for (command, prefix) in cases {
        let result = Command::new(rust_bin)
            .args(command)
            .arg(missing)
            .arg("out")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{command:?}");
        let mut expected = prefix.to_vec();
        expected.extend_from_slice(raw_name);
        assert!(
            result.stderr.starts_with(&expected),
            "{command:?}: {:?}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let result = Command::new(rust_bin)
        .arg("genraw")
        .arg(missing)
        .arg("out")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&result.stderr).contains("not valid UTF-8"));

    let result = Command::new(rust_bin)
        .args([OsStr::new("bench"), OsStr::new("-b")])
        .arg(OsStr::from_bytes(b"x\xfe"))
        .arg("in.mbw")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(result.stderr, b"[ERROR] unknown benchmark type 'x\xfe'\n");
}

#[cfg(unix)]
#[test]
fn cli_index_commands_accept_non_utf8_file_names() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let dir = std::env::temp_dir().join(format!("minibwa-rs-cli-raw-index-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join(OsStr::from_bytes(b"ref\xe9.fa"));
    let mut x = 777u32;
    let mut contents = b">ctg\n".to_vec();
    contents.extend((0..2000).map(|_| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        b"ACGT"[(x >> 16) as usize & 3]
    }));
    contents.push(b'\n');
    match std::fs::write(&fasta, &contents) {
        Ok(()) => {}
        // macOS APFS refuses file names that are not valid UTF-8.
        Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {
            eprintln!("skipping: the file system rejects non-UTF-8 file names ({error})");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        Err(error) => panic!("write FASTA: {error}"),
    }
    let path = |name: &[u8]| dir.join(OsStr::from_bytes(name));
    let run = |args: &[&OsStr]| {
        let result = Command::new(rust_bin).args(args).output().unwrap();
        assert_eq!(
            result.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let prefix = path(b"idx\xfe");
    run(&[OsStr::new("index"), fasta.as_os_str(), prefix.as_os_str()]);
    let l2b = path(b"idx\xfe.l2b");
    let mbw = path(b"idx\xfe.mbw");
    assert!(mbw.exists());
    let fasta_out = run(&[OsStr::new("getref"), l2b.as_os_str()]);
    assert_eq!(fasta_out, contents);
    run(&[OsStr::new("bench"), OsStr::new("-n"), OsStr::new("10"), mbw.as_os_str()]);

    let pac = path(b"ref\xfd.pac");
    let raw = path(b"ref\xfd.raw");
    let recoded = path(b"ref\xfd.bwt");
    let sampled = path(b"ref\xfd.sa.bwt");
    let genbwt = path(b"gen\xfc.mbw");
    run(&[OsStr::new("fa2bit"), OsStr::new("-p"), fasta.as_os_str(), pac.as_os_str()]);
    run(&[OsStr::new("genraw"), pac.as_os_str(), raw.as_os_str()]);
    run(&[OsStr::new("raw2bwt"), raw.as_os_str(), recoded.as_os_str()]);
    run(&[OsStr::new("gensa"), OsStr::new("-r"), raw.as_os_str(), sampled.as_os_str()]);
    run(&[OsStr::new("genbwt"), l2b.as_os_str(), genbwt.as_os_str()]);
    for output in [&recoded, &sampled, &genbwt] {
        assert!(output.exists());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_index_keeps_final_lone_cr_reference_line_like_original() {
    let rust_bin = env!("CARGO_BIN_EXE_minibwa-rs");
    let original_bin = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/minibwa");
    let dir = std::env::temp_dir().join(format!("minibwa-rs-cli-lone-cr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fasta = dir.join("ref.fa");
    let mut x = 4242u32;
    let mut contents = b">c1 x\n".to_vec();
    contents.extend((0..300).map(|_| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        b"ACGT"[(x >> 16) as usize & 3]
    }));
    // kseq keeps a lone CR that is the last byte of the file as a base.
    contents.extend_from_slice(b"\n\r");
    std::fs::write(&fasta, &contents).unwrap();
    for (bin, prefix) in [(rust_bin, "rust"), (original_bin, "original")] {
        let result = Command::new(bin)
            .arg("index")
            .arg(&fasta)
            .arg(dir.join(prefix))
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(0), "{prefix}");
    }
    let rust_mbw = std::fs::read(dir.join("rust.mbw")).unwrap();
    let original_mbw = std::fs::read(dir.join("original.mbw")).unwrap();
    assert_eq!(rust_mbw, original_mbw);
    // The .l2b files differ only because upstream drops an ambiguous or
    // soft-masked run at the end of a contig (UPSTREAM_BUGS.md A2): the
    // contig length still counts the CR.
    let rust_l2b = minibwa_rs::l2bit::l2b_load(dir.join("rust.l2b")).unwrap();
    let original_l2b = minibwa_rs::l2bit::l2b_load(dir.join("original.l2b")).unwrap();
    assert_eq!(rust_l2b.tot_len, 301);
    assert_eq!(rust_l2b.tot_len, original_l2b.tot_len);
    assert_eq!(rust_l2b.pac[..], original_l2b.pac[..]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_degenerate_two_piece_gap_scores_like_single_affine() {
    // With -O 12,23 -E 1,2 the second gap piece is never cheaper, so scores must
    // equal -O 12 -E 1. Upstream's extd2 reports AS:i:241 here (UPSTREAM_BUGS D7).
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    if !std::path::Path::new(&format!("{index}.mbw")).exists() {
        eprintln!("skipping: {index}.mbw not found");
        return;
    }
    let dir = std::env::temp_dir().join(format!("minibwa-rs-degenerate-gap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reads = dir.join("r.fa");
    std::fs::write(
        &reads,
        b">r2\nAGTTTGAAGTCCTTGAGAGAGGATTATGATGCGACTGTGAGTGCGTTCGTAGTTTGAGTTTGCTAGGCAGAATAGTGCTTAATGAGGATGTAAGCCCGTGGTATGAGAATGACTGCGCCGGTGAAGCCTTCAGGGGGTTTGGATGAGAAT\n",
    )
    .unwrap();
    let run = |gap: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_minibwa-rs"))
            .arg("map")
            .args(gap)
            .arg(index)
            .arg(&reads)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let sam = String::from_utf8(out.stdout).unwrap();
        let line = sam.lines().find(|l| !l.starts_with('@')).unwrap().to_string();
        let f: Vec<&str> = line.split('\t').collect();
        let as_tag = f.iter().find(|t| t.starts_with("AS:i:")).unwrap().to_string();
        (f[5].to_string(), as_tag)
    };
    let single = run(&["-O", "12", "-E", "1"]);
    assert_eq!(single, ("22M1I26M5D21M4I76M".to_string(), "AS:i:244".to_string()));
    assert_eq!(run(&["-O", "12,23", "-E", "1,2"]), single);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_map_rejects_unreadable_header_file() {
    // Upstream ignores a missing -H file and exits 0 (UPSTREAM_BUGS B15).
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/minibwa/chrM-human");
    let reads = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/minibwa/test/chrM-read_1.fa.gz"
    );
    assert_cli_error(
        &["map", "-H", "/nonexistent/minibwa-rs-hdr.sam", index, reads],
        "failed to read header file",
    );
}
