# Glint

A Windows 11 dock, launcher and Quick Settings panel built in Rust.

![Glint’s glass dock with the clock, Quick Settings, media player, pinned apps and system activity](docs/dock.png)

**In development** · [User guide](docs/Guide.md) · [Design and performance](docs/Design-and-performance.md) · [Windows checks](https://github.com/iveezor/Glint/actions/workflows/windows.yml)

Press the Windows key to search for an app. Click the media pill to open Today, or select the speaker to adjust a single app’s volume. Each panel expands from the control you clicked and folds back into the dock when you close it.

## Build on Windows

Use 64-bit Windows, stable Rust and Visual Studio C++ Build Tools with a Windows SDK. The GNU toolchain with MinGW-w64 also works. The resource compiler embeds the application icon and version.

```powershell
cargo build --release --locked
.\target\release\glint.exe --demo
```

Demo mode uses sample data and skips the global shortcuts, taskbar controls and Windows key hook. App launches and desktop actions are still live. Quit any running instance before testing a new build.

To try the full dock, start the executable without `--demo`. The dock can hide the Windows taskbar and handle the Windows key. Right-click the Windows logo on the dock to restore the taskbar or quit Glint. The [user guide](docs/Guide.md) covers shortcuts and local preferences.

## Development

```powershell
cargo fmt --all --check
cargo test --release --locked
cargo clippy --release --all-targets --locked -- -D warnings
```

The Windows workflow runs these checks and compiles the app on pushes to `main` and on pull requests. It has read-only access. Binaries stay on the runner and no release is published.

The optional `laptop_read_only` test requires a Windows laptop with an internal display, audio devices and brightness controls. Run it separately on compatible hardware with `cargo test --release --locked laptop_read_only -- --ignored`.

## Source map

| Area | Start here |
| --- | --- |
| Window lifecycle and input | [main.rs](src/main.rs), [winkey.rs](src/winkey.rs) |
| Glass and motion | [liquid.rs](src/liquid.rs), [membrane.rs](src/membrane.rs), [paint.rs](src/paint.rs) |
| Quick Settings | [quick.rs](src/quick.rs), [devices.rs](src/devices.rs) |
| Displays and shell | [screens.rs](src/screens.rs), [taskbar.rs](src/taskbar.rs), [shell.rs](src/shell.rs) |
