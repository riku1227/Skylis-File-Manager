<div align="center">

<p><b>English</b> · <a href="README.ja.md">日本語</a></p>

<img src="docs/assets/readme/hero.png" alt="Skylis — The light, native file manager. Windows · macOS · Rust · GPUI" width="100%">

<p>
  <strong>Light, fast, and pleasant to use.</strong><br>
  A native file manager for Windows and macOS, built with Rust and GPU rendering.
</p>

<p>
  <a href="https://github.com/riku1227/Skylis-File-Manager/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/riku1227/Skylis-File-Manager/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-3B82F6"></a>
  <img alt="Platform: Windows | macOS" src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-0EA5E9">
  <img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-F97316?logo=rust&logoColor=white">
</p>

<p>
  <a href="#-features">Features</a> ·
  <a href="#-screenshots">Screenshots</a> ·
  <a href="#-getting-started">Getting started</a> ·
  <a href="#️-keyboard-shortcuts">Shortcuts</a> ·
  <a href="README_DEV.md">For developers</a>
</p>

</div>

> [!NOTE]
> The Skylis user interface is currently available in Japanese only.

## ✨ Features

<table>
<tr>
<td width="50%" valign="top">

### ⚡ Light and native
No WebView: the UI is GPU-rendered with [GPUI](https://crates.io/crates/gpui-fast). Icons, thumbnails and size calculations all run in the background, so the UI never stalls — even in huge folders.

</td>
<td width="50%" valign="top">

### 🗂️ Tabs and windows
Open, duplicate and reorder tabs, and bring back closed ones. Drag a tab out into its own window or merge it back. Your tabs are restored the next time you launch.

</td>
</tr>
<tr>
<td valign="top">

### 🖼️ Gallery and preview
Image-heavy folders switch to a tile gallery automatically. Press <kbd>Space</kbd> for a quick-look window, and check thumbnails and metadata in the details pane.

On Windows, right-click a drive in the sidebar or Home and choose **Drive settings**. Turn on **Treat as a cloud drive**, choose no image prefetch, Standard (up to 10 images or 32 MiB per batch), or Extended (50 images or 256 MiB), then click **Save**. Press <kbd>Esc</kbd> to discard changes.

Cloud mode is off by default. Enabling it makes folder size calculations and searches inside subfolders manual. Gallery and details thumbnails remain enabled.

Prefetch reads original images up to 32 MiB each near the start of an image folder or around your selection. This uses network data. Double-click still opens the original path, and <kbd>Space</kbd> prepares nearby previews. Cache reuse depends on the provider. Skylis cannot follow navigation inside Photos.

The setting applies to an identified drive letter and volume. It supports direct fixed or removable virtual drives, including the tested pCloud Drive mount. Folder-only mounts, mapped network shares and links are excluded. If the drive letter or volume identity changes, select the setting again.

</td>
<td valign="top">

### 📦 Open ZIP / 7z directly
Double-click an archive to browse it like a folder. Right-click items inside to extract the selection, or use **Extract all** (すべて解凍…) in the bottom bar for the entire archive.

To create an archive, right-click the selected files or folders and choose **Compress…** (圧縮…). Choose ZIP (default) or 7z in the save dialog, or change the filename extension to `.zip` or `.7z`.

</td>
</tr>
<tr>
<td valign="top">

### 🔎 Quick navigation and search
Click the breadcrumb to type a path, type in the list to jump to a name, or press <kbd>Ctrl</kbd>+<kbd>F</kbd> to filter by name. The Home screen shows drive usage, common folders and your pinned places.

Copy a result from a subfolder with <kbd>Ctrl</kbd>+<kbd>C</kbd> (<kbd>Cmd</kbd>+<kbd>C</kbd> on Mac). Right-click and choose **Show in parent folder** (親フォルダーで表示), then use Back to restore the search criteria. Choose **Open parent folder in new tab** (親フォルダーを新しいタブで開く) to keep the results in the original tab.

</td>
<td valign="top">

### 🪟 At home in your OS
Uses the Windows copy/move engine and Recycle Bin, the Shell context menu and native file icons. External changes show up in the list automatically.

</td>
</tr>
<tr>
<td valign="top">

### 🌗 Light and dark
Follows your OS theme, or cycle it with <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd>. Animations stay smooth on high-refresh-rate displays.

</td>
<td valign="top">

### 🔁 Replace File Explorer
Under “Windows integration” in Settings, make folder opening and <kbd>Win</kbd>+<kbd>E</kbd> launch Skylis. You can switch back at any time.

</td>
</tr>
</table>

## 📸 Screenshots

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/list-dark.png">
  <img alt="Skylis file list with the details pane" src="docs/assets/readme/list-light.png">
</picture>

<p align="center"><sub>File list with tabs, breadcrumbs and the details pane (switches between light and dark with your GitHub theme)</sub></p>

<table>
<tr>
<td width="50%"><img alt="Gallery view (light)" src="docs/assets/readme/gallery-light.png"></td>
<td width="50%"><img alt="Gallery view (dark)" src="docs/assets/readme/gallery-dark.png"></td>
</tr>
<tr>
<td align="center"><sub>Gallery view and details pane (light)</sub></td>
<td align="center"><sub>The same view in the dark theme</sub></td>
</tr>
</table>

## 🚀 Getting started

> [!NOTE]
> Skylis is in early development (v0.1). Prebuilt binaries are not available yet, so for now you need to build it from source.

### Supported platforms

| OS | Status |
| --- | --- |
| Windows 10 / 11 (x64) | Primary platform |
| macOS (Apple Silicon) | Runs as a locally built `.app`; no notarized release yet |

### Install and uninstall on Windows

Run `Skylis-<version>-x64-setup.exe` to install Skylis for your Windows account without administrator privileges. The default location is `%LOCALAPPDATA%\Programs\Skylis`. Setup adds a Start Menu shortcut and offers an optional desktop shortcut. To build the installer from source, see [README_DEV.md](README_DEV.md#build-the-windows-installer).

To uninstall, close Skylis and remove it from **Settings → Apps → Installed apps** (or **Apps & features** on Windows 10). The uninstaller attempts to restore Windows folder integration before removing the app. Your settings, including `%APPDATA%\Skylis\settings.conf`, stay in place.

### Build from source (Windows)

Install [Rust](https://www.rust-lang.org/tools/install) and Visual Studio's “Desktop development with C++” workload, then run:

```powershell
git clone https://github.com/riku1227/Skylis-File-Manager.git
cd Skylis-File-Manager
cargo build --release --locked -p explorer
.\target\release\skylis.exe
```

For macOS and the full development setup, see [README_DEV.md](README_DEV.md).

### Launch options

```powershell
skylis.exe                              # open the Home screen
skylis.exe "D:\Photos"                  # open a folder
skylis.exe --select "D:\Photos\a.jpg"   # open the parent folder and select the item
skylis.exe --theme dark                 # light / dark / system
```

## Navigating and organizing folders

- **Complete a path.** Press <kbd>Ctrl</kbd>+<kbd>L</kbd> and start typing. Use the arrow keys to select a suggestion, <kbd>Tab</kbd> to complete it, and <kbd>Enter</kbd> to navigate. Entering a file path selects the file in its parent folder without launching it. The address bar shows up to six suggestions and skips automatic completion on network shares and known cloud locations.
- **Reorder pins.** Drag a sidebar pin to the insertion line, or focus its unpin button and press <kbd>Ctrl</kbd>+<kbd>↑</kbd> or <kbd>Ctrl</kbd>+<kbd>↓</kbd>. Home and other windows follow the saved order, including after a restart.
- **Move items together.** Select multiple items in a local folder, right-click and choose **Group in a new folder** (選択項目を新しいフォルダーにまとめる). Edit the name and choose **Create and move** (作成して移動) to confirm. Skylis won't merge into an existing folder. If some moves fail, check File operations for details.
- **Open a terminal.** Right-click a blank area in the list or gallery, or a single folder. Choose **Open in terminal** (ターミナルで開く) to start Windows PowerShell or macOS Terminal in that directory.

## Names for new items

In Settings → New items (設定 → 新規作成), choose a naming pattern independently for folders and text files. Clicking **New folder** or **New text document** in the context menu applies the corresponding default. The new-folder shortcut also uses the folder default.

For a one-time choice, hover over or click the arrow beside either command. Select the exact name you want, including the date or next available number and the `.txt` extension for text files. This leaves your defaults unchanged. Use <kbd>→</kbd> to open the list, the up and down arrows to move, <kbd>Enter</kbd> to create, and <kbd>←</kbd> or <kbd>Esc</kbd> to return to the original command.

- **Presets** lists six patterns with example names.
- **Customize** lets you type a pattern and click placeholders below the field to insert them. Each item type remembers one custom pattern even when you switch back to a preset.
- For example, `{DATE}_Design_{NUMBER}` produces `2026-12-20_Design_001`. Text files get a `.txt` extension automatically. Collisions advance to the first free number. Without `{NUMBER}`, suffixes start at ` (2)`.
- Use local `{DATE}` and `{TIME}` or individual `{YYYY}`, `{YY}`, `{MM}`, `{DD}`, `{HH}`, `{mm}`, `{ss}`, and `{WEEKDAY}` (Japanese weekday). `{PARENT}` inserts the destination folder name and requires a named folder, so it cannot be used at a drive root.

## ⌨️ Keyboard shortcuts

On macOS, <kbd>Cmd</kbd> works for the main actions such as tabs, search, the address bar and copy & paste.

<details open>
<summary><b>Tabs and navigation</b></summary>

| Action | Keys |
| --- | --- |
| New tab / close tab | <kbd>Ctrl</kbd>+<kbd>T</kbd> / <kbd>Ctrl</kbd>+<kbd>W</kbd> |
| New window | <kbd>Ctrl</kbd>+<kbd>N</kbd> |
| Switch tabs | <kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> |
| Reopen closed tab | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| Duplicate tab | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> |
| Back / forward / up | <kbd>Alt</kbd>+<kbd>←</kbd> (<kbd>Backspace</kbd>) / <kbd>Alt</kbd>+<kbd>→</kbd> / <kbd>Alt</kbd>+<kbd>↑</kbd> |
| Type a path | <kbd>Ctrl</kbd>+<kbd>L</kbd> / <kbd>Alt</kbd>+<kbd>D</kbd> |
| Search by name | <kbd>Ctrl</kbd>+<kbd>F</kbd> (<kbd>Esc</kbd> to clear) |
| Refresh | <kbd>F5</kbd> / <kbd>Ctrl</kbd>+<kbd>R</kbd> |

</details>

<details>
<summary><b>File operations</b></summary>

| Action | Keys |
| --- | --- |
| Open | <kbd>Enter</kbd> / double-click |
| Quick preview | <kbd>Space</kbd> |
| Copy / cut / paste | <kbd>Ctrl</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>X</kbd> / <kbd>Ctrl</kbd>+<kbd>V</kbd> |
| Select all | <kbd>Ctrl</kbd>+<kbd>A</kbd> |
| Copy path | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> |
| Rename | <kbd>F2</kbd> |
| New folder | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> |
| Move to Recycle Bin / delete permanently | <kbd>Delete</kbd> / <kbd>Shift</kbd>+<kbd>Delete</kbd> |
| Properties (Windows) | <kbd>Alt</kbd>+<kbd>Enter</kbd> |
| Extend selection | <kbd>Shift</kbd>+arrows / <kbd>Home</kbd> / <kbd>End</kbd> / <kbd>PageUp</kbd> / <kbd>PageDown</kbd> |
| Jump to a name | Start typing in the list |
| Context menu | <kbd>Shift</kbd>+<kbd>F10</kbd> / <kbd>Menu</kbd> |

</details>

<details>
<summary><b>View</b></summary>

| Action | Keys |
| --- | --- |
| Show / hide hidden files | <kbd>Ctrl</kbd>+<kbd>H</kbd> |
| Cycle theme (light → dark → system) | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> |
| File operation progress | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>J</kbd> |
| Settings | <kbd>Ctrl</kbd>+<kbd>,</kbd> |

</details>

## 🔁 Windows integration

In Settings → “Windows integration”, you can turn each of these on or off:

- Open folders in Skylis
- Open Skylis with <kbd>Win</kbd>+<kbd>E</kbd>
- Add “**Switch to Skylis**” to File Explorer's background context menu

Each one can be reverted from Settings at any time. Apps that launch `explorer.exe` directly are not affected. If you run Skylis directly from a source build, run `skylis.exe --restore-integration` before moving or deleting the executable.

## 🐞 Reporting bugs

Please open an [issue](https://github.com/riku1227/Skylis-File-Manager/issues) with steps to reproduce and, if available, a crash log.

| OS | Crash log location |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Skylis\logs\` |
| macOS | `~/Library/Logs/Skylis/` |

Logs are named `crash-YYYYMMDD-HHMMSS-<pid>.log` (UTC), and the 20 most recent are kept.

## 🛠️ Contributing

Setup, building, testing, repository layout and commit conventions are covered in **[README_DEV.md](README_DEV.md)**.

## 📄 License

[Apache License 2.0](LICENSE). For the origin and licenses of bundled third-party sources, see [licenses/README.md](licenses/README.md).

<div align="center">
<br>
<img src="apps/explorer/assets/branding/skylis-64.png" width="40" alt="">
<br>
<sub>Made with 🦀 Rust and GPUI</sub>
</div>
