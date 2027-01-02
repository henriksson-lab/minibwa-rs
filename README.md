# minibwa-rs

This is a Rust translation of minibwa at [upstream commit `18bd00aaa868`](https://github.com/lh3/minibwa/commit/18bd00aaa868529c9dc5357a59d767d17d5da44a) (0.7-r429).

* 2027-01-01: Uses libsais-rs 0.4.0. Earlier versions could return a wrong suffix array or corrupt memory when building an index with several threads, and panicked on some very short references. Consider rebuilding indexes made with `-t` above 1 (the default is 4).
* 2026-12-29: 0.5.0: SIMD is picked at run time on x86 (SSE4.1 for ksw2, popcnt for SA lookup), so one binary runs on any x86-64 CPU and uses SSE4.1 where present, as C's default `-msse4.2` build does. SIMD helpers (`s2n_lite` and the ksw_ll vector helpers) are no longer public API.
* 2026-12-27: Audit rounds fixed bugs, UB and panics on malformed input, including bugs inherited from upstream (now documented in `UPSTREAM_BUGS.md`; choices to revisit are in `DECISIONS.md`). Output can therefore differ slightly from C. On arm64, native NEON SIMD and prefetch make mapping as fast as C (it was 3-4x slower). The low-memory index build reuses its buffers and has a lower peak memory than C.
* 2026-12-26: 0.4.0: read names and sequences, reference names, and command-line arguments are raw bytes, so non-UTF-8 input flows through as in C. API change: `mb_bseq1_t::name`/`seq` are `Box<[u8]>`, `l2b_ctg_t::name`/`comm` are `Vec<u8>`/`Option<Vec<u8>>`, and the mapping functions take byte slices for queries and names; command functions such as `main_map`, `main_index` and `mb_map_file` take byte arguments and return `Vec<u8>` output.
* 2026-12-15: Updated the Rust crate to 0.3.0 and ported upstream through r429.
* 2026-08-04: Updated to latest minibwa, 0.6
* 2026-08-01: CI added; fix for dependency

## This is an LLM-mediated faithful translation, not the original code

* You can [see how we approach translations here](https://github.com/henriksson-lab/rustification)
* In short, we mostly agree with [this manifesto](https://rewrites.bio/)
* **Check the original GitHub pages for information about the package**. This README is kept sparse on purpose. It is not meant to be the primary source of information.
* Translations are not endorsed by the original authors unless otherwise noted. **Do not send bug
  reports to the original developers**. Use the Rust translation GitHub issues page instead.
* If this is scientific code and you use it for your research:
  * Please cite the original authors
  * Behavior is not guaranteed to be the same as the original version. Be sure to specify the git commit hash of the Rust translation
  * If you like our translations, feel free to also cite [our preprint](https://doi.org/10.48550/arXiv.2608.13029)

## Benchmark snapshot

This is a development benchmark used to check translation parity, not a general
performance claim. It maps realistic human read fixtures from Zenodo record
20097931 against whole-genome GRCh38 (UCSC hg38) normal low-memory indexes,
with PAF output enabled. Both binaries are release builds using mimalloc.

### 2026-12-27: arm64 (Apple silicon), C commit 18bd00a (r429)

Machine: macOS on arm64, 18 cores, 64 GB RAM; 16 threads; timings from macOS
`/usr/bin/time -l`. The C binary was built from upstream commit
`18bd00aaa868` with `-O3` and mimalloc; each implementation built its own
index.

```sh
python3 tools/download_zenodo_record.py --record 20097931 -o .tmp/zenodo-20097931
mkdir -p .tmp/large-real/human_grch38
curl -L https://hgdownload.soe.ucsc.edu/goldenPath/hg38/bigZips/hg38.fa.gz \
  -o .tmp/large-real/human_grch38/ref.fa.gz
python3 tools/benchmark_zenodo_20097931.py \
  --data-dir .tmp/zenodo-20097931 \
  --out-dir .tmp/bench-t16 \
  --threads 16 \
  --c-bin minibwa/minibwa \
  --rust-bin target/release/minibwa-rs \
  --skip-build \
  --allocator mimalloc \
  --datasets wgs hic hifi ont
```

| Step | C wall | Rust wall | Rust/C wall | C user | Rust user | C system | Rust system | C footprint | Rust footprint | Rust/C footprint | Parity |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Index (`index -l`) | 2486.9 s | 2274.7 s | 0.91x | 2460.3 s | 2256.7 s | 9.3 s | 16.3 s | 8,878,121 KB | 7,061,000 KB | 0.80x | `.mbw` identical, `.l2b` differs (intended) |
| WGS paired-end 1M | 6.97 s | 7.31 s | 1.05x | 92.7 s | 95.9 s | 1.6 s | 1.1 s | 8,779,431 KB | 8,338,390 KB | 0.95x | 22 of 2.01M lines differ |
| Hi-C paired-end 1M | 9.08 s | 9.27 s | 1.02x | 125.6 s | 127.0 s | 2.1 s | 1.3 s | 9,132,791 KB | 8,458,198 KB | 0.93x | 12 of 2.38M lines differ |
| HiFi 10k | 5.75 s | 6.08 s | 1.06x | 70.4 s | 69.4 s | 1.4 s | 1.3 s | 9,813,895 KB | 9,598,327 KB | 0.98x | 16 of 11k lines differ |
| ONT 10k | 7.28 s | 8.11 s | 1.11x | 97.2 s | 96.0 s | 1.6 s | 1.5 s | 9,746,887 KB | 9,792,151 KB | 1.00x | 18 of 14k lines differ |

Output is no longer expected to be byte-identical, because this translation
fixes upstream bugs instead of replicating them (see `UPSTREAM_BUGS.md`,
`DEVIATIONS.md` and `DECISIONS.md`). For example, a trailing `N` run in the reference is stored as
`N` in the `.l2b`, so that file differs from C's, and alignments over it can
differ. The benchmark tool therefore exits with status 2.

Memory is the macOS peak memory footprint (`/usr/bin/time -l`), the memory
the process actually holds. Peak RSS is misleading here: with mimalloc it also
counts freed pages that macOS has not yet reclaimed.

Earlier runs on this machine were much slower. Before commit `d240117`,
`src/s2n_lite.rs` had native SIMD only for x86, so on arm64 the ksw2 kernels ran
as scalar per-lane loops and `_mm_prefetch` was a no-op. Rust then used 3-4x the
CPU time of C for mapping. Commit `1b9f311` removed the remaining scalar lane
work in the extd2/extz2 kernels, and commits `a05b566` and `0619824` reuse the
low-memory index builder's buffers and return freed memory to the OS before the
suffix-array step. The benchmark tool wraps commands in `caffeinate` on macOS,
because idle sleep counts as wall time but not CPU time.

### 2026-08-03: Linux, C commit ebc59ea (historical)

This earlier run used minibwa C commit
`ebc59eaff045898c6a9daed4689302547d1326cb` and an earlier version of this
translation, on a different Linux machine. Timings were captured with
`/usr/bin/time -v`, and prebuilt normal low-memory indexes were reused with
`--skip-index`.

20 mapping threads:

```sh
TMPDIR=/path/to/tmp \
python3 tools/benchmark_zenodo_20097931.py \
  --data-dir .tmp/zenodo-20097931 \
  --out-dir /path/to/tmp/zenodo-20097931-bench-mimalloc-t20-v06-rerun-20260803 \
  --index-root /path/to/tmp/zenodo-20097931-bench-mimalloc-t20-readme-20260603-v2 \
  --threads 20 \
  --allocator mimalloc \
  --datasets wgs hic hifi ont \
  --skip-build \
  --skip-index
```

| Dataset | C wall | Rust wall | Rust/C wall | C user | Rust user | C system | Rust system | C RSS | Rust RSS | Rust/C RSS | Parity |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| WGS paired-end 1M | 78.28 s | 76.79 s | 0.98x | 251.39 s | 260.85 s | 81.12 s | 63.33 s | 8,585,968 KB | 7,990,488 KB | 0.93x | identical |
| Hi-C paired-end 1M | 78.22 s | 81.48 s | 1.04x | 339.97 s | 389.73 s | 92.50 s | 70.26 s | 8,762,400 KB | 8,065,708 KB | 0.92x | identical |
| HiFi 10k | 69.36 s | 32.75 s | 0.47x | 175.73 s | 185.13 s | 75.77 s | 60.41 s | 9,837,232 KB | 9,788,960 KB | 1.00x | identical |
| ONT 10k | 34.33 s | 34.32 s | 1.00x | 236.96 s | 252.71 s | 60.45 s | 61.67 s | 9,882,088 KB | 9,857,184 KB | 1.00x | identical |

30 mapping threads:

```sh
TMPDIR=/path/to/tmp \
python3 tools/benchmark_zenodo_20097931.py \
  --data-dir .tmp/zenodo-20097931 \
  --out-dir /path/to/tmp/zenodo-20097931-bench-mimalloc-t30-v06-rerun-20260803 \
  --index-root /path/to/tmp/zenodo-20097931-bench-mimalloc-t30-readme-20260603-v2 \
  --threads 30 \
  --allocator mimalloc \
  --datasets wgs hic hifi ont \
  --skip-build \
  --skip-index
```

| Dataset | C wall | Rust wall | Rust/C wall | C user | Rust user | C system | Rust system | C RSS | Rust RSS | Rust/C RSS | Parity |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| WGS paired-end 1M | 77.08 s | 97.02 s | 1.26x | 328.40 s | 344.34 s | 97.47 s | 49.99 s | 8,379,520 KB | 8,128,196 KB | 0.97x | identical |
| Hi-C paired-end 1M | 61.95 s | 23.02 s | 0.37x | 436.77 s | 450.41 s | 40.34 s | 20.03 s | 8,899,852 KB | 8,226,296 KB | 0.92x | identical |
| HiFi 10k | 32.92 s | 49.53 s | 1.50x | 200.14 s | 219.10 s | 41.51 s | 39.52 s | 11,109,572 KB | 11,027,808 KB | 0.99x | identical |
| ONT 10k | 29.82 s | 33.37 s | 1.12x | 282.61 s | 326.95 s | 37.13 s | 20.52 s | 11,502,552 KB | 11,011,244 KB | 0.96x | identical |

For every listed dataset, the C and Rust PAF outputs were byte-identical. Across
these 2026-08-03 mapping rows, the arithmetic mean Rust/C wall-time ratio is
0.97x, the arithmetic mean original/Rust wall-time speedup is 1.27x, and the
mean Rust/C peak-RSS ratio is 0.96x.


## Cargo Features

`minibwa-rs` is a library crate by default. The command-line binary is optional
and is disabled unless the `bin` feature is requested.

```toml
[dependencies]
minibwa-rs = { git = "https://github.com/henriksson-lab/minibwa-rs" }
```

To build or install the CLI binary with mimalloc, enable the `bin` feature:

```sh
cargo build --release --features bin
cargo install --git https://github.com/henriksson-lab/minibwa-rs --features bin
```

`bin` is a convenience feature that bundles `cli` and `mimalloc` (see below).
The `cli` feature on its own exposes `minibwa_rs::cli` for library users that
want to embed the command dispatcher. It also builds the command-line binary
with the system allocator.

The packaged CLI binary uses `mimalloc` as its global allocator, supplied via
the `bin` feature. This is intentional: minibwa's mapping path performs many
short-lived allocations, and the original C benchmark builds also use mimalloc.
The `#[global_allocator]` only applies to the binary crate, never to library
consumers. High-throughput applications embedding the library should strongly
consider enabling mimalloc in their own binary:

```rust
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
```

with:

```toml
mimalloc = { version = "0.1.50", default-features = false }
```

The translated Rust KSW2 alignment path is always used; the crate does not link
the original C KSW2 kernels.

`validateinput` is off by default. Enable it when you want extra FASTQ
record checks and scans of packed-index contents. The default build still
reports I/O errors and rejects incomplete index files.

```sh
cargo test --features bin,validateinput
```

### SIMD and supported architectures

The KSW2 alignment kernels use native SSE2/SSE4.1 paths on `x86_64` and NEON on
arm64. Other architectures use the scalar SIMD emulation in `src/s2n_lite.rs`. The library builds for `aarch64-unknown-linux-gnu`.
Output was compared with upstream C on `x86_64` and on arm64 (see the benchmarks above).

For local development from this repository:

```sh
cargo run --release --features bin -- map -f -t 4 ref_prefix reads.fq > out.paf
```

## Library Examples

The most stable library entry points are currently close to the translated C
surface. For CLI-compatible behavior from Rust code, call the subcommand
functions directly and provide the argument vector that would normally follow
the executable name.

```rust
use std::io::BufWriter;

fn main() {
    let mut out = BufWriter::new(Vec::new());
    let args = vec![
        "map".to_string(),
        "-t".to_string(),
        "4".to_string(),
        "ref_prefix".to_string(),
        "reads.fq".to_string(),
    ];

    let (status, message) = minibwa_rs::map_main::main_map_write(&args, &mut out);
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&message));

    let paf = String::from_utf8(out.into_inner().unwrap()).unwrap();
    println!("{paf}");
}
```

Call indexing the same way when you want command-compatible indexing from a
library context:

```rust
fn main() {
    let args = vec![
        "index".to_string(),
        "-t".to_string(),
        "4".to_string(),
        "reference.fa".to_string(),
        "ref_prefix".to_string(),
    ];

    let (status, message) = minibwa_rs::index::main_index(&args);
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&message));
}
```

If you specifically want the CLI dispatcher from a library, enable the `cli`
feature and pass an argv vector including the executable name:

```toml
[dependencies]
minibwa-rs = { git = "https://github.com/henriksson-lab/minibwa-rs", features = ["cli"] }
```

```rust
fn main() {
    let argv = vec![
        "minibwa-rs".to_string(),
        "version".to_string(),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let status = minibwa_rs::cli::run_with_writers(&argv, &mut stdout, &mut stderr)
        .expect("failed to run minibwa CLI dispatcher");
    assert_eq!(status, 0);
}
```

For long-running applications, load the index once and pass your own Rayon pool
down to mapping. This avoids rebuilding a thread pool for every call and lets
the embedding application own scheduling.

If the application already decodes reads, pass owned batches to
`map_main::try_mb_map_batches_write`. It uses the same mapping, pairing, and
output pipeline as the CLI. Keep mates adjacent in each batch and return an
empty batch at EOF. Enable prefetch for finite inputs to overlap decoding,
alignment, and output.

As in C, sequence data is handled as raw bytes rather than text. The read name
and sequence in `bseq::mb_bseq1_t` (`name`, `seq`) are `Box<[u8]>`. Reference
names and comments in `l2bit::l2b_ctg_t` are `Vec<u8>`. `map_algo::mb_map` and
`mb_map_batch` take queries and names as `&[u8]`. The command functions
(`map_main::main_map`, `main_mem`, `index::main_index`, `fastmap::main_fastmap`,
`main::main_getref`, `main::main_bench`, ...) and `map_main::mb_map_file`
accept arguments as `String`, `&str` or `Vec<u8>` and return their output and
messages as `Vec<u8>`, so names that are not valid UTF-8 are kept unchanged.

```rust
use minibwa_rs::{map_algo::mb_idx_load, map_main::try_mb_map_file_write, options};
use rayon::ThreadPoolBuilder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut opt = options::mb_opt_t::default();
    options::mb_opt_init(&mut opt);
    opt.n_thread = 4;

    let idx = mb_idx_load("ref_prefix", 0)
        .ok_or_else(|| std::io::Error::other("failed to load index"))?;
    let pool = ThreadPoolBuilder::new()
        .num_threads(opt.n_thread as usize)
        .build()?;

    let mut out = Vec::new();
    try_mb_map_file_write(&opt, &idx, &["reads.fq"], &mut out, None, Some(&pool))?;
    Ok(())
}
```

## CLI Examples

Build the binary with the optional feature:

```sh
cargo build --release --features bin
```

Build an index:

```sh
target/release/minibwa-rs index -t 4 reference.fa ref_prefix
```

Map reads to PAF:

```sh
target/release/minibwa-rs map -f -t 4 ref_prefix reads.fq > reads.paf
```

Map paired-end reads to SAM:

```sh
target/release/minibwa-rs map -t 4 ref_prefix reads_R1.fq reads_R2.fq > reads.sam
```

Run long-read chaining presets:

```sh
target/release/minibwa-rs map -f -x lr --chain-only -t 4 ref_prefix reads.fq > chains.paf
```


# Citing

If you use minibwa, please cite:

> Li H, Homer N. Fast genomic read alignment with minibwa. *arXiv* preprint
> arXiv:2606.15357 (2026). https://arxiv.org/abs/2606.15357

```bibtex
@article{Li2026minibwa,
  title={Fast genomic read alignment with minibwa},
  author={Li, Heng and Homer, Nils},
  journal={arXiv preprint arXiv:2606.15357},
  year={2026},
  eprint={2606.15357},
  archivePrefix={arXiv},
  primaryClass={q-bio.GN}
}
```

If you use our translation, we recommend that you also cite the precise version you use. If you link to [crates.io](http://crates.io), you can cite the version number;
but if you link to our Git repository, for reproducibility, it is better that you provide the URL to the repository and the git hash (Github lists it high up on the page as 7 letters, under the Code button, e.g. '21751cd')

In addition, we appreciate if you cite the paper below describing the translation approach. If for some reason you struggle with journal citation limits, please prioritizing citing the original software over our translation paper.

> Johan Henriksson. Static analysis-guided agentic AI translation enables Rust as a full stack bioinformatics language. arXiv:2608.13029, 2026. https://doi.org/10.48550/arXiv.2608.13029
