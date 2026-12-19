# Glint 1.0 preview · Orbit

The time, battery and quick settings share the left side. Today sits above the centered apps. It shows the task count when idle and can show media, notifications or activity. CPU and desktop controls share the right side. The app grid wraps as windows open. Panels temporarily rearrange the row to keep controls accessible.

## Preview the dock

Run `glint.exe --demo-today` for a stationary Orbit dock with sample tasks. Run `glint.exe --demo` to see the media version with auto-hide. Close the first preview before trying the other. Both previews skip the taskbar and global keyboard hooks. App links can still open real programs. Use the regular app for Studio actions.

## Open a feature

Press **Win+Shift+G** and select **Overview**. Turn on the feature if needed, then choose **Run**. The six main tabs remain available. Use the arrow keys or mouse wheel to select an action, Enter to run it, Page Up and Page Down to change pages, and Esc to cancel or go back. Where a text field is shown, type directly, use Ctrl+V to paste or Ctrl+U to clear. F5 refreshes a feature page.

After you choose **Review**, check the highlighted row and use **Confirm** at the top right or press Enter. Moving the selection, editing the text or pressing Esc cancels the confirmation. Check the target before continuing. Avoid testing power, network, device and workspace changes on a machine with unsaved work.

## Feature guide

The links point to the implementation for each entry. This list describes the available workflows and their limits. A successful software test does not certify a particular hardware or account configuration.

