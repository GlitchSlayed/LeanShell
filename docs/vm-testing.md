# Windows 11 VM Testing Environment

This repository uses a dedicated local Windows 11 Quickemu virtual machine for shell-level, input hook, and taskbar takeover testing on Fedora Linux.

---

### Non-installing launcher preview

This is a verification checklist, not a record of a Windows test run. Use a disposable snapshot and **only a fresh binary built from source containing the preview guard**. Do not try this flag on an older install: a build that ignores unknown flags can still start the exclusive shell.

1. Start in an ordinary Explorer desktop, not an existing LeanShell session. Record Explorer's PID, desktop work area, the existing shell setting and whether LeanShell data files exist. Keep a known clipboard value.
2. From this checkout, build and run the [preview command](../README.md#try-the-launcher-without-installing). Expect a normal resizable-by-DPI window titled **LeanShell Preview**, not a taskbar replacement. Confirm the current desktop, Start menu, taskbar and Win shortcuts remain available. Confirm no unexpected children, network activity, registry or service writes from the preview process.
3. Try `vsc`, `wt`, `café` and `2+2`; verify the correct highlights and answer. `? personal.txt`, a URL and `> whoami` must not open, copy or execute anything. Enter and Tab only switch themes. Test arrow keys, click selection, Backspace, Delete, Home/End, Esc, the title-bar close button and Alt+F4.
4. Move between 100% and 150% displays in both directions. Check text, pointer hit testing, row edges, minimized/restore behavior and idleness with no input. Close one preview with another open; neither should affect the other. Confirm the clipboard, Explorer PID, work area, shell setting and LeanShell data files are unchanged after exit.
5. Test mixed arguments **only in the portable routing tests**, not by invoking potentially mutating commands. Confirm error/invalid paths return without invoking standard CLI dispatch. Run `cargo test --locked --package leanshell-core preview::tests` for the pure cases.

## 1. Environment Overview

- **Host OS:** Fedora Linux 45 (Workstation Edition) x86_64
- **VM Engine:** Quickemu 4.9.9 / QEMU 11.1.3 (KVM accelerated)
- **VM Directory:** `/home/vanshdatta/VMs/windows`
- **VM Configuration:** `/home/vanshdatta/VMs/windows/windows-11.conf`
- **Launcher:** `/home/vanshdatta/VMs/windows/launch-windows-11.sh`
- **Resolution:** 2560×1600 (VirGL 3D acceleration enabled)
- **Networking:** User-mode NAT with host SSH port forward (`localhost:22220` -> guest `22`)

---

## 2. Baseline Snapshot

A clean snapshot named **`clean-install`** was created with all VirtIO guest tools, stable BCD settings, and a pristine user environment.

### Restoring to Clean Baseline
Before testing dangerous changes (exclusive shell mode, low-level keyboard hooks, taskbar suppression), or if Windows fails to boot:

```bash
# 1. Stop the VM if running
quickemu --vm /home/vanshdatta/VMs/windows/windows-11.conf --kill

# 2. Roll back to the clean baseline
quickemu --vm /home/vanshdatta/VMs/windows/windows-11.conf --snapshot apply clean-install

# 3. Start the VM again
/home/vanshdatta/VMs/windows/launch-windows-11.sh
```

### Viewing Snapshots
```bash
quickemu --vm /home/vanshdatta/VMs/windows/windows-11.conf --snapshot info
```

### Creating New Snapshots
```bash
quickemu --vm /home/vanshdatta/VMs/windows/windows-11.conf --snapshot create <snapshot-tag>
```

---

## 3. Host KVM MSR Requirement

Windows nested virtualization (Hyper-V / Virtual Machine Platform / Dev Home) requires KVM on the Fedora host to ignore unhandled MSRs:

```bash
# Immediate runtime activation (no reboot needed)
echo 1 | sudo tee /sys/module/kvm/parameters/ignore_msrs

# Persistent across host reboots
echo "options kvm ignore_msrs=1" | sudo tee /etc/modprobe.d/kvm.conf
```

---

## 4. Testing & Safety Protocol

1. **Never test exclusive shell or system takeover on a main session.** Host session is Linux Fedora; all Windows shell, IFEO, service, and hook tests must strictly run inside the VM.
2. **Always test `scripts/restore-shell.ps1` and `--restore-shell`** inside the VM to ensure IFEO ExperienceHost overrides, taskbar visibility, and the default explorer shell can be restored cleanly.
3. If an input hook, IFEO override, or shell replacement crashes or hangs the guest, use the snapshot rollback procedure above.

---

## 5. Emergency Recovery Mechanisms

1. **CLI Flag (`--restore-shell`)**:
   ```powershell
   leanshell.exe --restore-shell
   ```
   Stops running LeanShell instances, removes LeanShell IFEO host overrides (`HKLM\...\Image File Execution Options`), unclips and restores all hidden taskbars (`Shell_TrayWnd` and `Shell_SecondaryTrayWnd`), restores monitor work areas, resets the user's Winlogon Shell registry entry (`HKCU`), and spawns `explorer.exe` if absent.

2. **Emergency Key Chord**:
   Press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd> to immediately restore the taskbar and shut down LeanShell.

3. **PowerShell Recovery Script**:
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\restore-shell.ps1
   ```
   (Run elevated if removing `HKLM` IFEO host overrides.)
