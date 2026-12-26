# Decisions to revisit

Choices made while hardening minibwa-rs where a reasonable person could have
chosen differently. Each entry says what we did, what the alternative was, and
why we chose this one. Bugs we found in upstream minibwa are in
`UPSTREAM_BUGS.md`.

Format: **D<n> (round, date)**: decision. *Alternative:* … *Why:* …

## Round 1 (2026-12-26)

- **D1**: A malformed FASTQ record (quality length ≠ sequence length) is a hard
  error: exit 1, and the batch being read is lost. *Alternative:* resynchronize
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

Not verified in round 1: big-endian and 32-bit x86 (type-checked only),
creating non-UTF-8 file names (macOS refuses them), and release-build
performance.
