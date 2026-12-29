# Decisions to revisit

Choices made while hardening minibwa-rs where a reasonable person could have
chosen differently. Each entry says what we did, what the alternative was, and
why we chose this one. Bugs we found in upstream minibwa are in
`UPSTREAM_BUGS.md`.

Format: **D<n> (round, date)**: decision. *Alternative:* … *Why:* …

## Round 1 (2026-12-26)

- **D1**: A malformed FASTQ record (quality length ≠ sequence length) is a hard
  error: exit 1, and the batch being read is lost. Until round 6 this held only
  with `validateinput`; the default build stopped reading, dropped every later
  record and exited 0. It now applies in every build. A record missing its `+`
  line is still read as kseq reads it unless `validateinput` is on. *Alternative:* resynchronize
  like upstream (warn, skip ahead to the next `@`/`>`, keep going). *Why:*
  upstream resynchronization can produce made-up records from quality lines
  (UPSTREAM_BUGS A6), and in paired mode it can put the two files out of step
  without saying so.
- **D2**: A crafted `.mbw` whose inverse-Psi walk never reaches a sampled SA row
  panics with a clear message after `seq_len` steps. *Alternative:* propagate an
  error, which would mean changing the signatures of `mb_bwt_sa`,
  `mb_bwt_sa_batch` and their callers in seed, fastmap and main_mod. *Why:* the
  change would be invasive, and this only happens with a deliberately corrupted
  index.
- **D3**: Gap-penalty pairs given in reversed order (`-O 23,12 -E 1,2`) are not
  normalized when options are parsed; only the extd2 kernel's own swap was fixed
  (UPSTREAM_BUGS A4). *Alternative:* normalize once in option parsing so that
  reversed and normal order give identical results. *Why:* `opt.q`/`opt.e` are
  used unswapped in align, pe (rescue, `ksw_ll`) and map_algo (`sub_diff`), so
  normalizing changes results for reversed input well beyond the kernel bug.
- **D4**: `.l2b` files differ from upstream for references that end in ambiguous
  or masked bases (trailing `N`, lowercase, or a final lone `\r`), because Rust
  records the trailing run (UPSTREAM_BUGS A2). `.mbw` stays byte-identical.
  *Alternative:* copy upstream, which turns those bases into random bases.
- **D5** *(revised in round 2, see D20)*: The insert-size standard deviation has a floor of 1, applied in
  `pestat`, after `-I` parsing (once the window `[lo,hi]` is computed, so the
  window still matches C), and in pair scoring. *Alternative:* treat
  `dist == avg` as `ns = 0`, or reject `-I avg,0`.
- **D6** *(revised in round 2, see D21)*: NM counts a substitution as a mismatch when it scores below a match
  (it used to be when it scored below 0). This changes NM only with `-B 0` or
  unusual matrices. Methylation conversions that score as matches still don't
  count. *Alternative:* compare bases directly.
- **D7**: Reads, contig names and command output are now bytes (`Box<[u8]>`,
  `Vec<u8>`), a public API break, so the version is 0.4.0. *Alternative:* keep
  `String` and map non-UTF-8 bytes to `N`/U+FFFD, which would differ from C.
- **D8**: `-b` (bwtgen block size) is taken as i64, values ≤ 0 are rejected and
  larger values are capped at `u32::MAX`. Upstream truncates to `int`, so for
  example 2^32 divides by zero there.
- **D9**: The `pestat` divergence is kept: when no distances fall in range, Rust
  marks the orientation failed, while upstream continues with NaN statistics.
- **D10**: For FF/RR libraries, pair direction is always taken relative to read
  0, both in pair scoring and in mate rescue. This changes FF/RR output
  compared with upstream, which is inconsistent here. FR/RF is unchanged.
- **D11**: In `ksw_extd2` EXTZ_ONLY early stop, the comparison is done in i64,
  where upstream uses `int` arithmetic that can overflow.
- **D12**: `mem` ignores unknown options like upstream, but prints a warning.
- **D13**: Under `validateinput`, malformed `-I` values are rejected with an
  error. The default build parses them like C's strtol/strtod.
- **D14**: Writing to a closed stdout (EPIPE) exits 1 with a message, where
  upstream is killed silently by SIGPIPE. (This was already the case before
  round 1.)
- **D15**: Three reads with the same name exit 1 with an error, where upstream
  aborts on an assert. We don't fall back to single-end mapping.

