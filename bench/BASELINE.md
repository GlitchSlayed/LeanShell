# LeanShell Baseline Metrics

This document records the upstream Wisp performance baselines and LeanShell budget ceilings established in **Phase 0**.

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
