# LeanShell Baseline Metrics

The first table records **Phase 0** targets and historical Wisp reference values, not current LeanShell runtime results. The artifact and headless checks below measure different things. Confirm idle cost and latency on Windows before publishing runtime claims.

## Performance Budgets & Baselines

| Metric | Upstream Baseline (Wisp 0.2.0) | LeanShell Budget Ceiling | Unit |
| :--- | :--- | :--- | :--- |
| **Idle RAM (Private Memory)** | ~19.4 – 20.2 MB | <= 22.2 MB (Baseline + 10%) | MB |
| **Idle RAM (Working Set)** | ~67.6 – 71.8 MB | <= 80.0 MB | MB |
| **Idle CPU (Dock Hidden)** | 0% (0 ms CPU over 10 s) | ~0% | % / ms |
| **Idle Wakeups / sec (Dock Hidden)** | 0 wakeups | 0 wakeups (measured over 60 s) | wakeups/s |
| **Shortcut → Launcher Drawn** | 9 – 15 ms (p90: 15 – 18 ms) | <= 15 ms median | ms |
| **Typing → First Results** | 9 – 24 ms (p90: 18 – 37 ms) | <= 24 ms median | ms |
| **Typing → Results Settled** | 125 – 188 ms | <= 200 ms median | ms |
| **Binary Size (Direct2D Backend)** | ~0.8 – 1.5 MB | < 3.0 MB | MB |
| **GPU Usage (Idle, Direct2D)** | 0% | 0% | % |
| **Threads (Idle)** | 14 – 18 threads | <= 20 threads | count |

## LeanShell release artifact check · 2026-12-16

Side-by-side release builds in separate target directories, Rust 1.99.1, Windows x64 GNU target, MinGW-w64 GCC 14 POSIX and GNU Binutils 2.44. These are on-disk sizes of stripped PE executables, **not** RAM, startup or idle measurements. They need not match MSVC release sizes.

