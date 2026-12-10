# Duplicate Nuker

**Duplicate Nuker v2.0** is a fast, native, cross-platform application (GUI + CLI) written in **Rust** for comparing two directories and removing duplicate files from the folder of your choice, with full screen reader accessibility and zero Python runtime dependencies.

---

## Key Features

- **Native Cross-Platform GUI (`wxWidgets` via `wxDragon`)**:
  - Real OS-native controls on **Windows** (x64, x86, ARM64), **macOS** (Apple Silicon & Intel), and **Linux** (x86_64 & ARM64).
  - Full screen reader compatibility with **NVDA**, **JAWS**, **Windows Narrator**, **macOS VoiceOver**, and **Linux Orca** — including automatic speech and Braille announcements for scan progress, duplicate counts, selection changes, and deletion reports.
- **Full Command-Line Interface (`duplicate-nuker-cli`)**:
  - Headless terminal workflow with `scan` and `nuke` (`delete`) subcommands, `--dry-run`, `--yes`, `--json`, `--permanent`, `--clean-empty`, and all four comparison modes.
  - Passing CLI arguments directly to the GUI binary (`DuplicateNuker.exe` / `duplicate-nuker`) also runs in CLI mode.
- **Directional Duplicate Removal**:
  - Keep **Master Folder A** untouched and remove duplicates from **Target Folder B** (or vice versa).
- **Four Comparison Modes**:
  1. **Content only (SHA-256 Hash)**: Multi-threaded size pre-filter + 64 KB partial hash + 256 KB buffered full SHA-256 verification.
  2. **Filename only, ignoring extension**: Matches files by base stem (e.g., `Song.mp3` matches `Song.flac`).
  3. **Exact Filename**: Matches identical filename and extension.
  4. **Content AND Exact Filename**: Requires both identical SHA-256 content and exact filename.
- **Safe by Default + Robust Platform Deletion**:
  - Moves duplicates to the **Recycle Bin / Trash** by default (with automatic fallback to permanent deletion on unsupported volumes like network shares/NAS), or permanent deletion when toggled.
  - **Windows in-use & permission bypass**: Clears Read-Only/Hidden/System attributes, uses extended `\\?\` long paths, applies **NTFS POSIX delete semantics** (`SetFileInformationByHandle` with `FileDispositionInfoEx`) to unlink files opened with `FILE_SHARE_DELETE`, repairs restrictive ACLs for the current user on `ERROR_ACCESS_DENIED`, inspects/releases non-critical file locks via the **Windows Restart Manager**, and falls back to `MoveFileExW(..., MOVEFILE_DELAY_UNTIL_REBOOT)` when a lock cannot be released immediately.
  - **macOS permission handling**: Clears BSD `uchg`/append flags, ad-hoc signs the `.app` bundle so Gatekeeper does not report it as damaged, and detects macOS Privacy/TCC permission blocks with step-by-step **Full Disk Access** instructions and a direct button to open System Settings.
  - **Empty Folder Cleanup**: Optionally removes empty subfolders left behind after deletion.
  - **Percentage Reporting**: Reports exact file count removed, percentage of target folder contents removed, and total disk space reclaimed.

---

## Example Use Case: Music Library & Incoming Downloads

1. **Master Folder (Folder A)**: Set to your existing Music Library (e.g., `D:\Music` or `~/Music`).
2. **Target Folder (Folder B)**: Set to incoming tracks or new albums (e.g., `C:\Downloads\NewMusic` or `~/Downloads/NewMusic`).
3. **Deletion Target**: Set to **"Delete duplicates from Folder B (Target)"**.
4. **Click Scan (`F5`)**: Fast parallel indexing and SHA-256 comparison finds duplicates.
5. **Click Delete Selected Duplicates (`Delete` or `Ctrl+Shift+D`)**: Duplicates in Folder B are moved to Recycle Bin / Trash, leaving only brand-new tracks.

---

## Command-Line Usage (`duplicate-nuker-cli`)

```bash
# Scan only (no files deleted)
duplicate-nuker-cli scan /path/to/master /path/to/incoming