## Round 2 (2026-12-26)

- **D16**: A corrupt `.mbw` whose header totals don't match its count blocks is
  rejected cleanly at load (a constant-cost check). Corruption inside the BWT
  body is only caught by the full `validate_bwt` scan, which stays behind
  `validateinput`. Without it, such a file can still panic during load (never
  UB). *Alternative:* always run the full scan (slows every index load) or use
  checked arithmetic in the rank hot path. *Why:* cost; the user asked for costly
  validation to sit behind the feature.
- **D17**: For a final lone `\r` or a `>` at EOF, we always take upstream's
  behaviour for inputs whose length is not a multiple of 16 KiB (the `\r` is a
  base; a trailing `>` starts no record). Upstream's result depends on the file
  length (UPSTREAM_BUGS D5). *Alternative:* trim the `\r` always, or model the
  buffer boundary exactly.
- **D18**: A reference with no bases is rejected by `index` with an error.
  Upstream writes an index that crashes `map` (UPSTREAM_BUGS D4).
- **D19**: `bench -b 2a` checksums differ from upstream, because Rust's `rank2a`
  swaps `k > l` within a block where upstream returns garbage.

- **D16 addendum**: The constant-cost load check also verifies the whole first
  count block (including the 8-bit half-counts). Under `validateinput`,
  `validate_bwt` also walks the inverse-Psi chain once (O(seq_len), about the
  cost of building the SA) to check `primary` and every SA sample. Without
  `validateinput`, about 72–75% of random bit-flips in the BWT body still panic
  at load, and a corrupt `primary` hits the D2 panic.
- **D20 (revises D5)**: The insert-size std floor (1.0) applies only when std is
  0 or NaN, and only in pair scoring. The `mean and std.dev` diagnostic and the
  proper-pair boundaries use the measured value, so a std in (0,1) gives output
  identical to upstream. The `-I` path keeps its integer floor.
- **D21 (revises D6)**: Zero-score substitutions (`-B 0`) are counted separately
  and added only to NM (SAM NM and XA). `mlen` keeps upstream's value, so md:i,
  identity, PAF column 10 and `dp_max2` are identical to upstream.
  *Alternative:* the round-1 version changed `mlen` too.
- **D22**: A seed occurrence that crosses a contig, strand or bisulfite-copy
  boundary is split into per-contig anchors (each at least the minimum seed
  length) instead of dropped. Junction reads then map with soft clips plus a
  supplementary record (UPSTREAM_BUGS D9).
  *Alternative:* re-seed (more BWT work per read; it doesn't help unique
  junctions). *Why:* only reads whose seeds have an occurrence across a
  boundary change. On a 199-contig test reference every read that differed from
  upstream crossed a cut. A read lying inside one contig can still change when
  its SMEM also occurs across a junction elsewhere (repeats at contig ends): the
  extra occurrence is now kept, e.g. md:i:300 in upstream becomes md:i:150, which
  is what upstream itself reports when the two halves aren't adjacent (round 3).
  Also: public `seed::process_batch` gained a `min_len` parameter.
- **D23**: Scoring options are rejected when `max(b, b_ts, b_ambi) >
  2*min(q+e, q2+e2)` (the kernels refuse to align and upstream aborts), when
  `a + 2(q+e) > 127` for the first pair (extz2, which mate rescue also uses), or
  when `(q+e)+(q2+e2) > 128` (extd2). These are the measured exact limits of the
  8-bit kernels; outside them upstream gives garbage. The old looser check
  `a + max(q+e, q2+e2) <= 127` was dropped. *Alternative:* minimap2's
  `(q+e)+(q2+e2) <= 127`, or accepting the options and treating a refused kernel
  call as a z-drop.
- **D24**: `-E 0`, `-E x,0` and `-A 0` stay rejected. Upstream divides by e, e2
  and a, which is UB and a SIGFPE on x86; it only appears to work on arm64.
- **D25**: A gap-filling window with one empty side becomes an I or D op costing
  `min(q+L*e, q2+L*e2)`, and a kernel call that returns no CIGAR (without a
  z-drop) is handled like a z-drop; `dp_score` additions saturate. Upstream
  asserts here. *Alternative:* skip the anchor.
- **D26**: `mb_align1_inv` uses log gap costs for long reads, as `mb_align1` and
  minimap2 do. This changes ms:i/md:i of inversion hits compared with upstream
  (UPSTREAM_BUGS D10).
