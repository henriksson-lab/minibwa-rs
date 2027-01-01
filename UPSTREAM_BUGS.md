# Bugs found in upstream minibwa

- Format: 1
- Upstream: minibwa 0.7-r429, commit 18bd00aaa868
- Audited: 2026-12-26, 7 rounds
- Not covered: unknown

These bugs turned up while auditing the Rust translation. The fields are explained in
`INSTR_BUGS.md`, which is shared by our translations and not part of this repo. The goal is to match upstream output without copying its bugs;
"Rust" says what minibwa-rs does instead. Choices with alternatives are in [DECISIONS.md](DECISIONS.md), and
differences that are not upstream bugs in [DEVIATIONS.md](DEVIATIONS.md).

`reported: unknown` means that no matching upstream issue was found by title on 2026-12-31. Linked issues may
describe a different way to reach the same bug.

## Setup

```sh
git clone https://github.com/lh3/minibwa && cd minibwa && git checkout 18bd00aaa868
make                                   # ./minibwa
./minibwa index test/chrM-human.fa.gz chrM-human
# sanitizer build in a copy of the tree (mimalloc disabled so ASan can intercept malloc):
cp -R . ../mb-asan && cd ../mb-asan && make clean && \
  make MALLOC_O= CFLAGS="-std=c99 -g -O1 -fsanitize=address,undefined -fno-omit-frame-pointer" \
       LDFLAGS="-fsanitize=address,undefined" && cd -
```

Below, `MB=./minibwa`, `ASAN=../mb-asan/minibwa`, and `IDX=chrM-human`. Tests
ran on macOS arm64 (NEON path), but none of these bugs depends on the platform
unless the entry says so.

## Bugs

### MINIBWA-B001: `mb_bwt_rank2a` counts `$` as a base, so `fastmap` and `map` get false SMEMs
- Type: logic
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: bwt.c:205-209, mb_bwt_rank2a
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 5), https://github.com/lh3/minibwa/issues/86
- Port: fixed
- Old ID: A1

`bwt.c:205-209`: in the `l - k == 1` branch, `z = k - (k > bwt->primary)`. When
`k == primary`, row `k` holds `$`, but the code still adds one to the count for
`bwt_B0(z)` (the base of the next row). The general branch and `rank1a` handle
`primary` correctly.

Direct check: a C program that loads `chrM-human.mbw`, sets `k = primary`, and
compares `rank2a(k, k+1)` with `rank1a(k+1)`:

```
primary=18031 seq_len=33138
c=0 rank1a(k+1)=4933 rank2a.cntl=4934  <-- MISMATCH
```

Visible effect: a read made of `A` followed by the first 60 bases of chrM:

```sh
python3 -c "import gzip;s=''.join(l.strip() for l in gzip.open('test/chrM-human.fa.gz','rt') if l[0]!='>').upper();print('>preA\nA'+s[:60])" > preA.fa
$MB fastmap $IDX preA.fa
```
```
SQ	preA	61
EM	0	23	1	chrM:+950     <-- bogus: only 7 bp of the read match chrM:950
EM	1	61	1	chrM:+1
```
No 23-mer `A`+chrM[0:22] occurs in chrM; the longest prefix of this read that
occurs anywhere in chrM is 14 bp. The bad interval comes from
backward-extending past the start of the text.

**Fix:** in the `l - k == 1` branch, skip the increment when `k == primary`
(e.g. `if (k != bwt->primary) ++cntl[bwt_B0(bwt, z)];`).
**Rust:** fixed (`bwt.rs`, returns early when `k == primary`).

### MINIBWA-B002: Trailing `N` or ambiguous bases in the reference are stored as random bases
- Type: logic
- Effect: wrong-result
- Trigger: default
- Input: database
- Severity: high
- Security: no
- Evidence: reproduced
- Location: l2bit.c, l2b_add_seq
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 6), https://github.com/lh3/minibwa/issues/85
- Port: fixed
- Old ID: A2

`l2bit.c` `l2b_add_seq` records a run of ambiguous bases only when a
non-ambiguous base follows it. A run at the end of a contig is never added to
the ambiguity list. `l2b_getseq` therefore returns the random bases chosen for
the BWT, not `N`.

```sh
python3 -c "
import random;random.seed(5);s=''.join(random.choice('ACGT') for _ in range(300))
open('tailN.fa','w').write('>ref\n'+s+'N'*20+'\n')"
$MB index tailN.fa tailN
```
Reading `ref[290,320)` back with `l2b_getseq` and `l2b_getambi`:
```
expected : GCGGTTAACGNNNNNNNNNNNNNNNNNNNN
upstream : GCGGTTAACGCCCAAGAGGGACTTCAGACG  n_ambi=0
```
A read that matches those random bases aligns perfectly into what the FASTA
says is all `N` (`cs:Z::80-c:19`, with 19 matching bases against `N`s). Correct
behaviour is a mismatch against `N` (`cs:Z::80*nc*nc`).

**Fix:** after the loop in `l2b_add_seq`, add the run of ambiguous bases that is
still open at the end of the contig.
**Rust:** fixed. As a result, `.l2b` files for such references differ from upstream.