| ID | Feature | How to use it |
| ---: | --- | --- |
| 1 | [Palette and file search](../src/actions/input.rs) | Use Alt+Space to search. File results come from a bounded index of Desktop, Documents and Downloads. Disable the palette to clear it. |
| 2 | [Clipboard and asset vault](../src/suite/vaults/clipboard_vault.rs) | Enable capture in Overview first. Filter, pin or paste a captured item. Glint protects unreadable vault data from replacement. |
| 3 | [Audio Studio](../src/actions/devices.rs) | Choose a running app and output endpoint. Check the result shown by Windows. Use the Audio tab for session volume and mute. |
| 4 | [Tiling and profiles](../src/actions/windows.rs) | Select a window and placement. Review a workspace before applying its device and widget changes. |
| 5 | [Capture Studio](../src/actions/capture.rs) | Select a region for a snip, OCR, a pinned image or a bounded recording. The short video recorder is silent. |
| 6 | [Dynamic Pill](../src/actions/live.rs) | Inspect active privacy indicators and the local activity feed. A short local status can be sent to the tab. |
| 7 | [Widget Engine 2.0](../src/actions/productivity.rs) | Pin a stack to the native desktop widget host, cycle cards and refresh available data. Some data sources need configuration. |
| 8 | [Glint Pocket](../src/actions/continuity.rs) | Open the drop shelf or choose files. Drag items out to copy, or explicitly offer selected files to a paired phone. |
| 9 | [Monitor Studio](../src/actions/devices.rs) | Refresh physical displays, adjust supported monitors and configure Night Shift. Hardware support varies. |
| 10 | [Quick Look](../src/actions/capture.rs) | Preview the Explorer selection and dismiss with Space or Esc. Some formats offer metadata only. |
| 11 | [Material Studio](../src/theme_studio.rs) | Apply a material, change optical controls or export the theme. The dock uses an opaque surface if blur is unavailable. |
| 12 | [Phone Bridge](../src/actions/continuity.rs) | Pair over a trusted network, match codes and approve on the PC. Enable text offers per connection. File, photo and text transfers require explicit choices. No general SMS inbox or live webcam bridge. |
| 13 | [Tray and batteries](../src/actions/devices.rs) | Refresh the tray list and use supported icon actions. Availability depends on Windows and connected devices. |
| 14 | [Multi-monitor docks](../src/actions/windows.rs) | Choose the display mode and refresh connected displays. Secondary rails have direct app actions. |
| 15 | [Emoji and symbols](../src/actions/input.rs) | Filter the catalog and insert or copy a symbol. Insertion requires an editable destination. |
| 16 | [Exposé](../src/actions/windows.rs) | Filter windows, rename a desktop and drag a window onto another desktop. Windows can reject a cross-process move. |
| 17 | [Fast Alt+Tab](../src/actions/windows.rs) | Enable the switcher explicitly. Cycle windows, release Alt to switch or press Esc to cancel. |
| 18 | [Badges and recent items](../src/actions/windows.rs) | Review running window counts and recent destinations. Progress depends on Explorer transfers and app window titles. |
| 19 | [Snippets](../src/actions/input.rs) | Create a snippet and use Ctrl+Alt+Space on a selected abbreviation in a supported editor. There is no background text recording. |
| 20 | [Gaming Auto-Yield](../src/actions/live.rs) | Choose automatic detection, manual yield or keep active. Return to Studio to resume. |
| 21 | [Power](../src/actions/live.rs) | Select a supported action, check the target and confirm. A pending sleep timer can be cancelled. |
| 22 | [Keep awake](../src/actions/live.rs) | Start or end a keep-awake or presentation session. Check its remaining time in Studio. |
| 23 | [Calendar](../src/actions/productivity.rs) | Use a local or HTTPS ICS feed. Common daily and weekly recurrences are supported. Native account sign-in and some recurrence rules remain outside this workflow. |
| 24 | [Widget marketplace](../src/actions/productivity.rs) | Browse curated cards or import a validated local manifest. External data bindings are restricted. |
| 25 | [Focus Studio](../src/actions/productivity.rs) | Start a focus session, choose sounds and review breaks and session statistics. |
| 26 | [Color picker and ruler](../src/actions/capture.rs) | Pick a screen color or drag between two points to measure a distance. |
| 27 | [Today Tasks](../src/actions/productivity.rs) | Edit the Today list, add subtasks, reorder items and merge a Markdown task list manually. |
| 28 | [Activity Monitor](../src/actions/productivity.rs) | Filter by name or PID. Group totals are informational. Eco mode targets the displayed primary PID. |
| 29 | [Portable profiles](../src/actions/productivity.rs) | Export a snapshot, preview a file and confirm restore. The recovery copy covers the prior theme, pins and built-in widget selection. Sync is file-based. |
| 30 | [Pin and region PiP](../src/actions/capture.rs) | Use a previous window as the target. Toggle pinning, adjust opacity or choose a region to keep visible. |
| 31 | [Dock stacks](../src/actions/windows.rs) | Browse a folder stack and select an item to open it. |
| 32 | [Network, VPN and DNS](../src/actions/devices.rs) | Inspect adapters, select VPN connections and review DNS changes. Operations depend on Windows permissions. |
| 33 | [Transfer progress](../src/actions/continuity.rs) | Inspect tracked transfer activity and the live progress projected into the dock. Coverage depends on available transfer signals. |
| 34 | [Startup auditor](../src/actions/continuity.rs) | Filter startup entries, inspect their source and review supported reversible changes. |
| 35 | [Developer hub](../src/actions/input.rs) | Inspect local ports and available development environments. Docker and WSL data depend on their installation. |
| 36 | [AI Quick Ask](../src/actions/input.rs) | Select a local or configured remote provider. Review the destination before sending a question. Optional context follows a double vertical bar. Credentials are read from Windows Credential Manager. |
| 37 | [Batch conversion](../src/actions/capture.rs) | Pick a preset and choose files. Review each result and reveal its output folder. Originals stay in place. |
| 38 | [Hotkey remapper](../src/actions/input.rs) | Review existing shortcuts, edit a binding and check registration conflicts. |
| 39 | [Bluetooth codec guard](../src/actions/devices.rs) | Choose an approved alternate microphone. The guard checks devices while armed. |
| 40 | [Reactive wallpaper](../src/actions/productivity.rs) | Select a local pack and explicitly enable updates. Review restoration controls. This uses timed still images. |
| 41 | [QR tool](../src/actions/capture.rs) | Preview or copy a QR image, or select a screen code to decode. In search, enter `qr ` followed by a payload to copy PNG. |
| 42 | [Streamer shield](../src/actions/capture.rs) | Enable notification redaction and review whether the dock is excluded from capture. Panic mode uses an opaque privacy curtain. |
| 43 | [App uninstaller](../src/actions/continuity.rs) | Inspect installed apps, publisher and residual candidates. Removal is confirmed in Windows Installed apps. Glint does not automatically purge leftovers. |
| 44 | [Translator and dictionary](../src/actions/input.rs) | Look up offline terms and phrases. Sending text to a configured translation service requires confirmation. |
| 45 | [Glint Acoustics](../src/actions/devices.rs) | Opt into short interface sounds and audition them. Device availability and suppression settings affect playback. |
| 46 | [Smart home](../src/actions/productivity.rs) | Configure supported WLED or Govee devices, review a scene and check individual results. Hue and Home Assistant setup are not included. |
| 47 | [Top menu bar](../src/actions/windows.rs) | Enable the optional bar and use its app and system shortcuts. Disabling releases its reserved desktop space. |
| 48 | [Media visualizer](../src/actions/devices.rs) | Enable visualization and play media. The dock follows playback, reduced-motion settings and gaming yield. |
| 49 | [Eye-care guard](../src/actions/live.rs) | Enable reminders and inspect the current phase. Elapsed time is independent of the animation step. |
| 50 | [Prism Companion](../src/actions/live.rs) | Enable the companion, select its appearance and trigger a celebration. The dock reserves app hit targets when space is tight. |
