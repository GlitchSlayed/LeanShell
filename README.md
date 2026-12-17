![LeanShell: Rust, Win32, Direct2D](assets/leanshell-header.svg)

# LeanShell

LeanShell is an experimental **Windows 11 x64 desktop shell**. It puts a keyboard launcher, a dock or full-width panel, and window management in one native Rust application. The goal is a desktop that responds quickly when you need it and does little work when you don't.

[Preview](#try-the-launcher-without-installing) · [Recovery](#get-explorer-back) · [Build](#build-and-test) · [Search measurements](bench/SEARCH.md) · [Roadmap](ROADMAP.md)

> [!WARNING]
> **Normal startup replaces Explorer.** Running `leanshell.exe` without arguments can register it as the current user's sign-in shell and stop Explorer. It can also claim shortcuts, change desktop work areas and, with sufficient privileges, change machine-wide shell-host settings. Use a disposable Windows VM with a known-good snapshot. A nightly build or a separate config folder does **not** isolate these changes.

## Try the launcher without installing

Use a **fresh build of this source** in the VM, as a standard user. Older releases may ignore `--preview` and start the full shell. Do not try this flag on an existing install. From the repository root in PowerShell, with the [build prerequisites](#build-and-test) installed:

```powershell
if (-not (Test-Path .\src\preview.rs)) { throw "This checkout lacks the preview window." }
cargo run --locked --release -p leanshell --bin leanshell -- --preview
```

The **LeanShell Preview** window uses the launcher renderer with six sample apps. Try `vsc`, `wt`, `café` or `2+2`. Type `?report` to rank built-in sample files and a folder. `Report.pdf` should come first. A label such as **PDF** appears only when the entire extension fits, otherwise the file keeps its page icon. Use **Ctrl+A** to replace a sample query and **Shift+arrow** to select text. Use Up/Down or click a row, press **Enter** or **Tab** to change theme, and **Esc** to close.

Press **F2** to try the calendar without opening a live session. This sample always starts on **February 29, 2028 at 12:34**. Click dates or use the arrow keys and **Page Up/Down**. **Enter** switches between week and month, **Home** returns to the sample date, and **Tab** changes the theme. **F2** takes you back to your search with the selection intact.

Press **F3** for a mixer with four simulated channels. Click or drag a track, or choose a channel with **↑ / ↓** and adjust it with **← / →**. Click a speaker or press **Enter** to mute it. **Home** and **End** set the level to 0% and 100%. **F3** returns to search. The sample resets when closed and never reads or changes system audio.

Preview runs before normal startup. It doesn't register a shell, stop Explorer, change settings, install hooks or start a live index. Rows don't launch programs, execute commands or copy results. It tests the launcher, **not** the dock or shell takeover. See the [preview checklist](docs/vm-testing.md#non-installing-launcher-preview) for behavior to verify on Windows.

## Using the full shell

These controls apply to a normal session, **not** the preview.

| Start with | What it does |
| --- | --- |
| **Alt+Space** → `vsc` | Find an app by name or alias. |
| **Tab** or right-click a result | See more actions where available. For example, right-click a file to copy its path without opening it. **Esc** returns to the search. |
| `?invoice` | Search files and folders without app results. |
| `w code` | Find an open window by title without searching files. |
| `lean shell settings` | Find the LeanShell Settings action. The unspaced `leanshell settings` works too. |
| `sqrt(2) * 10` | Calculate locally. Press **Enter** to copy the answer. |
| Click the panel clock or search `now` | See this week above quick controls. Choose **Month** for the full grid. |
| Search `calendar` | Open directly in month view. The week starts on the day set in Windows. |
| **Alt+Tab** / **Win+Tab** | Switch windows or open Task View. Tab and the mouse wheel move across pages when windows outgrow the display. |
| **Win+Arrow** or drag to an edge | Snap a window. Automatic tiling is optional. |

In **Now**, adjust the **Volume** slider directly or open **Sound** to switch outputs and adjust individual apps. Choose **‹ Back to Now**, press **Esc**, or press **Backspace** with an empty filter to return from Sound, Wi-Fi or Bluetooth. Now keeps your date and filter, and returns to the same row if it still exists. Opening a panel directly from search skips this extra step. When entering a Wi-Fi password, the first **Esc** cancels the entry.

With the calendar focused and its filter empty, use **← / →** for a day, **↑ / ↓** for a week, **Page Up / Page Down** for a month and **Home** for today. **Enter** switches between week and month. **Tab** moves to other controls. The calendar shows local dates only, with no accounts or event sync.

A successful app launch clears the completed search, including the query behind an actions list. Dismissing the launcher instead keeps your draft selected for the next open. App ranking uses a local history of launch counts and times. If LeanShell can’t read that file, it keeps new activity in memory for the session and leaves the file alone.

Hover an app with several open windows to choose one. If the list is too tall, click **Next** at the bottom to see more or scroll over the list. The last page links back to the first. A left click on a window focuses it; a middle click asks it to close.

On short panels, extra promoted tray icons move into the chevron menu and return when there’s room. Use **Page Up/Down**, the wheel or the bottom arrow to page through a crowded tray.

Right-click the clock to start a **25-minute focus timer**, pause it or resume it. **Ctrl+wheel** over the clock adds or subtracts five minutes at a time, up to three hours. The countdown replaces the date, not the time. When it reads **Done**, right-click to dismiss it. There is no alarm or saved session.

The default dock follows the pointer's display and hides automatically. For a panel, set `display_mode = "panel"` and choose a `panel_edge`. Edit the existing keys in `%APPDATA%\leanshell\config.toml` or use **LeanShell Settings**. Nightly uses `%APPDATA%\leanshell-nightly\config.toml`. See the [default configuration](core/src/default-config.toml) for the available options.

Press **Ctrl+F** in Settings to find a control across all six pages. Try `panel edge`, `dark` or `wm_gap`. Use **↑/↓** and **Enter** to reveal a control without applying it. **Esc** returns to the previous page and scroll position.

**Appearance** previews the RGB color as you type. The outlined preset marks the saved value. Use `#RRGGBB` or `#RRGGBBAA` for a surface tint. Only Acrylic uses the opacity byte. Under **Window Manager**, clear the border color to use the Windows default.

In Settings, **Ctrl+Tab** and **Ctrl+Shift+Tab** cycle through pages. **Ctrl+1** through **Ctrl+6** jump to a page in sidebar order. Use **Page Up/Down** or **Home/End** to scroll outside a text field. Use **Tab** or **Shift+Tab** to focus ordinary controls and **Enter** to activate one. **Space** works on toggles and choices. While editing, **Enter** applies the text and **Esc** discards the draft. System actions such as shell registration are deliberately outside the tab order.

- **File search** can use a running Everything instance or the Windows Search index. Without an index, LeanShell checks the top level of Desktop, Documents, Downloads, Pictures, Videos and Music, taking turns between folders. It ranks up to 100 matching candidates, with exact names and file stems first.
- **Updates** are automatic by default in supported standalone stable installs. Set `auto_update = "off"` to turn off scheduled checks. Package-managed installs use their package manager.
- **Shell ownership** is separate from appearance. Choosing a panel, disabling the dock or setting an old `companion` value is not a safe preview mode.

## Get Explorer back

Before a full-shell test, save your work, take a VM snapshot and keep a copy of the matching executable in a known location. Don't move it while it's registered as the sign-in shell.

1. In a responsive session, press **Ctrl+Alt+Shift+Esc** for full recovery. If starting a new session, holding **Shift** as LeanShell starts requests its emergency fallback.
2. If the desktop is unavailable, use **Ctrl+Shift+Esc** to open Task Manager → **Run new task** and run the matching executable with `--restore-shell`. From PowerShell in the directory containing it:
   ```powershell
   .\leanshell.exe --restore-shell
   ```
3. Check that Explorer, Start, the taskbar and the desktop work area are back. Verify the sign-in shell and any machine-wide overrides against the snapshot. Recovery is best effort; the command can finish even if a restore step failed. Machine-wide changes may need administrator recovery.
4. If any state is uncertain, revert the disposable VM snapshot. Don't rely on closing the launcher or deleting the binary to uninstall a shell.

## Build and test

For the Windows binaries, use Windows 11 x64, Rust via rustup, the MSVC C++ desktop build tools and a Windows SDK. The [toolchain file](rust-toolchain.toml) selects Rust 1.99. These commands **build without starting the shell**:

```powershell
rustup toolchain install
cargo build --locked --release -p leanshell -p leanshell-settings
cargo test --locked --workspace
```

The shell and settings binaries are in `target\release\` with the default Cargo target directory. For full-shell installation tests only, the [release workflow](.github/workflows/release.yml) shows how to embed those binaries in the setup program. [Published releases](https://github.com/GlitchSlayed/LeanShell/releases) may differ from this checkout.

For portable development, no running Windows desktop is needed:

```sh
cargo fmt --all --check
cargo test --locked -p leanshell-core -p leanshell-render
cargo run --locked --release -p leanshell-core --example search_bench
```

The [search comparison](bench/SEARCH.md) times ranking against synthetic catalogues on Linux. For one broad-query workload with 4,096 apps, the median fell from **1.09 ms to 0.37 ms** per query, with matching output fingerprints. That measures one part of search. It does not measure keypress-to-paint latency, idle memory, CPU or GPU use on Windows. The [performance budgets](bench/BASELINE.md) are goals, not guarantees.

## Where the work lives

| Area | Responsibility |
| --- | --- |
| [core](core/) | Portable search, configuration, calculator and window-management policies. |
| [src](src/) · [platform-win](platform-win/) | Windows event loop, shell integration, indexing, input and recovery. |
| [render](render/) · [ui-d2d](ui-d2d/) | Layout primitives and Direct2D rendering. |
| [settings](settings/) · [setup](setup/) | Native settings and installation tools. |

The [roadmap](ROADMAP.md) separates the current launcher, shell and window controls from planned notification history, a native file index and richer taskbar integration. See the [shell implementation notes](docs/shell-references.md) for design comparisons and test ideas.

## Origins and license

LeanShell began as a fork of [Wisp](https://github.com/SumirSeth/wisp) by Sumir Seth. Wisp's launcher and dock are the starting point. LeanShell focuses on owning the Windows shell, managing windows and making recovery explicit. See [which upstream changes were adapted](docs/shell-references.md#wisp-changes-reviewed-separately).

[MIT license](LICENSE) · Copyright © 2026 Sumir Seth and LeanShell Contributors.
