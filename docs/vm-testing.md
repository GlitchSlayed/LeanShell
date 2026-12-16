# Test LeanShell in a disposable Windows 11 VM

These are manual checks, not claims that a release passed them. Use a disposable x64 Windows 11 guest and the VM console, not your daily Windows session. Testing the preview does not require a shell installation, a reboot, an elevated account or changes to the host.

## Prepare the guest

1. Start from an ordinary Explorer desktop. Save work and take a **powered-off, known-good snapshot** before changing the shell. Confirm that your hypervisor can restore it without guest sign-in. Keep the snapshot name, machine-specific paths and connection details outside the repository.
2. Build the [Windows targets](../README.md#build-and-test) in the guest. Copy the matching tested build to a stable, known location if you intend to test sign-in. Do not register a transient Cargo output path as a permanent shell.
3. Record the Windows build, Rust version, revision, channel, display scaling, monitor layout and whether the session is elevated. Keep the restore executable and [recovery instructions](../README.md#get-explorer-back) accessible even if the desktop is unavailable.

## Non-installing launcher preview

This is a verification checklist, not a record of a Windows test run. Use a disposable snapshot and **only a fresh binary built from source containing the preview guard**. Do not try this flag on an older install: a build that ignores unknown flags can still start the exclusive shell.

1. Start in an ordinary Explorer desktop, not an existing LeanShell session. Record Explorer's PID, desktop work area, the existing shell setting and whether LeanShell data files exist. Keep a known clipboard value.
2. From this checkout, build and run the [preview command](../README.md#try-the-launcher-without-installing). Expect a normal window that follows the display's DPI titled **LeanShell Preview**, not a taskbar replacement. Confirm the current desktop, Start menu, taskbar and Win shortcuts remain available. Confirm no unexpected children, network activity, registry or service writes from the preview process.
3. Try `vsc`, `wt`, `café` and `2+2`; verify the correct highlights and answer. `? personal.txt`, a URL and `> whoami` must not open, copy or execute anything. Enter and Tab only switch themes. Test click selection, Ctrl+A, Shift+Left/Right, Ctrl+Left/Right by word, Ctrl+Backspace/Delete, Home/End, Esc, the title-bar close button and Alt+F4. Ctrl+C, Ctrl+X and Ctrl+V must not access the clipboard.
4. Move between 100% and 150% displays in both directions. Check text, pointer hit testing, row edges, minimized/restore behavior and idleness with no input. Close one preview with another open; neither should affect the other. Confirm the clipboard, Explorer PID, work area, shell setting and LeanShell data files are unchanged after exit.
5. Test mixed arguments **only in the portable routing tests**, not by invoking potentially mutating commands. Confirm error/invalid paths return without invoking standard CLI dispatch. Run `cargo test --locked --package leanshell-core preview::tests` for the pure cases.

## Native Settings (not part of the preview)

Use the standalone Settings executable from this build in a disposable guest with a test profile. Settings can create and edit a configuration file. Do not change startup, shell registration, service or hook options for these checks.

- In the test profile, check that the first onboarding page makes clear that changes save immediately. Use a temporary malformed config and confirm Settings warns on every page, displays defaults, and does not overwrite the bad file. Restore the test config before continuing.
- From a scrolled page, press Ctrl+F. Search for `panel edge`, `dark`, `wm_gap` and a nonexistent term. Use the wheel, arrow keys and Enter. Confirm that selecting a result only reveals the control and that Escape restores the previous scroll position. Finding shell registration must not register a shell. Check that an unfinished text edit blocks finding without saving or discarding it.
- Cycle the six pages with Ctrl+Tab and Ctrl+Shift+Tab, or jump directly with Ctrl+1 through Ctrl+6. Outside a text field, test Page Up/Down, Home and End on short and long pages. Scroll to the end, maximize the window, and confirm both labels and hit areas realign. The onboarding pages should scroll too.
- Tab and Shift+Tab through ordinary controls. Confirm the focus ring follows the control, scrolls into view and vanishes when leaving the window. Use Enter on a field, Space on a toggle and Esc to cancel. A held key must not repeatedly toggle, delete adjacent exclusions or advance multiple steps. Check mouse scrolling does not snap back to old keyboard focus. Startup, shell registration, global shortcut capture, installation and bulk removal are not tab stops.
- On **Search**, type a folder name containing a supplementary character such as `build😀`. Check Left, Right, Delete and Backspace treat that character as one unit. Esc discards the draft. Enter adds one exclusion and keeps the field ready for another. Remove the test entry.
- Under **Appearance**, type a complete hex color. Confirm its solid chip changes without changing the saved outline. Esc should restore the previous chip. Check Acrylic with a tint such as `#00000080`, then compare Solid. Verify normal and selected launcher results in both themes with light and dark backgrounds behind the window. Highlighted characters must remain readable and retain the heavier weight. Check the border color independently.
- Enter an invalid color or remove `{query}` from the URL. Enter or clicking elsewhere must keep the draft editable, leave the saved value intact and show the reason next to the field. Esc restores the saved value. Merely focusing a field and leaving it unchanged must not rewrite the file. Check descriptions and errors stay clear of the input at 100% and 150% scaling.

## Full-shell tests are separate

Only with a disposable snapshot and authorization for a full-shell test:

- Record the starting desktop and the per-user sign-in shell, any machine-wide shell-host overrides, work areas, taskbar state and window borders. Keep the guest console reachable. Do not test on a shared machine.
- Test one scenario per restored snapshot: normal startup and exit; a recovery hotkey; the matching binary's recovery command; a Shift-held fallback at sign-in; loss of the shell process. Confirm that the expected desktop, shortcuts and taskbar return. A hotkey may fail to register, and an exit code alone does not prove rollback.
- Test display changes independently: primary and secondary screens, negative origins, mixed DPI, unplug/replug, fullscreen transitions, sleep/resume. Confirm both work areas and window placement after recovery.
- Fill a centered panel with pinned and running apps, Search and five promoted tray icons. Try a side panel at 100%, 150% and 200% scaling. App buttons must stop before status controls. Check the chevron for overflow icons, then switch back to a wider display and confirm the original order returns.
- With more hidden tray icons than fit on one screen, check every edge at high DPI. Advance using the footer, wheel and Page Up/Down. Verify an icon’s tooltip and menu stay anchored to its visible cell on the second page; off-page icons should fall back to the chevron. Change monitor size and close extra apps while the flyout is open. No stale cells should activate anything.
- Open enough disposable windows of one app to exceed the hover list. Follow **Next** to the end and back, then try the wheel. Confirm changing titles or foreground order does not change a row’s target. The pager should stay under the pointer as title lengths change. Middle-clicking it, clicking a side margin or releasing on another row after a scroll must never close a window. Check a stale row after closing its disposable test window separately. On a panel with room for only one row, test wheel navigation separately.
- Click the panel clock and search `calendar` separately. Verify the compact week and full month agree, including the first weekday set in Windows. Test the pointer at 100% and 150% scaling, spillover dates, Jan 31 → February → Mar 31, leap day, short viewports, **Home**, **Enter** and **Tab** to quick controls. A browsed date must survive refresh; reopening the calendar starts on today. Check that the standalone calendar does not poll devices each second.
- Compare the final state with the baseline, including the next sign-in. If any recovery step fails, stop testing, preserve minimal diagnostics without personal information and restore the snapshot through the hypervisor.

The [emergency PowerShell script](../scripts/restore-shell.ps1) is **not** a precise rollback of arbitrary prior state. It can stop Wisp as well as LeanShell and remove another custom sign-in shell. Prefer the matching recovery executable and a known-good snapshot. Test the script only in a separate disposable guest with a stock Explorer baseline.