Trigger is `default` because this affects ordinary references: per upstream issue 85, every GRCh38
chromosome ends in a run of `N`.

### MINIBWA-B003: Mate rescue searches the whole contig when the expected window is entirely negative
- Type: integer (CWE-195)
- Effect: wrong-result
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: pe.c, mb_matesw_core
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: A3

`pe.c` `mb_matesw_core`:
```c
if (ts < 0) ts = 0;
if (te > l2b->ctg[h0->tid].len) te = l2b->ctg[h0->tid].len;   // len is uint64_t
```
When the expected mate position lies left of the contig start, `te` is negative.
The comparison with the `uint64_t` length converts `te` to a huge value, so it is
clamped to the contig length and the window becomes `[0, ctg_len)`. Rescue then
allocates and scans the whole contig (about 1.2 GB for chr1 in each thread) and
can rescue mates far outside the insert-size limits. This happens with RF
libraries or large inserts, near the start of a contig.

Logging the window shows, e.g., `pos5=1349 window=[0,16569)` for
`map -I 3000,100` on the test pairs. Adding `if (te < 0) te = 0;` changes
**293 SAM lines** in that run. With default settings it changes nothing.

**Fix:** `if (te < 0) te = 0;` before the upper clamp (the existing
`te - ts > len` test then skips the window).
**Rust:** fixed (`te` clamped at 0, so the window is skipped).

### MINIBWA-B004: `ksw_extd2_sse` uses the gap cost from before the swap for `H[0]`
- Type: logic
- Effect: wrong-result
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: ksw2_extd2_sse.c:60, 70, 351, 381
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 7)
- Port: fixed
- Old ID: A4

`ksw2_extd2_sse.c:60` sets `qe = q + e` when it is declared. Line 70 then swaps
`(q,e)` with `(q2,e2)` when `q2+e2 < q+e`, but `qe` is never updated. Lines 351
and 381 (`H[0] = v8[0] - qe`, `H0 = v8[0] - qe`) use the old value, while every
other gap constant uses the swapped one. Scores are wrong whenever the user
gives the two gap pairs in "reversed" order:

```sh
$MB map -O 23,12 -E 1,2 $IDX test/chrM-read_1.fa.gz
```
Adding `qe = q + e;` after the swap changes 39 SAM lines in this run. For
example, `AS:i:126` becomes `AS:i:136` for a read with the same CIGAR
`38S113M`.

(Side note: `-O 23,12 -E 1,2` and `-O 12,23 -E 2,1` still give different output
after the fix, because other code uses `opt->q`/`opt->e` without the swap. You
may want to normalize the order once in option parsing instead.)

**Fix:** recompute `qe` after the swap.
**Rust:** fixed (uses `qe` after the swap).

### MINIBWA-B005: Insert-size standard deviation of 0 gives NaN pair scores and no proper pairs
- Type: numeric
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: pe.c, mb_pair_score
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: A5

If `std == 0`, from `-I avg,0` or from `mb_pestat` when p25 == p75 (amplicons,
simulated reads with a fixed fragment length), `mb_pair_score` computes
`(dist-avg)/std` = `0/0` = NaN, and the score becomes 0.

The same insert window (`-I avg,std,max,min`) with std 0 and with std 1:
```sh
$MB map -I 400,0,1200,1 $IDX test/chrM-read_1.fa.gz test/chrM-read_2.fa.gz   # count records with flag 0x2
$MB map -I 400,1,1200,1 $IDX test/chrM-read_1.fa.gz test/chrM-read_2.fa.gz
```
```
-I 400,0,1200,1 :  0 proper
-I 400,1,1200,1 : 42 proper
```
(`-I 500,0` on its own is not a good repro: it also narrows the window to
[500,500], so almost no pair qualifies anyway.)
**Fix:** put a floor under `std` (e.g. `std = max(std, 1.0)`) in both
`mb_pestat` and `-I` parsing.
**Rust:** fixed (std has a floor of 1 in `pestat`, `-I` and pair scoring).

### MINIBWA-B006: After a malformed FASTQ record, parsing resumes inside a quality line and makes up a record
- Type: error-handling
- Effect: wrong-result
- Trigger: malformed-file
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: mb_bseq_read, kseq_read
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: A6

When `kseq_read` returns -2 (quality length differs from sequence length),
`mb_bseq_read` warns "Continue anyway" and resumes at the next `@`/`>` at the
start of a line. That can be a quality line.

```
@r2 / <100bp> / + / <50 quality chars>          (truncated quality)
@r3 / <100bp> / + / @ghostFFFF...               (quality line starting with '@')
```
Output: r2 and r3 are dropped, and a record named `ghostFFFF…` is printed as an
unmapped read. Exit status is 0.

**Fix (suggested):** treat a FASTQ parse error as fatal, or at least exit
non-zero. Resynchronizing a FASTQ stream reliably is not possible.
**Rust:** stops with an error. See also B4.