| Binary | [Base](https://github.com/GlitchSlayed/LeanShell/commit/abfe37f9f06372c6e57689d2f30da01e5a1a2068) | [Preview + search](https://github.com/GlitchSlayed/LeanShell/commit/5251b49234047a406d1a0438a95fe2ecaa22830c) | Change |
| --- | ---: | ---: | ---: |
| `leanshell.exe` | 2,663,936 bytes | 2,675,200 bytes | +11,264 bytes |
| `leanshell-settings.exe` | 1,393,606 bytes | 1,393,550 bytes | −56 bytes |

Reproduce with `cargo build --locked --target x86_64-pc-windows-gnu --release -p leanshell -p leanshell-settings`. Ensure the matching MinGW resource compiler is on PATH. Check the build output for resource warnings, inspect the PE subsystem and `.rsrc` section, and compare exact file lengths. The shell stays under the 3 MB budget in these builds. A native Windows test remains necessary for runtime budgets.

At the [incremental dock checkpoint](https://github.com/GlitchSlayed/LeanShell/commit/03fb693769f3eb25c71c20549d633cee23792721), the same build produced a 2,700,288-byte shell, 1,393,538-byte Settings app and 3,011,028-byte setup executable. The 3 MB ceiling is for the shell, not the installer that embeds both programs. The setup archive contained both matching executables, the README and the license. No binaries were run for this size check.

The [calendar and icon checkpoint](https://github.com/GlitchSlayed/LeanShell/commit/a8e544b8f302d8933f18b785d7a33dfcb3df45c1) produced a 2,743,808-byte shell, 1,393,550-byte Settings app and 3,034,592-byte installer. All three had Windows resource sections. The four embedded setup entries matched the build outputs and source documents byte for byte. This checks packaging only, not installation or execution.

## Reference Hardware Baseline (Wisp 0.2.0 Reference)
- **CPU:** 12th Gen Intel(R) Core(TM) i5-12500H
- **Memory:** 16 GB RAM
- **OS:** Windows 11 Home Single Language (build 26300)
- **Display:** 144 Hz

## Local VM Testing Baseline Environment
- **Host:** Fedora Linux 45 Workstation, Intel Core i7-1360P, 32 GB RAM, KVM
- **Guest VM:** Windows 11 Pro (build 26100.9457), 4 vCPUs, 8 GB RAM, VirtIO graphics (2560×1600)
- **Base Snapshot:** `clean-install`

## Settings layout check · 2026-12-16

A headless Linux check compared the [keyboard-focus revision](https://github.com/GlitchSlayed/LeanShell/commit/f8000072080d6b48b72de79cf70ae0a4b327351e) with [reusable label buffers](https://github.com/GlitchSlayed/LeanShell/commit/ed6175145a1002b75723881dca236dc36ca554f1). The standalone x64 GNU release build of Settings went from 1,404,834 to 1,409,192 bytes (+4,358). It now uses the workspace's existing text helpers, without adding any third-party dependencies.

The development fixture used Rust 1.99.1, one test thread, the Settings page and onboarding layout functions, and no-op drawing calls at 920 × 520 logical units. It drew all six pages and three onboarding steps, warming each once, then repeating each 100 times. The search fixture included two extra folder names and a draft with accented and supplementary characters. Labels and rectangles matched across 290 text calls, excluding the former trailing NUL.

Counting calls to the Rust allocator and reallocator during those 900 warmed layouts gave **73,000 before and 0 after**. The new path retains capacity for the largest label seen. This does not measure all allocations in Settings: it excludes window creation, first-use growth, actual DirectWrite, graphics drivers, input and configuration I/O. It is not evidence of a Windows CPU, memory or frame-rate improvement.

Run `cargo test --locked -p leanshell-render text::` and `cargo test --locked -p leanshell-core viewport::` for the reusable helpers. These unit tests do not rerun the allocation experiment. See the [native Settings checklist](../docs/vm-testing.md#native-settings-not-part-of-the-preview) for the Windows checks.

## Dock geometry and release check · 2026-12-16

Run `cargo test --locked -p leanshell-core --test dock_geometry -- --nocapture` on any supported Rust host. The [fixture](../core/tests/dock_geometry.rs) supplies synthetic handles and screen dimensions. It checks app slots against status controls, follows each notification page in host order, and navigates window lists down to a single visible row.

- **328,708** app and status centers at 96–192 DPI, covering 720–3840 physical pixels on the main axis and three icon scales.
- **2,880** window-picker placements across all panel edges, including negative coordinates and 96–288 DPI. Each case checks that changing pages does not move the footer.
- **92,450** tray icon centers and **26,328** window-list row centers at 96–288 DPI, including the pager and short final pages.

These are layout checks, not measured mouse latency, CPU time or native Windows behavior. The [full-shell checklist](../docs/vm-testing.md#full-shell-tests-are-separate) covers real routing and anchor placement separately.

The [portable dock checkpoint](https://github.com/GlitchSlayed/LeanShell/commit/6dc900b1c21d293f83562b5fa2bdc780396e7804) cross-built with the Windows x64 GNU toolchain above. The shell was 2,759,680 bytes, Settings 1,409,427 bytes and setup 3,050,976 bytes. All three had resource sections. The two executables, `LICENSE` and `README.md` in the embedded archive matched the build outputs and source documents byte for byte. This did not run the installer.

## Window identity and launcher contrast · 2026-12-16

The [window identity checkpoint](https://github.com/GlitchSlayed/LeanShell/commit/074a8049f09a3220eb48fbd4063cd88516c67cfd) produced Windows x64 GNU binaries of 2,762,752 bytes (shell), 1,434,379 (Settings) and 3,065,312 (setup). All had native resource sections. Both executables and the two documents in the embedded archive matched their inputs exactly. The installer was not run.

Run `cargo test --locked -p leanshell-render color::tests` for the portable row checks. Each of **69,632** synthetic fills combines a light or dark base, 256 gray samples or 4,096 RGB grid samples, and eight alpha values. The gray and RGB sets overlap. Each case checks normal and selected rows, including both regular and matched title text.

A separate Linux comparison of the previous and updated native palette calculations added both opaque and translucent modes. On the default opaque light theme, selected-row matches rose from **3.10:1 to 4.79:1**. Both title inks reached 4.5:1 across the 278,528 nominal row samples. This calculation uses [sRGB relative luminance](https://www.w3.org/TR/WCAG22/#dfn-relative-luminance) with the theme tint as the backdrop estimate. It does not sample real wallpaper, display output, antialiasing, secondary text or other controls.

## Visible launcher layouts · 2026-12-16

Run `cargo test --locked -p leanshell-render text::tests` for the [cache and scroll tests](../render/src/text.rs). With eight visible titles, the initial frame builds eight layouts. Each of the next 40 one-row scrolls builds **one** more. The cases also cover changing size, UTF-16 ranges and failure during a replacement.

A separate Linux probe compared the title loops with [the previous cache](https://github.com/GlitchSlayed/LeanShell/commit/499f2c496c50337b45d27d9f04ef29201e4b0530). A fake DirectWrite factory recorded the inputs to shaping and styling. After warmup, scrolling eight visible rows over 64 equal-sized Unicode titles with two highlight ranges per title for 1,000 steps took **8,000 → 1,000** layout requests and **32,000 → 0** Rust allocation/reallocation calls in the title loop. Hashes of the layout inputs matched for 11,001 frames including a further 10,000 mixed scroll, resize and text changes. Real DirectWrite can allocate on a miss. Neither the unit tests nor this probe measure Windows frame time or total renderer allocations.

## Surface refresh work · 2026-12-16

These are **calls to test doubles**, not Windows timings or measured power savings. A Linux harness ran 3,600 separate steady-state reads with all providers available, the same values each time, no concurrent actions and no queue coalescing. The [previous reader](https://github.com/GlitchSlayed/LeanShell/blob/4c01b52ae48c429183f0a65b4fbf878c6708e0fe/src/commands/mod.rs#L406-L423) called ten top-level functions each time. The [new reader](../src/commands/mod.rs) selects them from the [surface parts](../src/surface/mod.rs).

| Requested state | Functions per read | Total calls | Window enumerations |
| --- | ---: | ---: | ---: |
| Full launcher, before and after | 10 | 36,000 | 3,600 |
| [Now](../src/surface/now.toml): Wi-Fi, Bluetooth, master audio, media, battery | 5 | 18,000 | 0 |
| [Sound](../src/surface/sound.toml): master audio, media, mixer, outputs | 4 | 14,400 | 0 |

The other full-read functions are Night Light, color mode and the open-window list. A function can make several OS calls. The table excludes icon decoding and control actions. A queued full refresh or an action still requests the complete snapshot. Leaving a live device panel refreshes the launcher once. The dedicated Wi-Fi and Bluetooth panels keep their own workers.

Run `cargo test --locked -p leanshell-core command::refresh` for all 262,144 ordered pairs of request sets and `cargo test --locked -p leanshell-core icons::tests` for independent window and mixer icon lifetimes. On Windows, `cargo test --locked -p leanshell time_and_device_work_follow_the_visible_controls` checks the actual built-in TOML files. Use the [VM checklist](../docs/vm-testing.md) for behavior that needs real devices.

### Dedicated Wi-Fi and Bluetooth lists

A Linux harness compared [the previous radio view](https://github.com/GlitchSlayed/LeanShell/commit/c35ae0c4c7078f5fbd3c27436dc4a4ee9b7b88e4) and the [current worker](../src/surface/radios.rs) with a synthetic clock. It called the visible panel timer once per simulated second for an hour and immediately delivered each mock completion. Both versions requested 360 scan jobs and 1,440 ordinary reads. No real adapter or Windows desktop was used.

| Fixture | Previous widget-list rebuilds | New |
| --- | ---: | ---: |
| One never-changing Wi-Fi snapshot | 5,400 | 1 |
| One signal value for each ten-minute interval | 5,400 | 6 |
| 10,000 further wakes without a reply or a state change | 10,000 | 0 |

The first two rows include the initial reply. These counts measure list reconstruction, **not** paints, system calls, processor utilization or battery life. The read schedule does not change. A real provider can return different values at every read. The tests in `src/surface/radios.rs` also cover a dropped sender, a delayed reply after a timeout, external power changes and active selection. In Windows, verify that a Bluetooth list with no paired devices stays steady as background reads finish and that newly visible devices still appear.