# Scan by filename ignoring extension and output JSON
duplicate-nuker-cli scan --mode name-no-ext --json /path/to/master /path/to/incoming

# Preview deletion without modifying files
duplicate-nuker-cli nuke --dry-run /path/to/master /path/to/incoming

# Delete duplicates to Recycle Bin / Trash and clean empty subfolders without prompt
duplicate-nuker-cli nuke --clean-empty --yes /path/to/master /path/to/incoming

# Permanently delete duplicates from Folder A instead of Folder B
duplicate-nuker-cli nuke --delete-from a --permanent --yes /path/to/master /path/to/incoming
```

Run `duplicate-nuker-cli --help` or `duplicate-nuker-cli nuke --help` for all options.

---

## Keyboard Shortcuts (GUI)

| Shortcut | Action |
| :--- | :--- |
| **Alt+M** / **Ctrl+1** | Browse Master Folder (Folder A) |
| **Alt+T** / **Ctrl+2** | Browse Target Folder (Folder B) |
| **Ctrl+W** | Swap Master and Target Folders |
| **F5** | Start Duplicate Scan |
| **Escape** | Cancel ongoing Scan or Deletion / Deselect All |
| **Delete** / **Ctrl+Shift+D** | Delete Selected Duplicate Files |
| **Shift + Up/Down** | Select range of files in the list |
| **Enter** | Open selected file's location in Explorer / Finder / File Manager |
| **Ctrl+A** | Select All duplicate files |
| **Ctrl+U** / **Escape** | Deselect All duplicate files |
| **F1** | Open Keyboard Shortcuts Help |

*(On macOS, use `Cmd` in place of `Ctrl` for menu shortcuts.)*

---

## Platform Notes

### Windows (x64, x86, ARM64)
- Native Win32 controls (`SysListView32`) with Common Controls v6, PerMonitorV2 DPI awareness, NVDA Controller Client support (when NVDA is active), and Windows UI Automation Notification Events for JAWS, Narrator, and NVDA.
- Includes in-use file lock and permission bypass (`Force Unlock Locked/In-Use Files` under the **Options** menu, enabled by default).

### macOS (Apple Silicon & Intel)
- Distributed as an ad-hoc signed `Duplicate Nuker.app` bundle (both `.dmg` and `.zip`) plus a standalone CLI tarball.
- Because the bundle is signed with a temporary ad-hoc certificate rather than a paid Apple Developer ID, on first launch you may need to **Right-click → Open** (or allow it in **System Settings → Privacy & Security → Open Anyway**). It will not report the app as damaged.
- If macOS blocks deleting files inside protected folders (`Desktop`, `Documents`, `Downloads`, or external drives), Duplicate Nuker automatically prompts with instructions and can open **System Settings → Privacy & Security → Full Disk Access** directly.

### Linux (x86_64 & ARM64)
- Available as `.AppImage` (x86_64), `.deb`, `.rpm`, portable `.tar.gz`, and static `musl` CLI binaries (`x86_64` & `aarch64`) that run on virtually any Linux distribution.

---

## Building from Source

### Prerequisites
- **Rust** (stable toolchain via `rustup`)
- **CMake** and a C/C++ compiler + **LLVM/Clang** (`libclang` for `bindgen`)
- **Linux additional packages**:
  ```bash
  sudo apt-get install -y build-essential cmake pkg-config libclang-dev clang \
    libgtk-3-dev libglib2.0-dev libpng-dev libjpeg-dev libgl1-mesa-dev libglu1-mesa-dev \
    libxkbcommon-dev libwayland-dev libexpat1-dev zlib1g-dev libtiff-dev libxtst-dev libsm-dev libice-dev
  ```

### Build & Test
```bash
# Run core and CLI tests
cargo test -p duplicate-nuker-core -p duplicate-nuker-cli

# Build release GUI and CLI binaries
cargo build --release --workspace
```
