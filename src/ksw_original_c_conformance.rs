use std::process::Command;

use crate::ksw2::ksw_extz_t;
use crate::ksw2_extd2_sse::ksw_extd2_sse;
use crate::ksw2_extz2_sse::ksw_extz2_sse;

const MAT: [i8; 25] = [
    2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1, -1, -1,
];
const ALT_MAT: [i8; 25] = [
    3, -2, -2, -2, -2, -2, 3, -2, -2, -2, -2, -2, 3, -2, -2, -2, -2, -2, 3, -2, -2, -2, -2, -2, -2,
];
const PEAK_MAT: [i8; 25] = [
    7, -3, -3, -3, -2, -3, 7, -3, -3, -2, -3, -3, 7, -3, -2, -3, -3, -3, 7, -2, -2, -2, -2, -2, -2,
];
#[derive(Clone, Debug, PartialEq, Eq)]
struct Observed {
    max: u32,
    zdropped: u32,
    max_q: i32,
    max_t: i32,
    mqe: i32,
    mqe_t: i32,
    mte: i32,
    mte_q: i32,
    score: i32,
    m_cigar: i32,
    n_cigar: i32,
    reach_end: i32,
    cigar: Vec<u32>,
}

/// Compiles an original-C harness against the upstream sources in
/// `minibwa/` and returns its standard output, or `None` (with a message)
/// when the sources or a C compiler are missing, or the target has neither
/// SSE nor NEON. On x86 `x86_flags` select the SSE level; on aarch64 the
/// upstream `s2n-lite.h` NEON path is used. The Rust side is compared through
/// whichever kernel path this build compiles.
///
/// With `patch_a4`, `ksw2_extd2_sse.c` is compiled from a copy that
/// recomputes `qe` after the gap-pair swap (UPSTREAM_BUGS A4), matching the
/// Rust kernel.
pub(crate) fn run_original_c_harness(
    name: &str,
    sources: &[&str],
    x86_flags: &[&str],
    patch_a4: bool,
) -> Option<String> {
    let arch_flags: &[&str] = if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
        x86_flags
    } else if cfg!(target_arch = "aarch64") {
        &[]
    } else {
        eprintln!("skipping original-C {name} harness: no SSE or NEON on this target");
        return None;
    };
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let upstream = manifest.join("minibwa");
    for src in sources.iter().chain(&["minibwa/ksw2.h"]) {
        if !manifest.join(src).is_file() {
            eprintln!(
                "skipping original-C {name} harness: {} not found (link the upstream minibwa tree at ./minibwa)",
                manifest.join(src).display()
            );
            return None;
        }
    }
    let work = std::env::temp_dir().join(format!(
        "minibwa_{name}_conformance_{}_{}",
        std::process::id(),
        option_env!("CARGO_PKG_VERSION").unwrap_or("dev")
    ));
    std::fs::create_dir_all(&work).expect("create harness work directory");
    let mut args: Vec<std::ffi::OsString> = ["-std=c99", "-O2"]
        .iter()
        .chain(arch_flags)
        .map(Into::into)
        .collect();
    args.push("-I".into());
    args.push(upstream.clone().into());
    for src in sources {
        if patch_a4 && src.ends_with("ksw2_extd2_sse.c") {
            let orig = std::fs::read_to_string(manifest.join(src)).expect("read ksw2_extd2_sse.c");
            let swap = "e2 = t; // make sure q+e no larger than q2+e2";
            assert_eq!(
                orig.matches(swap).count(),
                1,
                "cannot locate the gap-pair swap in {src} to apply the A4 fix"
            );
            let patched = work.join("ksw2_extd2_sse_a4.c");
            std::fs::write(&patched, orig.replace(swap, "e2 = t; qe = q + e;"))
                .expect("write patched ksw2_extd2_sse.c");
            args.push(patched.into());
        } else {
            args.push(manifest.join(src).into());
        }
    }
    let exe = work.join("harness");
    args.push("-o".into());
    args.push(exe.clone().into());
    let cc = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    let output = match Command::new(&cc)
        .current_dir(&manifest)
        .args(&args)
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            eprintln!("skipping original-C {name} harness: cannot run {cc:?}: {err}");
            return None;
        }
    };
    assert!(
        output.status.success(),
        "C compiler failed for original {name} harness\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|err| panic!("failed to run original {name} harness: {err}"));
    let _ = std::fs::remove_dir_all(&work);
    assert!(
        output.status.success(),
        "original {name} harness failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8(output.stdout).expect("harness output is not UTF-8"))
}

#[test]
#[ignore = "strict original-C ksw verifier; requires a C compiler and the original C sources in ./minibwa"]
fn ksw_original_c_conformance_harness() {
    let Some(stdout) = run_original_c_harness(
        "ksw",
        &[
            "tools/ksw_conformance.c",
            "minibwa/ksw2_extz2_sse.c",
            "minibwa/ksw2_extd2_sse.c",
        ],
        &["-msse4.1"],
        true,
    ) else {
        return;
    };
    let mut total = 0usize;
    let mut mismatches = Vec::new();
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        total += 1;
        let parts = line.split_whitespace().collect::<Vec<_>>();
        assert!(parts.len() >= 27, "short harness line: {line}");
        let n_cigar = parts[25].parse::<i32>().expect("n_cigar");
        assert!(
            parts.len() == 27 + n_cigar.max(0) as usize,
            "bad cigar field count in harness line: {line}"
        );
        let mat_id = parts[2].parse::<i32>().expect("mat_id");
        let qlen = parts[3].parse::<i32>().expect("qlen");
        let tlen = parts[4].parse::<i32>().expect("tlen");
        let q = parts[5].parse::<i8>().expect("q");
        let e = parts[6].parse::<i8>().expect("e");
        let q2 = parts[7].parse::<i8>().expect("q2");
        let e2 = parts[8].parse::<i8>().expect("e2");
        let w = parts[9].parse::<i32>().expect("w");
        let zdrop = parts[10].parse::<i32>().expect("zdrop");
        let end_bonus = parts[11].parse::<i32>().expect("end_bonus");
        let flag = parts[12].parse::<i32>().expect("flag");
        let query = parts[13]
            .bytes()
            .map(|b| {
                assert!((b'0'..=b'4').contains(&b), "bad sequence digit in {line}");
                b - b'0'
            })
            .collect::<Vec<_>>();
        let target = parts[14]
            .bytes()
            .map(|b| {
                assert!((b'0'..=b'4').contains(&b), "bad sequence digit in {line}");
                b - b'0'
            })
            .collect::<Vec<_>>();
        let expected = Observed {
            max: parts[15].parse().expect("max"),
            zdropped: parts[16].parse().expect("zdropped"),
            max_q: parts[17].parse().expect("max_q"),
            max_t: parts[18].parse().expect("max_t"),
            mqe: parts[19].parse().expect("mqe"),
            mqe_t: parts[20].parse().expect("mqe_t"),
            mte: parts[21].parse().expect("mte"),
            mte_q: parts[22].parse().expect("mte_q"),
            score: parts[23].parse().expect("score"),
            m_cigar: parts[24].parse().expect("m_cigar"),
            n_cigar,
            reach_end: parts[26].parse().expect("reach_end"),
            cigar: parts[27..]
                .iter()
                .map(|s| s.parse().expect("cigar"))
                .collect(),
        };
        let mut ez = ksw_extz_t::default();
        let mat = match mat_id {
            0 => &MAT,
            1 => &ALT_MAT,
            2 => &PEAK_MAT,
            _ => panic!("unknown ksw conformance matrix in {line}"),
        };
        match parts[0] {
            "z" => ksw_extz2_sse(
                (),
                qlen,
                &query,
                tlen,
                &target,
                5,
                mat,
                q,
                e,
                w,
                zdrop,
                end_bonus,
                flag,
                &mut ez,
            ),
            "d" => ksw_extd2_sse(
                (),
                qlen,
                &query,
                tlen,
                &target,
                5,
                mat,
                q,
                e,
                q2,
                e2,
                w,
                zdrop,
                end_bonus,
                flag,
                &mut ez,
            ),
            _ => panic!("unknown ksw conformance kind in {line}"),
        }
        let actual = Observed {
            max: ez.max,
            zdropped: ez.zdropped,
            max_q: ez.max_q,
            max_t: ez.max_t,
            mqe: ez.mqe,
            mqe_t: ez.mqe_t,
            mte: ez.mte,
            mte_q: ez.mte_q,
            score: ez.score,
            m_cigar: ez.m_cigar,
            n_cigar: ez.n_cigar,
            reach_end: ez.reach_end,
            cigar: ez.cigar[..ez.n_cigar.max(0) as usize].to_vec(),
        };
        if actual != expected {
            mismatches.push(format!(
                "case line: {}\nexpected: {:?}\nactual:   {:?}",
                line, expected, actual
            ));
        }
    }
    assert!(
        !stdout.trim().is_empty(),
        "original ksw harness produced no cases"
    );
    assert!(
        total >= 1534 + 800,
        "original ksw harness produced only {total} cases"
    );
    assert!(
        mismatches.is_empty(),
        "{} / {total} original ksw cases mismatched\n{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
