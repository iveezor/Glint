# <img src="docs/glint.svg" width="37" height="37" alt=""> Glint

A native dock and launcher for Windows 11. Search your apps, switch windows and check notifications without leaving the dock. Built in Rust.

![Glint’s graphite dock with the clock, Desktop tools, Quick Settings, media, apps and desktop controls](docs/dock.png)

[**Download for Windows 11 x64**](https://github.com/iveezor/Glint/releases/latest) · [Watch the 25-second demo](https://github.com/iveezor/Glint/releases/download/v0.11.1/Glint-Steady.mp4) · [User guide](docs/Guide.md) · [Design and performance](docs/Design-and-performance.md) · [Windows checks](https://github.com/iveezor/Glint/actions/workflows/windows.yml)

Press Win or click the Windows logo and the center pill grows into Home. Type to search, choose **Explorer** for Windows File Explorer or click the center pill from the compact dock for Today. The clock opens Calendar. The chevron beside Wi-Fi opens Desktop tools. Hover over the app strip to see the outline rise around the active icon. The preview slides between apps and resizes to fit their live windows.

Glint uses Windows Composition to animate one continuous outline. The lower edge of the screen softens behind the dock as it appears. Incoming Windows notifications share the media pill. Click it to read the message or to add a task in Today. Right-click the center pill to pause notifications. Windows continues to manage files, app associations, window thumbnails and notification history.

## Install Glint

1. Download the Windows 11 x64 MSI and `SHA256SUMS.txt` from the [release](https://github.com/iveezor/Glint/releases/tag/v0.11.1). Quit any running copy of Glint.
2. Check the installer hash in PowerShell from the download folder. If it differs from the published value, stop.
3. Open the MSI and follow the prompts. Search for **Glint** in Start to launch it. Setup installs for the current user and leaves automatic startup off.

```powershell
Get-FileHash -Algorithm SHA256 .\Glint-0.11.1-Windows11-x64.msi
```

The installer and app are unsigned. Windows may display a warning. Keep Windows protections enabled. You can also review and build the source below.

**First launch** — Glint can hide the taskbar and handle the Windows key. Right-click the dock’s Windows logo to restore the taskbar or quit. To uninstall, quit Glint and open **Settings → Apps → Installed apps → Glint → Uninstall**. Your preferences and tasks stay in your profile.

## Build on Windows

Use Windows 11 x64, stable Rust and Visual Studio C++ Build Tools with a Windows SDK. The GNU toolchain with MinGW-w64 also works. The resource compiler (rc.exe or windres) must be on PATH. It embeds the application icon, version and manifest.

```powershell
cargo build --release --locked
.\target\release\glint.exe --demo
```

Demo mode uses sample data and skips the global shortcuts, taskbar controls and Windows key hook. Some app and settings links remain live. Quit any running instance before testing a new build.

To try the full dock, start the executable without `--demo`. The dock can hide the Windows taskbar and handle the Windows key. Right-click the Windows logo on the dock to restore the taskbar or quit Glint. The [user guide](docs/Guide.md) covers shortcuts and local preferences.

To package a release build, run the following in PowerShell 7 with the WiX Toolset 3.14.1 tools directory. The installer and SHA-256 file are written to `dist`.

```powershell
.\packaging\build.ps1 -WixBin C:\path\to\wix\tools
```

## Development

```powershell
cargo fmt --all --check
cargo test --release --locked
cargo clippy --release --all-targets --locked -- -D warnings
```

The Windows workflow runs these checks and compiles the app on pushes to `main` and on pull requests. It has read-only access. Binaries stay on the runner and no release is published.

The optional `laptop_read_only` test requires a Windows laptop with an internal display, audio devices and brightness controls. Run it separately on compatible hardware with `cargo test --release --locked laptop_read_only -- --ignored`.

## Release announcements

Publish a release on GitHub to update the [Glint page](https://dcode.build/glint/) and the D:CODE release and changelog channels. Use a version tag, attach the Windows 11 x64 MSI and SHA256SUMS.txt, and put the changes before the installation instructions. Keep prereleases marked as previews.

The Discord workflow listens for published and edited releases. It also checks after successful Windows pushes and twice an hour to catch releases created by automation. It updates existing announcements when notes or assets change. Run **Glint Discord** from Actions for a manual check. It uses two channel-specific webhooks and encrypted delivery receipts. Forks and pull requests do not run the publisher.

## Source map

| Area | Start here |
| --- | --- |
| Window lifecycle and input | [main.rs](src/main.rs), [winkey.rs](src/winkey.rs) |
| Dock outlines and motion | [dock_shape.rs](src/dock_shape.rs), [paint.rs](src/paint.rs) |
| Live previews | [preview.rs](src/preview.rs), [preview_plate.rs](src/preview_plate.rs) |
| Quick Settings | [quick.rs](src/quick.rs), [devices.rs](src/devices.rs) |
| Displays and shell | [screens.rs](src/screens.rs), [taskbar.rs](src/taskbar.rs), [shell.rs](src/shell.rs) |
| Calendar and desktop | [calendar.rs](src/calendar.rs), [desktop.rs](src/desktop.rs), [typing.rs](src/typing.rs) |
| Notifications | [notifications.rs](src/notifications.rs), [banner.rs](src/banner.rs) |
| Background blur and moving edges | [backdrop.rs](src/backdrop.rs), [page_edges.rs](src/page_edges.rs) |
| Task entry | [entry.rs](src/entry.rs), [typing.rs](src/typing.rs) |

## License

Glint is available under the [MIT License](LICENSE). See [third-party notices](THIRD-PARTY.txt) for dependencies.