- **D27**: When the two-piece gap model degenerates (the pair that is cheaper for
  a one-base gap also has the smaller or equal extension), the single-affine
  kernel is used with that pair (UPSTREAM_BUGS D7). Output differs from upstream
  only for such settings, e.g. `-O 12,23 -E 1,2`, `-O 3,9 -E 1,2`.
  *Alternative:* reject them like minimap2 does.
- **D28 (revised in round 3)**: `index`/`genbwt -t 0` uses the available
  parallelism (libsais/OpenMP treat 0 as "default"); `-t < 0` is an error
  ("thread count must be positive"); larger values are capped at the available
  parallelism. Output doesn't depend on the thread count.
- **D29**: A malformed reference FASTQ record (quality length ≠ sequence length,
  or a `+` line without a newline at EOF) is a hard error in `index`, whatever
  the features. Upstream writes a truncated index and exits 0 (UPSTREAM_BUGS D8).
  Round 1 had kept upstream's behaviour outside `validateinput`.
- **D30**: Option values that crash upstream are rejected with an error and exit
  1: `map`/`mem -t <= 0` and `-k <= 0`; `fastmap -l <= 0`, `-w < 0` and `-s < 1`
  (new); a missing index (UPSTREAM_BUGS D3). *Alternative for `fastmap -s 0`:*
  print nothing, which is what Rust did before.
- **D31**: The `[M::main] CMD:` line is printed in argv order as permuted by
  ketopt, like upstream. `ketopt` records the permuted argv (thread-local) when
  parsing finishes, and `cli.rs` collects it. *Alternative:* have each command
  pass its permuted argv back explicitly.
- **D32**: `api_test_ex_batch::process_batch` returns bytes; `process_batch_bytes`
  is kept as an alias.

Round 3:

- **D33**: The `map`/`mem` worker pool is capped at the available parallelism
  (`-t 5000` used to start 5000 threads: 145 s CPU for 2 reads). Batching still
  uses the requested `-t`, so output is identical for every `-t`. `-t <= 0` stays
  an error (D30).
- **D34**: A pure I/D gap between adjacent anchors (D25) merges with a
  preceding op of the same type and still pays its own gap-open. This is the
  same as upstream when two kernel windows end and start with the same op, so
  it's left as is. The pure gap also skips the z-drop test (upstream asserts
  there, so there's no output to match). *Alternative:* charge only the extension
  when merging, and z-drop when the gap cost exceeds `zdrop`.
- **D35**: A valid gzip stream followed by trailing bytes that start with a
  gzip magic is an error (exit 1, "incomplete deflate stream"), consistent with
  B4/D1. zlib/C prints all records and exits 0. Records of the batch being read
  when the error hits aren't printed. *Alternative:* ignore trailing garbage like
  zlib's gzread does, or flush parsed records before failing.
- **D36**: `fastmap -b N` grows its batch as records arrive (`-b 100000000`
  took 9 GB in Rust, 43 MB in C; now 38 MB). Output is unchanged.
- **D37**: `mb_sai_v_push_reserved` and `ksw_extd2_sse` are hardened against
  public-API inputs the CLI never produces: `mb_sai_v.n > a.len()` (heap
  overflow before) and `16*ceil(tlen/16) + qlen > i32::MAX` (i32 wrap gave an
  out-of-bounds SIMD load; C uses pointer arithmetic). Round 4 added
  `mb_bwt_t::pre_len > i32::MAX` with a non-empty `pre` (wrapped negative and
  read below the query buffer through `fastmap::batch_smem`), which now panics
  once per batch. All checks are cheap and unconditional.
- **Known caveat (same as C)**: with `--mmap`, the index file is mapped
  `MAP_SHARED`; if another process truncates or rewrites it while mapped, the
  process can crash with SIGBUS. Not fixable without copying the index.

Round 6:

- **D38**: A query `N` aligned to a reference `N` (any ambiguous code) is a
  mismatch in cs/ds/MD, matching NM, `--eqx`, the score and `samtools calmd`
  (UPSTREAM_BUGS A12). Output differs from upstream only where a read has an
  ambiguous base over an ambiguous reference base.
- **D39**: Mate-rescue candidates are sorted with the same unstable radix sort
  as C (`radix_sort_mb128x`); before, a stable sort could order ties on
  `dp_max<<32|hash` differently when there were more than 64 candidates.
