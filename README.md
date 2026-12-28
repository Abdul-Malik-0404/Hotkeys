# Hotkeys — Keybinds, Fn Layers & App Profiles (Windows & macOS)

A lightweight Rust desktop tool for turning any keyboard shortcut or hold-key into custom actions, media/system controls, text snippets, macros, and app-specific profiles on **Windows** and **macOS**.

On Windows, the background daemon runs **headless (~0% idle CPU, minimal RAM)** with a native system tray icon and spawns the GUI window (`hotkeys.exe --gui`) only when you open Settings—closing the window unloads the GUI and GPU driver memory completely.

## Features

- **Rich Actions**:
  - **Key Combo**: Send arbitrary shortcuts or media/volume keys (`Play/Pause`, `Next/Prev`, `Vol Up/Down/Mute`, `F13`–`F24`).
  - **Type Text**: Expand shortcuts into snippets using Unicode key injection.
  - **Launch App / Open URL**: Start executables (with optional arguments) or open links in your default browser.
  - **Macros**: Chain multiple key combos, text snippets, and millisecond delays (executed off the hotkey thread so input stays responsive).
  - **System Controls**: **Toggle Microphone Mute** (Windows Core Audio / macOS input volume), **Lock Screen**, and **Turn Display Off**.
- **Custom Hold-Key / Dual-Role Fn Layers**:
  - Hold any key (e.g., `Menu`/`Apps` or `CapsLock`) as a custom Fn layer—remap `F1–F7` to media/volume, `H/J/K/L` to arrow keys, or anything else—while optionally firing a **Tap Action** when pressed and released alone.
  - Pre-loaded with a disabled **"Menu / Fn Layer"** preset ready to flip on with one click.
- **Per-App Profiles (Auto-Switching) & Sharing**:
  - Create **Global** rules plus app-specific profiles (e.g., `code.exe, spotify.exe`) that automatically overlay/override rules when that app is focused.
  - **Export / Import** profiles as TOML snippets directly from the GUI.
- **Native System Tray, Launch on Startup & Minimal OSD**:
  - **Windows System Tray** (`Shell_NotifyIconW`) with left-click restore and right-click Open / Enable / Quit menu.
  - **Launch on Startup** toggle (Windows Run registry key / macOS `LaunchAgent`).
  - **Minimal On-Screen Display (OSD)** fade-out toast for mic mute toggles, profile switches, and triggered actions.
- **Live Diagnostic Logs**:
  - Timestamped logs written to `%APPDATA%\hotkeys\hotkeys.log` (Windows) / `~/Library/Application Support/hotkeys/hotkeys.log` (macOS) and viewable in real time inside the collapsible **Logs** drawer.

## Platform Setup Notes

### Windows
Uses native Win32 `RegisterHotKey` + `GetMessageW` on a dedicated thread, `WH_KEYBOARD_LL` for hold-key Fn layers, `SetWinEventHook` for per-app profile switching, Core Audio COM for microphone mute, and `Shell_NotifyIconW` for the system tray. No drivers or extra runtimes are required.

### macOS
Uses Carbon `RegisterEventHotKey`, Quartz `CGEventPost`, and AppleScript (`osascript`). Grant **Accessibility** permission under **System Settings -> Privacy & Security -> Accessibility** for synthetic key injection.

## Building & Testing

```bash
# Run unit tests (models, config migration, profiles, keymaps, IPC, logger, startup):
cargo test --locked

# Build release binary:
cargo build --locked --release
```

### Releases & Downloads
- Pushing to `master` runs [`.github/workflows/ci.yml`](.github/workflows/ci.yml) (`rustfmt`, `cargo-audit`, `cargo test --locked`, `cargo clippy -- -D warnings`, and release builds on `windows-latest` and `macos-latest`).
- Pushing a version tag (`v*.*.*`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml) to package Windows `.zip` and macOS Universal `.app`/`.dmg` builds with `SHA256SUMS.txt` and SLSA build provenance.