### MINIBWA-B007: `MD:Z` can end with a letter
- Type: logic
- Effect: wrong-result
- Trigger: option
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: cs.c, mb_write_MD
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 1), https://github.com/lh3/minibwa/issues/81
- Port: fixed
- Old ID: A7

`cs.c` `mb_write_MD` prints the trailing match count only `if (l_MD > 0)`. The
SAM spec requires MD to start and end with a number.

```sh
# a 100bp chrM read whose last base is a mismatch
$MB map -b MD $IDX endmm.fa     ->   100M ... MD:Z:99C      (expected 99C0)
```
**Fix:** always print the final count.
**Rust:** fixed (always prints the final count).

### MINIBWA-B008: `-B 0` reports `NM:i:0` for an alignment containing a mismatch
- Type: logic
- Effect: wrong-result
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: unknown
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: A8

With mismatch penalty 0, the same read gives `NM:i:0 ... MD:Z:99C`. NM is the
edit distance and should count the mismatch (`NM:i:1`) whatever the scoring.

**Rust:** fixed (a mismatch is any substitution scoring below a match, so NM is unchanged for normal scoring).

### MINIBWA-B009: Empty reads get an empty SEQ field
- Type: logic
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: format.c
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 2)
- Port: fixed
- Old ID: A9

A record with `l_seq == 0`, common after adapter trimming, is printed as
`…\t0\t\t*`. SAM requires `*` for a missing SEQ.

**Fix:** print `*` when `l_seq == 0`.
**Rust:** fixed (`*`).

### MINIBWA-B010: SAM POS and PNEXT are printed with `%d` from `int64_t`
- Type: integer
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: read
- Location: format.c:234-263
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: A10

`format.c:234-263` passes `r->ts + 1` (`int64_t`) to `kom_sprintf_lite("%d")`,
which reads it with `va_arg(ap, int)`. This is undefined behaviour (a varargs
type mismatch). In practice POS is truncated for contigs longer than 2^31 bp
(some plant and amphibian chromosomes). PAF output uses `%ld` and is correct.

**Fix:** use `%ld` with a `(long)` cast.
**Rust:** fixed (positions are printed as 64-bit).

### MINIBWA-B011: A non-ASCII base on a reverse-strand read is looked up outside a table
- Type: memory (CWE-125)
- Effect: memory-read
- Trigger: malformed-file
- Input: user
- Severity: medium
- Security: possible
- Evidence: sanitizer
- Location: format.c:152, sam_write_sq
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Disclosure: public
- Old ID: A11

`format.c:152` in `sam_write_sq`: `int c = seq[...]` is negative for a byte ≥
0x80 when `char` is signed, so the `c < 128` check passes and
`kom_comp_table[c]` reads outside the table.

```sh
# reverse complement of chrM[5000:5100] with byte 40 set to 0xFF
$MB map $IDX rev_ff.fa | cut -f10 | od -c      ->  ... A A 004 C ...   (0xFF printed as 0x04)
$ASAN map $IDX rev_ff.fa                       ->  format.c:152: index -1 out of bounds for type 'uint8_t[256]'
                                                   AddressSanitizer: global-buffer-overflow format.c:152 in sam_write_sq
```
**Fix:** `int c = (uint8_t)seq[...]`.
**Rust:** fixed (the byte is printed unchanged, which is what the `c < 128` check intends).

### MINIBWA-B012: A query `N` aligned to a reference `N` is a match in cs, ds and MD but a mismatch in NM
- Type: logic
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: cs.c, mb_write_cs_ds and mb_write_MD
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: A12

`cs.c` (`mb_write_cs_ds`, `mb_write_MD`) compares the 2-bit codes directly, so code 4 against code
4 counts as a match. NM, `--eqx` (`X`) and the score (ambiguity penalty) all count it as a
mismatch, so the tags contradict each other. Reference: 150 random bases + `NNNNNN` + 150 random
bases; query = ref[56:156] (94 bases followed by `NNNNNN`):
```
100M  NM:i:6  AS:i:182  MD:Z:100      cs:Z::100     (--eqx: 94=6X)
```
`samtools calmd` and bwa-mem treat N against N as a mismatch.
**Rust:** fixed; prints `MD:Z:94N0N0N0N0N0N0` and `cs:Z::94*nn*nn*nn*nn*nn*nn` (DECISIONS D38).

### MINIBWA-B013: `bwt_invPsi(primary)` reads one word past the BWT buffer
- Type: memory (CWE-125)
- Effect: memory-read
- Trigger: option
- Input: option
- Severity: medium
- Security: possible
- Evidence: sanitizer
- Location: bwt.c:467-470, bwt_invPsi
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Disclosure: public
- Old ID: B1

`bwt.c:467-470` computes `bwt_B0(bwt, x)` *before* checking
`k == bwt->primary`. When `primary == seq_len` and `seq_len` is a multiple of
128, this reads the block after the end of `data` (`data_len` is 12 words for
128 bases, and the read is `data[12]`). This needs an SA sample interval of at
least 128 (`-u ≥ 7` combined with the specific `primary`).