- **D40**: `gensa`/`index -l` check, in O(1), that the inverse-Psi walk ends at
  `primary`, and fail otherwise. A damaged raw BWT (whose counts are recomputed
  from the body, so they look consistent) used to produce an `.mbw` with unset
  SA samples and exit 0; upstream does the same and later hangs.
  `mb_bwt_gen_sa` keeps upstream's signature; `try_mb_bwt_gen_sa` reports the
  error. Round 7 added rejecting a walk that reaches `primary` before its last
  step (a crafted short cycle, e.g. raw `AAA` with primary 1), at one compare
  per step.
- **Left as upstream (round 7)**: the ds repeat-context brackets compare raw
  codes, so N next to N still counts as a repeat (`+[nn]`). It's cosmetic and
  C does the same. The `api_test_ex_*` examples stop with exit 0 on a malformed
  FASTQ, as C's examples do.
- **D41**: A `-H` file that can't be opened or read (missing, unreadable,
  corrupt or truncated gzip) is an error with exit 1. Upstream ignores it and
  exits 0, or inserts a partial header (UPSTREAM_BUGS B15).
- **Parity caveat**: Apple clang's default `-ffp-contract=on` fuses `a*b+c` in
  `mb_log2`, map-algo.c, pe.c and align.c on arm64. That shifts long-read
  `ms:i` (and through it MAPQ) by 1 for rare gap combinations. Rust gives what a
  build without fused multiply-add gives (GCC `-std=c99`, x86-64 without FMA,
  or clang `-ffp-contract=off`). Build the parity reference with
  `-ffp-contract=off` to avoid false differences. No Rust change.

Not verified in round 1: big-endian and 32-bit x86 (type-checked only),
creating non-UTF-8 file names (macOS refuses them), and release-build
performance.

## SIMD runtime dispatch (2026-12-29)

- **D42**: SIMD paths are chosen at run time on x86, so one binary runs on any
  CPU of its architecture. Kernel bodies are `#[inline(always)]` functions with
  a `const SSE41: bool` parameter; the public entry point checks
  `is_x86_feature_detected!` (in `src/cpu_features.rs`) and calls either the
  baseline copy or a copy wrapped in `#[target_feature(enable = "sse4.1")]`.
  When the build already enables a feature (`-C target-cpu=...`, or the
  x86_64 macOS target, whose baseline CPU has SSE4.1), the check folds to a
  constant. aarch64 needs no check: NEON is part of every aarch64 target.
  *Alternative:* the `fearless_simd` crate. *Why:* the ksw2 kernels are about
  1,300 SSE-style calls on one 128-bit register reinterpreted as i8/u8/i16/i32,
  kept close to C for parity. fearless_simd uses typed vectors and has no
  movemask or insert/extract, so it would mean rewriting the kernels; it
  also needs Rust 1.89. Only six operations differ between SSE2 and SSE4.1.
- **D43**: Dispatched today: ksw2 extd2/extz2 (SSE4.1: `pblendvb`, `pmaxsb`,
  `pminsb`, `pmaxsd`, `pmovsxbd`); hardware `popcnt` for the suffix-array walk
  (`try_mb_bwt_gen_sa`, `mb_bwt_sa_batch_with_scratch`); and the SSE2 2-bit
  unpack in `index.rs`, which on 32-bit x86 used SSE2 unconditionally and would
  have hit an illegal instruction on a CPU without it. SMEM seeding and
  k-mer counting are not dispatched: their rank queries use the
  `rank_aux4` lookup table, and with popcnt enabled they compiled to identical
  code. ksw_ll uses only SSE2. *Alternative:* dispatch AVX2 too. *Why:* C has
  no AVX2 kernels, so there is nothing to match.
- **D44**: 32-bit x86 still picks SSE4.1 in `s2n_lite` at compile time (it
  takes the generic kernel path, not the x86_64 native one). *Alternative:*
  carry the const parameter through `s2n_lite`. *Why:* the target is niche;
  the SSE2 code runs on any CPU that has it.
- **D45**: SIMD internals are no longer public API: `s2n_lite` is
  `pub(crate)`, as are `ksw_le_u8`, `ksw_max_u8`, `ksw_le_epi16`,
  `ksw_max_i16` and `kswq_t::qp` (the striped query profile). Public kernel
  entry points (`ksw_extd2_sse`, `ksw_extz2_sse`, `ksw_ll_*`) keep their names
  and signatures, after the C API. This is a breaking change for anyone who
  used those items.
