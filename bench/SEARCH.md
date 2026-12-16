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

## File candidate ranking

Measured separately on 2026-12-16, x86-64 Linux, pinned Rust 1.99.1. The [portable baseline](https://github.com/GlitchSlayed/LeanShell/commit/607053d320f6e48d3e671ff698f6b08c222fe2ec) already contains the cross-platform path and exclusion fixes. This comparison changes only candidate selection and when paths, highlights and icon keys are built. It does not time disk access, Windows Search, Everything, icon loading or paint.

| Rows | Result limit | Before (µs) | Bounded (µs) | p95 before → bounded (µs) | Output fingerprint |
|---:|---:|---:|---:|---:|---|
| 100 | 5 | 49.75 | 9.02 | 66.25 → 14.05 | `92f5183d93788bd5` |
| 100 | 30 | 49.31 | 22.28 | 67.59 → 36.06 | `b5a2a2bc176c63ad` |
| 500 | 5 | 257.35 | 31.84 | 400.84 → 43.68 | `92f5183d93788bd5` |
| 500 | 30 | 251.04 | 57.02 | 297.56 → 70.15 | `1fae3619e646334c` |

Build each revision with `cargo build --locked --release -p leanshell-core --example file_search_bench`. Run the two binaries in the same six alternating pairs as above. Each group has five warmups and 51 timed batches of eight queries, using one synthetic provider pass and the default exclusion list. The p95 column is the median of the six runs' nearest-rank p95 **batch means**. Each per-query time is a batch mean; the median columns aggregate the six run medians. Fingerprints include complete ordered names, paths, file/folder flags, icon keys and UTF-16 highlight ranges. All four matched in every pair. Multiple passes, partial rows and profile boundaries are covered separately by `cargo test --locked -p leanshell-core file_search::tests`.

## Offline-provider regression check

When the index is unavailable, the worker previously sent an empty result and still waited for the 80 ms second-pass debounce before scanning profile folders. In a Linux simulation of the worker's control flow, the index stub always failed to open and a temporary profile contained one matching file. The median of seven requests was 80.47 ms before and 0.055 ms after the change. This is a check that the **artificial wait is no longer on the offline path**, not a prediction of Windows or real-drive search latency. The normal second pass still waits for typing to pause when an index session exists.

For a Windows check use a disposable guest where the index is already unavailable, without changing services. Verify a unique test document appears in a file-only query, a no-match query clears the waiting row, and erasing a query while scanning doesn't bring back stale results. The [fallback tests](../src/files/fallback.rs) use temporary folders only.

## Command matching

The [Settings page and window matchers](../core/src/command/matching.rs) do not open any settings or call Windows. Settings keeps only the best three pages. The `w ` prefix check borrows the query, and the window matcher reuses a text buffer for ASCII titles while preserving full-string Unicode case conversion.

A paired Rust 1.99.1 Linux check against [the previous matcher](https://github.com/GlitchSlayed/LeanShell/commit/00c60da450bbdeba82c998902bee05d2e7562615) returned identical ordered results for 7,189 queries over all 41 Settings pages and 1,156 filters over 160 synthetic windows. Queries included mixed case, multiple words, punctuation and Unicode. A counting allocator measured these **isolated** no-match cases, with inputs prepared before counting:

| Fixture | Previous allocation/reallocation calls | New |
| --- | ---: | ---: |
| 1,000 Settings lookups for `nonesuch` | 95,000 | 0 |
| 100 filters for `nonesuch`, each over 100 ASCII window titles | 30,100 | 300 |

The window fixture used `Project {i} - editor` and `Tool.exe`; results were empty, so this excludes constructing matching action rows, UI layout and drawing. These aren't end-to-end Windows timings. Run `cargo test --locked -p leanshell-core command::matching` for ranking, case handling and query routing.

## Merging late file results

[SearchRows](../core/src/search/rows.rs) owns one list. It moves the file segment when apps or commands refresh and replaces just that segment when new hits arrive. Opening a surface cancels the active file request immediately.

A Rust 1.99.1 Linux fixture built 20 app actions and a trailing web action, inserted five file hits, then replaced them with twelve. Repeated 100 times, all 300 ordered row sets matched the [previous implementation](https://github.com/GlitchSlayed/LeanShell/commit/9af955bf8bda1f5b4567aeb630135909e292d442), including paths, actions, icon keys and highlights. Counting only calls to allocate or reallocate **during the merge**, the previous code made 45,700 calls. The new one made 100 when the original vector was shrunk to 21 slots, or zero when it already had room for 33. This excludes creating the inputs, provider calls and drawing.

Run `cargo test --locked -p leanshell-core search::rows` for move-only rows, 4,096 mixed updates, display caps and selection visibility. In a headless launcher check with four visible slots, selecting the web row and then removing five intervening hits left the previous list scrolled to row two even though just two rows remained. The updated viewport shows both, with the web row still selected.

## Launcher command suggestions

On Rust 1.99.1 (Linux), a headless fixture compared the [previous command matcher](https://github.com/GlitchSlayed/LeanShell/commit/3821d40e7706f391dba29cd6fad10181a19441c1) with the borrowed-query and lazy-label path. It supplied synthetic audio, media, radio and theme states; time and hibernation providers were stand-ins. No device commands ran. Window-list routing was stubbed; see the separate window-filter check above.

The fixture compared complete ordered command rows for 20,862 cases per channel, including title, action, glyph, drill-down and highlights. Both channels matched the prior cases. Separate checks covered the new `lean shell settings` spelling, `leanshell settings` on Nightly, the existing legacy alias and very large volume increments.

| Query with a media session and audio device available | Prior allocator calls per 1,000 searches | New |
| --- | ---: | ---: |
| `nonesuch` | 29,000 | 0 |
| `a bogus name` | 22,000 | 0 |
| `media` | 35,000 | 8,000 |
| `vol 43` | 28,000 | 5,000 |

For `hi`, the previous path asked about hibernation every time even though power commands need three characters. The new path made no capability calls. These counts cover only command suggestions, not app ranking, file search, drawing, Windows API costs or user-visible latency. Run `cargo test --locked -p leanshell-core command::matching` for the portable routing and tokenization checks.

## Panel, city and device filters

Against [the previous build](https://github.com/GlitchSlayed/LeanShell/commit/ac9dc31b9ef1cc1229e31ad59c4d5068ba8445c4), an optimized Linux x86-64 harness with Rust 1.99.1 counted Rust allocations and reallocations in the match or sort call only. Input construction, Windows APIs and drawing were excluded. These are **not** elapsed times, peak memory or desktop benchmarks.

| Input | Before | After |
| --- | ---: | ---: |
| 11 city prefixes over 144 bundled zones (229 aliases) | 2,507 | 10 |
| Sort and combine 64 synthetic Wi-Fi entries | 767 | 5 |
| Sort and combine 64 synthetic Bluetooth entries | 1,026 | 6 |

The city fixture used the [bundled English names](../src/commands/time/english_cities.rs), no localized Windows data, and the prefixes `sa an ma new to lo de ba ber in undefined`. Both versions returned the same 24 ordered rows across the 11 queries. The comparison also checked 13,093 inputs with localized names, mixed case and missed prefixes, plus 4,000 generated device lists. When sorting, connection status and Wi-Fi signal still come first. When filtering time zones, the first matching local name still wins over an English alias; equal-length names keep zone order.

For the device allocation rows, generate entries for `i = 0..64` in that order. Set `k = ((i * 131) ^ (19 * 7919)) % 64`, where `^` denotes XOR. Use `Access point {k:04}`, connected when `(k + 19) % 37 == 0`. Wi-Fi signal is absent for `(k + 19) % 13 == 0`, otherwise `(k + 57) % 101`. Use distinct Bluetooth IDs and no shared containers. Count allocator calls inside [sorted](../src/commands/wifi.rs) and [model](../src/commands/bluetooth.rs), not while building the input. Allocation patterns can vary by toolchain.

Run `cargo test --locked -p leanshell-core command::matching` for Unicode, long filters, alias priority and tie cases. In Windows, check a localized city, a saved Wi-Fi entry with no signal and two Bluetooth devices with the same display name. No connection or pairing is needed.

## File icon residency

The [file worker](../src/files.rs) now budgets 512 [icon keys](../core/src/icons/files.rs) across file types and individual paths. It protects the current page and retires the least recently used page’s remaining keys on demand. The launcher drops just those pixels and bitmaps. Row text still arrives before icon lookup. A type that has aged out may need another lookup later.

A Linux x86-64 harness on Rust 1.99.1 exercised the worker’s send path and the launcher’s result handler against [the previous version](https://github.com/GlitchSlayed/LeanShell/commit/86b5cd97f17d778aec9c61ba5c7b054f767a1238). It used 360 pages of 29 new icons plus one shared type per page, then simulated hiding the launcher. Both runs made 10,441 fake icon lookups per case. These are **counts**, not a measurement of Windows memory, speed or GPU usage. The table samples the UI cache after draining each page, not in-flight messages.

| Synthetic keys | Largest page-end cache, before → after | File keys after hiding, before → after | Unrelated app bitmaps kept out of 257, before → after |
| --- | ---: | ---: | ---: |
| Per-shortcut paths | 10,441 → 494 | 1 → 494 | 0 → 257 |
| Distinct extensions | 10,441 → 494 | 10,441 → 494 | 257 → 257 |

The same harness cancelled 1,200 batches during lookup and reused the last delivered key without a second read. Run `cargo test --locked -p leanshell-core icons::files` for portable mixed-page pressure, retry, cancellation and rollover tests. Native icon production and display still need Windows verification.

## Offline profile fallback

If neither index is available, [the shallow scan](../src/files/fallback.rs) takes turns across Desktop, Documents, Downloads, Pictures, Videos and Music. It skips excluded roots before opening them. Each turn reads at most 16 entries per folder. The overall cap is still 100 **matching candidates**, not 100 directory reads. Eligible folders may now be open together. Since [directory order is not a timestamp](https://doc.rust-lang.org/std/fs/fn.read_dir.html), this path favors exact names, then exact stems, instead of giving earlier entries an assumed recency bonus. The indexed providers retain their existing ordering rules.

A Rust 1.99.1 Linux fixture put 164 files named `Old-notes-report-{i}.tmp` on a temporary Desktop and one `Report-{folder}.md` in each other folder, plus `Documents/Report.pdf`. For `report`, [the prior scan](https://github.com/GlitchSlayed/LeanShell/commit/45ae479803fbf56519dd2dfe374dccd2100a2d3c) filled every slot from Desktop. The new scan included all six folders and ranked the PDF first. This is a bounded fallback, not a guarantee of finding every file. Another 105 uncapped scans kept the same candidate paths, types and order, before ranking.

With 2,048 ASCII filenames in Documents and no matches, Rust allocation and reallocation calls during the scan fell from 6,160 to 4,114, or to 14 when Documents was excluded. These Linux counts include filesystem iteration, not Windows I/O timings. Run `cargo test --locked -p leanshell-core file_search` for ranking and exclusions, and `cargo test --locked -p leanshell files::fallback` on Windows for the temporary-folder tests.