```sh
python3 -c "
import random;random.seed(7)
open('tstart.fa','w').write('>t\n'+'T'*10+''.join(random.choice('ACG') for _ in range(54))+'\n')"
$ASAN index -u 8 tstart.fa tstart_u8
python3 -c "s=open('tstart.fa').read().split()[1]
print(''.join(f'>q{i}\n{s[i:i+24]}\n' for i in range(0,40,2)))" > tq.fa
$ASAN map tstart_u8 tq.fa
```
```
READ of size 8 ... thread T1
    #0 bwt_invPsi bwt.c:468
    #1 mb_bwt_sa_batch bwt.c:529
    #2 process_batch seed.c:180
```
**Fix:** `if (k == bwt->primary) return 0;` first.
**Rust:** fixed.

### MINIBWA-B014: `index -u` outside of the valid range: shift overflow, then heap overflow
- Type: integer (CWE-190)
- Effect: memory-write
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: index.c:96, index.c:29 in sa_to_bwt
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B2, D3

`index.c:96` uses `1 << sa_bit` on an `int`.
```
$ASAN index -u 31 ...  ->  index.c:96: left shift of 1 by 31 places cannot be represented in type 'int'
                           AddressSanitizer: calloc-overflow index.c:97
$ASAN index -u 40 ...  ->  shift exponent 40 is too large; heap-buffer-overflow index.c:29 in sa_to_bwt
```
The same pattern appears in `mb_bwt_gen_sa`. **Fix:** use `1ULL << sa_bit` and
reject `-u` ≥ 64 (or any value larger than practical).
**Rust:** fixed.

Negative values are not checked either: `index -u -1` gives `index.c:96: shift exponent -1 is negative`.

### MINIBWA-B015: Truncated `.l2b` index causes an out-of-bounds read
- Type: memory (CWE-125)
- Effect: memory-read
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: possible
- Evidence: sanitizer
- Location: l2bit.c:319, l2b_load
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Disclosure: public
- Old ID: B3

A truncated `.l2b` (first 3000 bytes) gives
`AddressSanitizer: heap-buffer-overflow l2bit.c:319 in l2b_load`. `strlen`
runs past the end of the names because no read is checked.

**Fix:** check `fread` return values and the header against the file size.
**Rust:** fixed: header and size checks, and the load fails with an error.

### MINIBWA-B016: Truncated `.mbw` index loads without an error, and every read is unmapped
- Type: error-handling
- Effect: false-success
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: unknown
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B3

A truncated `.mbw` (4000 of 33240 bytes) loads **without error**. The missing
data is zero (`calloc`), so every read comes out unmapped, and the exit status
is 0.

**Fix:** check `fread` return values and the header against the file size.
**Rust:** fixed: header and size checks, and the load fails with an error.

### MINIBWA-B017: Missing index and invalid index headers are not detected
- Type: validation
- Effect: crash
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: no
- Evidence: sanitizer
- Location: mb_bwt_load_raw; fastmap.c:114
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/40 (`n_sa` only)
- Port: fixed
- Old ID: B3, D3, D6

`mb_bwt_load_raw` does not check `fopen`. No header field is checked, so for
example `n_sa == 0` with `sa_bit` set leads to a NULL `sa` dereference (Code).

A missing index file is `reproduced`: `bench -n 0` on it exits 0, and `fastmap <missing>` gives
`fastmap.c:114: member access within null pointer of type 'mb_idx_t'`. The header case is from reading the code.

**Fix:** check `fread` return values and the header against the file size.
**Rust:** fixed: header and size checks, and the load fails with an error.

### MINIBWA-B018: Corrupt gzip input gives truncated output and exit status 0
- Type: error-handling
- Effect: false-success
- Trigger: malformed-file
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: unknown
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B4

A 2.3 MB `.fq.gz` with 40 bytes corrupted in the middle: C prints parse
warnings, maps about half the reads and exits 0. `gzip -t` reports a CRC error.

**Fix:** handle a negative return from `__read` as an error, and make read
errors fatal (non-zero exit).
**Rust:** returns an error and exits 1.

### MINIBWA-B019: A read error in `ks_getuntil2` is used as a buffer length
- Type: integer (CWE-195)
- Effect: memory-read
- Trigger: malformed-file
- Input: user
- Severity: medium
- Security: possible
- Evidence: sanitizer
- Location: kseq.h, ks_getuntil2
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Disclosure: public
- Old ID: B4, B15

When `gzread` returns -1, `ks_getuntil2` (`kseq.h`) sets
`ks->end = -1` and calls `memchr(buf + begin, '\n', end - begin)`. The negative
length becomes a huge `size_t`, so this can read past the buffer (Code).

Reproduced with a directory as `-H` file:
`map -H <directory>` crashes with SIGBUS (exit 139): `gzread` returns -1 and kstream uses it
as a buffer length (ASan: `BUS ... _platform_memchr <- ks_getuntil2 <- mb_insert_hdr
map-main.c:321`). Repro: `minibwa map -H . chrM-human q.fa`.

The corrupt gzip case is from reading the code.

**Fix:** handle a negative return from `__read` as an error, and make read
errors fatal (non-zero exit).
**Rust:** returns an error and exits 1.
**Rust:** all are errors with exit 1 (DECISIONS D41).

