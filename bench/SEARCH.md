# Launcher search: portable comparison

Measured on 2026-12-16 in an x86-64 Linux cloud build with Rust 1.100.1. This is **core search only**, not a Windows desktop measurement. The results do not establish launch-to-paint, indexing, idle CPU, memory or frame budgets.

Base: `abfe37f`. Candidate: the bounded selector in `core/src/search.rs`, reached by both the Windows adapter and the portable model. Unlike the previous full stable sort, it retains at most 40 app results (or the configured recent count), constructs highlight ranges only when a result enters that list, and uses the matcher's reusable character buffer. Equal scores retain input order. No additional process, worker, timer or dependency.

| Synthetic apps | Query group | Before (µs) | After (µs) | p95 before → after (µs) | Output fingerprint |
|---:|---|---:|---:|---:|---|
| 256 | Broad | 72.16 | 37.17 | 99.53 → 49.00 | `b78b0da56fde9eff` |
| 256 | Specific | 24.47 | 14.38 | 39.18 → 25.51 | `7b63ebe0c4900c77` |
| 256 | Unicode | 24.21 | 15.41 | 34.97 → 23.80 | `b29c27c215550973` |
| 256 | Mixed | 14.94 | 8.96 | 23.12 → 12.11 | `9436e73b34db7895` |
| 4,096 | Broad | 1,093.57 | 372.35 | 1,497.07 → 481.92 | `47615eabb7d426f0` |
| 4,096 | Specific | 456.66 | 235.91 | 662.38 → 367.32 | `dbbd8daf828775d9` |
| 4,096 | Unicode | 422.16 | 226.55 | 598.38 → 290.22 | `cebfc616e78716ab` |
| 4,096 | Mixed | 254.96 | 142.28 | 349.09 → 236.81 | `1b298400bddb8014` |

## Reproduce

1. Use two clean worktrees: base and candidate. Copy only `core/examples/search_bench.rs` into the base. Use separate Cargo target directories, the same compiler for both, and the same release profile and lockfile.
2. In each, run `cargo build --locked --release --package leanshell-core --example search_bench`. Time the built executable, not Cargo. Alternate base/candidate and candidate/base for six pairs on the same logical CPU (here: `taskset -c 5 target/release/examples/search_bench`).
3. Each run warms each group five times and measures 31 batches of eight queries. A sample is elapsed time divided by eight. Columns are the median across six runs of each run's median or nearest-rank p95 **batch mean**, not percentiles of individual keypresses. The shared host can be noisy. Compare local paired runs rather than treating the table as an absolute threshold.
4. The fingerprint covers ordered result counts, kinds, titles, icon identities and highlight ranges. All eight matched the base in every pair. Compare within the same Rust version; the hash is not a stable serialization format or a correctness proof. Run the portable regression suite as well.

See [reference notes](../docs/shell-references.md) for the distinction between precomputation, candidate work and rendered latency.
