use crate::ksw2_ll_sse::{ksw_ll_i16_core, ksw_ll_qinit, ksw_ll_u8_core, ksw_llrst_t};

const MAT: [i8; 25] = [
    2, -4, -4, -4, -1, -4, 2, -4, -4, -1, -4, -4, 2, -4, -1, -4, -4, -4, 2, -1, -1, -1, -1, -1, -1,
];
const ALT_MAT: [i8; 25] = [
    3, -2, -2, -2, -2, -2, 3, -2, -2, -2, -2, -2, 3, -2, -2, -2, -2, -2, 3, -2, -2, -2, -2, -2, -2,
];
const PEAK_MAT: [i8; 25] = [
    7, -3, -3, -3, -2, -3, 7, -3, -3, -2, -3, -3, 7, -3, -2, -3, -3, -3, 7, -2, -2, -2, -2, -2, -2,
];

#[test]
#[ignore = "strict original-C ksw ll verifier; requires a C compiler and the original C sources in ./minibwa"]
fn ksw_ll_original_c_conformance_harness() {
    let Some(stdout) = crate::ksw_original_c_conformance::run_original_c_harness(
        "ksw_ll",
        &["tools/ksw_ll_conformance.c", "minibwa/ksw2_ll_sse.c"],
        &["-msse2"],
        false,
    ) else {
        return;
    };
    let mut total = 0usize;
    let mut mismatches = Vec::new();
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        total += 1;
        let parts = line.split_whitespace().collect::<Vec<_>>();
        assert_eq!(parts.len(), 15, "bad harness line: {line}");
        let mat_id = parts[1].parse::<i32>().expect("mat_id");
        let size = parts[2].parse::<i32>().expect("size");
        let qlen = parts[3].parse::<i32>().expect("qlen");
        let tlen = parts[4].parse::<i32>().expect("tlen");
        let gapo = parts[5].parse::<i32>().expect("gapo");
        let gape = parts[6].parse::<i32>().expect("gape");
        let xtra = parts[7].parse::<i32>().expect("xtra");
        let query = parts[8]
            .bytes()
            .map(|b| {
                assert!((b'0'..=b'4').contains(&b), "bad sequence digit in {line}");
                b - b'0'
            })
            .collect::<Vec<_>>();
        let target = parts[9]
            .bytes()
            .map(|b| {
                assert!((b'0'..=b'4').contains(&b), "bad sequence digit in {line}");
                b - b'0'
            })
            .collect::<Vec<_>>();
        let expected = ksw_llrst_t {
            score: parts[10].parse().expect("score"),
            te: parts[11].parse().expect("te"),
            qe: parts[12].parse().expect("qe"),
            score2: parts[13].parse().expect("score2"),
            te2: parts[14].parse().expect("te2"),
        };
        let mat = match mat_id {
            0 => &MAT,
            1 => &ALT_MAT,
            2 => &PEAK_MAT,
            _ => panic!("unknown ksw ll conformance matrix in {line}"),
        };
        let q = ksw_ll_qinit((), size, qlen, &query, 5, mat);
        let actual = if size == 1 {
            ksw_ll_u8_core(&q, tlen, &target, gapo, gape, xtra)
        } else {
            ksw_ll_i16_core(&q, tlen, &target, gapo, gape, xtra)
        };
        if actual != expected {
            mismatches.push(format!(
                "case line: {}\nexpected: {:?}\nactual:   {:?}",
                line, expected, actual
            ));
        }
    }
    assert!(
        total >= 450,
        "original ksw ll harness produced only {total} cases"
    );
    assert!(
        mismatches.is_empty(),
        "{} / {total} original ksw ll cases mismatched\n{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