### MINIBWA-B020: `map -o <unwritable>` and missing read files exit 0
- Type: error-handling
- Effect: false-success
- Trigger: environment
- Input: local
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: main_map, main_mem
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 17 and 18), https://github.com/lh3/minibwa/issues/69
- Port: fixed
- Old ID: B5

```
$MB map -o /nonexistent/x.sam $IDX r.fq   ; echo $?   ->  0  (no message)
$MB map $IDX /nonexistent.fq              ; echo $?   ->  0  (prints ERROR)
```
`main_map`/`main_mem` ignore the return value of `mb_map_file`. This breaks
pipelines and `set -e` scripts.
**Rust:** fixed (prints an error and exits 1).

### MINIBWA-B021: Bare `--kalloc` segfaults
- Type: validation (CWE-476)
- Effect: crash
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: sanitizer
- Location: map-main.c, yes_or_no
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 13)
- Port: fixed
- Old ID: B6

The option is declared `ko_no_argument`, but `yes_or_no(o.arg)` calls
`strcmp(NULL, …)`:
```
AddressSanitizer: SEGV on unknown address 0x000000000000 ... map-main.c in yes_or_no
```
**Rust:** fixed (prints an error).

### MINIBWA-B022: `bench -b msa -v <negative or large>` overflows the stack
- Type: resource (CWE-789)
- Effect: crash
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: main.c:190
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B7

`main.c` declares `uint64_t sa[intv]` on the stack with an unchecked `-v`:
```
main.c:190: runtime error ... ; AddressSanitizer: stack-overflow main.c:69 in main
```
A large positive value crashes too (found in round 3):
`bench -b msa -v 100000000 -n 2 -p ref.mbw` → segfault (exit 139), 800 MB VLA.
**Rust:** fixed (rejects the value, uses the heap).

### MINIBWA-B023: Three reads with the same name abort the whole run
- Type: validation (CWE-617)
- Effect: crash
- Trigger: malformed-file
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: map-main.c:144, worker_pipeline
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 9)
- Port: fixed
- Old ID: B8

In PE mode (the default), three consecutive records with the same name (e.g.
duplicated FASTA headers) give:
```
Assertion failed: (i - j <= 2), function worker_pipeline, file map-main.c, line 144.   (exit 134)
```
**Suggested fix:** print an error message, or map the group as single-end.
**Rust:** prints `ERROR: query 'd' has more than two segments`, exit 1.

### MINIBWA-B024: `index -l` fails with any block size under 16, and on tiny references
- Type: logic
- Effect: rejects-valid
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: BWTIncSetBuildSizeAndTextAddr
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B9

```
$MB index -l -b 8 test/chrM-human.fa.gz x
  -> BWTIncSetBuildSizeAndTextAddr(): Not enough space allocated to continue construction!   (exit 0)
printf '>t\nA\n' > tiny.fa; $MB index -l tiny.fa x     -> same error
```
**Fix:** use `max(initialMaxBuildSize, CHAR_PER_WORD)` whatever the total
length. Exit non-zero on failure.
**Rust:** fixed (the first build window is at least 16 bases; failure exits non-zero).

### MINIBWA-B025: `index -l -b 4294967296` divides by zero
- Type: integer (CWE-197)
- Effect: crash
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: bwtgen.c:371
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B10

The 64-bit block size is truncated to `int`, giving 0:
```
bwtgen.c:371:46: runtime error: division by zero
```
**Rust:** fixed (`-b` is 64-bit; values ≤ 0 are rejected and values above 2^32-1 are capped at `u32::MAX`, so 2^31..2^32-1 works as upstream).

### MINIBWA-B026: `-K` and `-I` overflow in option parsing
- Type: integer (CWE-190)
- Effect: none
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: kommon.c:30; map-main.c:429
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B11

```
$ASAN map -K 1e30G ...         ->  kommon.c:30: 1e+39 is outside the range of representable values of type 'long long'
$ASAN map -I 2147483647,2147483647 ...  ->  map-main.c:429: signed integer overflow: 2147483647 * 4
```
**Rust:** saturates.

### MINIBWA-B027: A large `-U` overflows in pair scoring
- Type: integer (CWE-190)
- Effect: wrong-result
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: pe.c:399, 410, 513, 521, 576
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B11

