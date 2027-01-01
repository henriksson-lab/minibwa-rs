# Deviations from upstream minibwa

- Format: 1
- Upstream: minibwa 0.7-r429, commit 18bd00aaa868
- Audited: 2026-12-26, 7 rounds
- Not covered: unknown

Intended differences that are not due to upstream bugs; those are in [UPSTREAM_BUGS.md](UPSTREAM_BUGS.md).
The fields are explained in `INSTR_BUGS.md`, which is shared by our translations and not part of this repo. Old IDs refer to [DECISIONS.md](DECISIONS.md),
which has the reasons and alternatives.

### MINIBWA-D001: Unknown `mem` options give a warning
- Reason: safety
- Output: none
- Upstream: ignores them silently
- Here: ignores them, with a warning on stderr
- Old ID: D12

### MINIBWA-D002: Closed standard output is an error
- Reason: portability
- Output: none
- Upstream: killed by SIGPIPE, without a message
- Here: exits 1 with a message
- Old ID: D14

### MINIBWA-D003: `bench -b 2a` checksums differ
- Reason: safety
- Output: content
- Upstream: `rank2a` returns garbage when called with `k > l` within a block
- Here: swaps `k` and `l`
- Old ID: D19

### MINIBWA-D004: Number of threads is capped
- Reason: performance
- Output: none
- Upstream: starts as many threads as requested
- Here: `index`, `genbwt`, `map` and `mem` use at most the available parallelism
- Old ID: D28, D33

Batching in `map` and `mem` still uses the requested `-t`, so output is the same for every `-t`.

### MINIBWA-D005: Trailing bytes after a valid gzip stream
- Reason: safety
- Output: content
- Upstream: prints all records and exits 0
- Here: exits 1 if the trailing bytes start with a gzip magic; records of the batch being read are not printed
- Old ID: D35

### MINIBWA-D006: Stricter input checks with the feature `validateinput`
- Reason: safety
- Output: none
- Upstream: accepts malformed `-I` values, FASTQ records without a `+` line, and damage inside the BWT body
- Here: rejects them if the feature is on; parses `-I` and FASTQ like upstream if it is off
- Old ID: D1, D13, D16

Without the feature, damage inside the BWT body can cause a panic while loading, but not undefined behaviour.

### MINIBWA-D007: SIMD is chosen at run time on x86
- Reason: portability
- Output: none
- Upstream: chosen when compiling
- Here: SSE4.1 and popcnt are used if the CPU has them
- Old ID: D42, D43, D44

On 32-bit x86, SSE4.1 is still chosen when compiling.

### MINIBWA-D008: No fused multiply-add
- Reason: precision
- Output: numeric
- Upstream: Apple clang fuses `a*b+c` on arm64 by default
- Here: never fused, as in upstream builds by GCC with `-std=c99` or with `-ffp-contract=off`
- Old ID: Parity caveat, round 6

This shifts `ms:i` of long reads, and through it MAPQ, by 1 for rare gap combinations.