A large `-U` overflows later, in pair scoring (`opt->pen_unpair * opt->a` in `int`, `pe.c:399, 410, 513, 521, 576`):
```
$ASAN map -U 2000000000 chrM-human R1 R2  ->  pe.c:399:87: signed integer overflow: 2000000000 * 2
```
(Rust computes this in i64, so its output differs from C's wrapped values.)

**Rust:** saturates.

### MINIBWA-B028: Misaligned `int32_t` load in `ksw_i8x4_to_i32x4`
- Type: portability
- Effect: none
- Trigger: default
- Input: user
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: ksw2_extd2_sse.c:19, 21
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: not-applicable
- Old ID: B12

`ksw2_extd2_sse.c:19` (and the SSE4.1 branch on line 21): `*(int32_t*)x` on an
`int8_t*`. Every normal mapping run reports:
```
ksw2_extd2_sse.c:19:65: runtime error: load of misaligned address ... for type 'int32_t'
```
This is harmless on x86 and arm64 in practice, but it is undefined behaviour
(alignment and strict aliasing). **Fix:** `int32_t v; memcpy(&v, x, 4);`.
**Rust:** not affected.

### MINIBWA-B029: Pointer arithmetic on NULL in radix sort with `n == 0`
- Type: portability
- Effect: none
- Trigger: unknown
- Input: unknown
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: map-algo.c:13; ksort.h, KRADIX_SORT_INIT
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: not-applicable
- Old ID: B13

`map-algo.c:13` (`KRADIX_SORT_INIT` from `ksort.h`):
`applying non-zero offset 8 to null pointer`. This is trivial, and returning
early when `n == 0` fixes it.

The port is not affected. All its radix sorts (`src/lchain.rs`, `src/seed.rs`)
take slices and work with indices, so there is no pointer arithmetic, and the
insertion sort used for small inputs does nothing for an empty slice. The other
sorts are `sort_unstable` of the standard library.

### MINIBWA-B030: `km_stat_print` swaps the labels for `n_core` and `n_block`
- Type: logic
- Effect: cosmetic
- Trigger: unknown
- Input: unknown
- Severity: low
- Security: no
- Evidence: read
- Location: kalloc.c:222-223, km_stat_print
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B14

`kalloc.c:222-223` prints `st.n_blocks` under `n_core=` and `st.n_cores` under
`n_block=`.
**Rust:** fixed.

### MINIBWA-B031: `map -H` with a missing or corrupt file is silently ignored
- Type: error-handling
- Effect: false-success
- Trigger: environment
- Input: local
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: map-main.c:305, mb_insert_hdr
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B15

`map -H <missing, unreadable or corrupt gzip file>` is silently ignored, exit 0
(`map-main.c:305` `mb_insert_hdr`); a truncated gzip `-H` file inserts only part of the header.

**Rust:** all are errors with exit 1 (DECISIONS D41).

### MINIBWA-B032: A directory as read or reference file exits 0 or crashes
- Type: error-handling
- Effect: crash
- Trigger: environment
- Input: local
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: unknown
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: B15

A directory given as the read or reference file: `map`, `fastmap` and `index` exit 0 with no
message; `getref <dir>` aborts on an assert (exit 134); `bench <dir>.mbw` segfaults (exit 139).

**Rust:** all are errors with exit 1 (DECISIONS D41).

### MINIBWA-B033: Hang on a crafted `.mbw` whose inverse-Psi has more than one cycle
- Type: validation (CWE-835)
- Effect: hang
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: possible
- Evidence: read
- Location: mb_bwt_sa, mb_bwt_sa_batch
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Disclosure: public
- Old ID: C

**Hang on a crafted `.mbw`**: `mb_bwt_sa`/`mb_bwt_sa_batch` loop
`while (k & mask)`. If a BWT has consistent counts but more than one inverse-Psi
cycle, and a cycle contains no sampled row, the loop never ends. A step counter
limited to `seq_len` would fix this at no real cost. **Rust:** fixed (stops
with a clear error message after `seq_len` steps).

### MINIBWA-B034: FF and RR libraries use the wrong orientation in pairing and mate rescue
- Type: logic
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: read
- Location: pe.c, mb_pestat and mb_pair_hits
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 8)
- Port: fixed
- Old ID: C

**FF/RR orientation mismatch**: `mb_pestat` assigns the direction relative to
read 0, but `mb_pair_hits` calls `mb_pair_score(hk, hi)` with the two hits
ordered by coordinate. For FF/RR libraries, reverse-strand fragments then look
up the wrong `pes[]` entry. Mate rescue has the same mismatch: for FF/RR it
searches on the opposite side from where `mb_pestat` measured the mate.
**Rust:** fixed (direction is always taken relative to read 0).

### MINIBWA-B035: Gap filling with negative lengths aborts for `-k` up to 17 in long-read mode
- Type: integer
- Effect: crash
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: read
- Location: align.c:663-672
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: C

**Gap-filling with negative lengths** (`align.c:663-672`): with `-k ≤ 17` in
long-read mode, the window `dr - min(len_cur>>1,10) + min(len_prev>>1,10)` can
be negative. `ksw` is then called with negative lengths, and the
`assert(qoff == ...)` in `mb_update_extra` aborts the run. **Rust:** fixed
(the anchor is skipped; the earlier Rust version panicked).

### MINIBWA-B036: The return value of `libsais` is ignored
- Type: error-handling (CWE-252)
- Effect: memory-error
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: read
- Location: index.c:81-91
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: C

**`libsais` return value ignored** (`index.c:81-91`): with an OpenMP build and
a negative thread count, `a[]` is left uninitialized and `sa_to_bwt` reads
garbage.

**Rust:** a negative thread count is an error (DECISIONS D28).

### MINIBWA-B037: `ksw_extd2_sse` can overflow in the EXTZ_ONLY early stop
- Type: integer (CWE-190)
- Effect: unknown
- Trigger: unknown
- Input: option
- Severity: unknown
- Security: no
- Evidence: read
- Location: ksw2_extd2_sse.c:366
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: C

**`ksw_extd2_sse` EXTZ_ONLY early stop** (`ksw2_extd2_sse.c:366`): the
bound is computed in `int` (`ez->max` is a `uint32_t max:31` bitfield, which
promotes to `int`), so large scores or penalties can overflow signed
arithmetic, which is undefined behaviour.

**Rust:** compares in `i64` (DECISIONS D11).

### MINIBWA-B038: Gap penalty below half the mismatch penalty aborts mapping
- Type: validation (CWE-617)
- Effect: crash
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: align.c:264, mb_update_extra
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 12)
- Port: fixed
- Old ID: D1

When `2*(q+e)` is smaller than the largest mismatch penalty, `ksw_extz2_sse`/`ksw_extd2_sse`
return straight away (`-min_sc > 2*(q+e)`) with no CIGAR and `score = KSW_NEG_INF`. Gap filling
then adds `-2^30` to `dp_score` (signed overflow after a few additions) and `mb_update_extra`
asserts:
```
$MB map -O 4,24 -E 1,1 -B 11 $IDX test/chrM-read_1.fa.gz
$MB map -x lr -O 2 -E 1 $IDX test/chrM-read_1.fa.gz
  -> Assertion failed: (qoff == r->qe - r->qs && toff == r->te - r->ts), function mb_update_extra, file align.c, line 264.
```
**Fix:** reject such options (`max(b, b_ambi) > 2*min(q+e, q2+e2)`), or treat an early ksw return
as a z-drop.
**Rust:** such options are rejected (DECISIONS D23).

### MINIBWA-B039: Large gap penalties overflow the 8-bit kernels and give garbage alignments
- Type: integer (CWE-190)
- Effect: wrong-result
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: mb_opt_check
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: D2

`mb_opt_check` only requires `a + max(q+e, q2+e2) <= 127`. In practice extz2 breaks once
`a + 2(q+e) >= 128`, and extd2 breaks once `(q+e)+(q2+e2)` is about 129 or more:
```
$MB map -O 12,112 -E 2,1 $IDX reads.fa  ->  19M1I84M2I34M4D9M   NM:i:11  AS:i:202 ms:i:210
$MB map -O 12,120 -E 2,1 $IDX reads.fa  ->  20S20D56M1I1M2I2D1M1D1I2M...  NM:i:132 AS:i:298 ms:i:112
```
**Fix:** tighten the check to `a + 2*(q+e) <= 127` and `(q+e)+(q2+e2) <= 127`.
**Rust:** such options are rejected (DECISIONS D23).

### MINIBWA-B040: Out-of-range thread, k-mer and `fastmap` options cause memory errors
- Type: validation (CWE-1284)
- Effect: memory-error
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: sanitizer
- Location: map-main.c:41, 132; bwt.c:257, 397; fastmap.c:118
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: D3

```
map -t 0           ->  heap-buffer-overflow map-main.c:41 in worker_for_se_batch
map -t -1          ->  calloc-overflow map-main.c:132 in worker_pipeline
map -k 0           ->  heap-buffer-overflow bwt.c:397 in mb_bwt_smem_batch
fastmap -l 0       ->  heap-buffer-overflow bwt.c:257 in mb_bwt_back
fastmap -w -1      ->  calloc-overflow fastmap.c:118 in main_fastmap
```
**Fix:** validate these values.
**Rust:** these values are rejected (DECISIONS D30).

### MINIBWA-B041: An empty reference builds an index that `map` reads through a wild pointer
- Type: integer (CWE-191)
- Effect: memory-read
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: possible
- Evidence: sanitizer
- Location: bwt.c:164, seek_block; mb_bwt_cache
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 14)
- Port: fixed
- Disclosure: public
- Old ID: D4

```
printf '>e\n\n>f\n' > allempty.fa
$ASAN index allempty.fa ae      # exit 0
$ASAN map ae reads.fq           # AddressSanitizer in seek_block bwt.c:164
                                #   <- mb_bwt_rank2a <- mb_bwt_extend <- mb_bwt_count_kmer <- mb_idx_load
```
With `seq_len == 0`, `mb_bwt_cache` calls rank with `k-1` wrapped around. `index -l` on an empty
FASTA instead divides by zero (`bwtgen.c:371`). **Fix:** reject an empty reference in
`main_index`.
**Rust:** rejects it with an error.

### MINIBWA-B042: A final lone `\r`, or `>` at the end of the file, is parsed differently depending on file size
- Type: logic
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: kseq.h, ks_getuntil2
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: D5

`ks_getuntil2` sets `is_eof` only after a short read. When the input length is an exact multiple
of the 16 KiB buffer, the last line is parsed differently from any other length:
```
# same layout: ">pad\n<seq>\n>last\n<222bp>\n\r"
k16384.fa (16384 bytes): last record is 222 bp   (the \r is trimmed)
k16383.fa (16383 bytes): last record is 223 bp   (the \r is kept as a base)
```
A `>` as the last byte likewise gives an extra empty record (reads) or a zero-length contig with
an empty name (index) only at these sizes.
**Rust:** gives the "not a multiple of 16 KiB" result whatever the size (DECISIONS D17).

### MINIBWA-B043: Two-piece gap model reports wrong scores when the second piece is never cheaper
- Type: logic
- Effect: wrong-result
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: align.c:373
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 7)
- Port: fixed
- Old ID: D7

`align.c:373` uses the single-affine kernel only when `q == q2 && e == e2`. Otherwise it calls
`ksw_extd2_sse`, which gives wrong scores when, after its internal swap, `e <= e2`, i.e. when the
second piece is never cheaper and the model is really single-affine. The CIGARs are right; AS is
too low:
```
read 22M1I26M5D21M4I76M:   -O 12 -E 1        ->  AS:i:244   (correct: 290 - 13 - 17 - 16)
                           -O 12,23 -E 1,2   ->  AS:i:241   (same CIGAR, same costs)
                           -O 12,40 -E 1,3   ->  AS:i:238
```
minimap2 rejects such settings. **Fix:** use the single-affine kernel with the cheaper pair
whenever that pair's extension is ≤ the other's.
**Rust:** fixed this way (DECISIONS D27).

### MINIBWA-B044: A malformed reference FASTQ silently truncates the index
- Type: error-handling
- Effect: false-success
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: l2b_import
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: D8

`l2b_import` stops at the first record that kseq rejects (-2), writes the contigs read so far,
and exits 0. With c2's quality shorter than its sequence, the index holds only c1 (`n_ctg=1`,
300 bp) and c2/c3 are silently missing.
**Rust:** fails with an error (DECISIONS D29).

### MINIBWA-B045: Reads that span the junction of two adjacent contigs are unmapped
- Type: logic
- Effect: wrong-result
- Trigger: rare-valid-input
- Input: user
- Severity: medium
- Security: no
- Evidence: reproduced
- Location: mb_seed_intv, process_batch
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/61
- Port: fixed
- Old ID: D9

Two random 3 kb contigs `c1`, `c2`; reads made of the last x bp of c1 + the first 150-x bp of c2:
```
j30 / j75 / j120   ->  flag 4, unmapped (x = 30, 75, 120)
ctl (inside c1)    ->  150M
```
The SMEM covers the whole read in the concatenated text and occurs once. `mb_seed_intv` only
re-seeds SMEMs with more occurrences, and `process_batch` drops any occurrence that crosses a
contig (`l2b_intv2cid < 0`), so the read has no anchors at all. With one mismatch at the junction
the same read maps as primary + supplementary.
**Rust:** fixed by splitting boundary-crossing occurrences into per-contig anchors (DECISIONS
D22): j120 → `c1 120M30S` + supplementary `c2 120H30M`.

### MINIBWA-B046: `mb_align1_inv` uses linear instead of log gap costs for long reads
- Type: logic
- Effect: wrong-result
- Trigger: option
- Input: option
- Severity: medium
- Security: no
- Evidence: read
- Location: align.c, mb_align1_inv
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: D10

`mb_align1_inv` passes `mb_is_sr_mode(...)` as `log_gap` to `mb_update_extra`, while `mb_align1`
passes `!is_sr`; minimap2 passes "not short-read". Inversion hits in long-read mode therefore get
a different `dp_max`.
**Rust:** fixed (DECISIONS D26).

### MINIBWA-B047: `-E 0`, `-E x,0` and `-A 0` divide by zero
- Type: integer (CWE-369)
- Effect: crash
- Trigger: invalid-option
- Input: option
- Severity: low
- Security: no
- Evidence: read
- Location: unknown
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: https://github.com/lh3/minibwa/issues/77 (bug 10 and 11)
- Port: fixed
- Old ID: DECISIONS D24

Upstream divides by `e`, `e2` and `a`. This is undefined behaviour and gives SIGFPE on x86; it only appears
to work on arm64. Issue 77 has reproductions.
**Rust:** these values are rejected (DECISIONS D24).

### MINIBWA-B048: `mb_pestat` continues with NaN statistics when no distances are in range
- Type: numeric
- Effect: unknown
- Trigger: rare-valid-input
- Input: user
- Severity: unknown
- Security: no
- Evidence: read
- Location: pe.c, mb_pestat
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: DECISIONS D9

**Rust:** the orientation is marked as failed (DECISIONS D9).

### MINIBWA-B049: A damaged raw BWT gives an `.mbw` with unset suffix array samples and exit status 0
- Type: validation
- Effect: false-success
- Trigger: malformed-file
- Input: database
- Severity: medium
- Security: no
- Evidence: read
- Location: mb_bwt_gen_sa
- Upstream: found in 18bd00aaa868; latest checked: 18bd00aaa868 (2026-12-31); reported: unknown
- Port: fixed
- Old ID: DECISIONS D40

The counts are recomputed from the damaged body, so they look consistent. Upstream later hangs on such an index.
**Rust:** fails with an error (DECISIONS D40).
