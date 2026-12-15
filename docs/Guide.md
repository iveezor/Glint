# Glint 0.7.1 for Windows 11

Glint is a native Rust dock, app launcher and Quick Settings panel for Windows 11. Build the project using the [repository instructions](../README.md#build-on-windows) or double-click **Glint.exe** in the local portable folder. If Glint is already running, launching it again toggles the current launcher.

**Tap either Windows key to open Glint.** Type to search, tap Win again to close, or press Esc to step back. Right-click the Windows logo and choose **Use Windows Start for Win** to return the key to the Windows shell. Choose **Use Glint for Win** to switch back. Ctrl + Esc remains available for Windows Start.

## The dock

From left to right, the dock shows the date, time and battery, then Quick Settings, media, running and pinned apps, System Activity and Show desktop. The full strip stays centered as windows appear and close.

Click the **media pill** to open Today. The top of the pill stretches up with the droplet. When it separates, the glass dips, ripples outward and settles. The bottom edge and the click targets stay in place. The clock’s left edge slides over the date and time while the battery stays put. Opening Today from the clock places it above that end of the dock.

Click again or press Esc to bring the card back into its pill. You can change direction mid-animation. The launcher, Quick Settings, System Activity and dock menus use the same motion.

## Quick Settings

Click the **Wi-Fi, Bluetooth and speaker icons** beside the battery. Right-click the same capsule to jump to a page. The launcher has a sliders button next to System Activity, and the Windows-logo menu includes **Quick settings**. Try typing **wifi**, **bt**, **volume**, **mic**, **mixer**, **brightness** or **battery** in the launcher.

| Page | What you can do |
| --- | --- |
| Wi-Fi | See the active network and switch Wi-Fi on or off. Select **Available networks** to see the list Windows provides. **Connect** asks Windows to join a saved network. **Windows ↗** opens the Windows picker for new connections and credentials. The Wi-Fi page also links to known networks, mobile hotspot, VPN and airplane mode. |
| Bluetooth | Switch Bluetooth on or off, see connected accessories Windows reports, or open the Windows pairing and device manager. |
| Sound | Drag the volume slider or click the speaker to mute. Click the Volume label or chevron for your current output, microphone level and mute controls. Choose input and output devices in Windows Sound. |
| Volume mixer | Adjust or mute playback sessions on your default output. Identically named sessions are numbered. The page arrows, mouse wheel or Page Up and Page Down reveal additional sessions. |
| Displays | Adjust laptop brightness on the main panel when the internal display supports it. Open **Displays** to choose where Glint appears and see the resolution, scale and refresh rate. Projection, refresh rate and night light open Windows controls. |
| Power & battery | Click the battery at the bottom left for battery usage, power, sleep and night light settings. |
| Notifications | Open Windows notification preferences. |

Use Tab or Up and Down to select controls. Left and Right adjust the selected slider by two points. Home and End jump to the limits. Space toggles mute on an audio slider. The mouse wheel adjusts the slider under the pointer. Esc steps back, and **×** closes the panel.

Windows can ask for radio permission when you first use a switch and for location access when you request nearby Wi-Fi networks. Glint only reads nearby networks when you open or refresh that page. It leaves passwords and pairing codes to Windows and does not record microphone audio. If access is restricted, use **Windows settings** at the bottom of the page. Changing a radio can disconnect devices or interrupt network access.

## Multiple displays

Glint uses one dock. With **Follow the pointer** selected, pause near the bottom center of a screen to move the dock there, or press Win there to open the launcher. Close any open panel before switching screens. Under **Displays**, select a screen to pin Glint to it. When a pinned screen disconnects, the dock uses the main screen until the pinned one returns. Select **Follow the pointer** to clear the pin.

## Finding open apps

The dock shows your pins first, followed by a divider and other running apps. A white dash means an app has an open window. Minimized windows stay in the dock. An unpinned app leaves the dock when its last window closes.

Click an icon to bring its window forward. A numbered badge means there are several windows. Click or hover over the icon to see numbered previews, then click the one you want. Use the arrows or mouse wheel for groups larger than five. The × on a preview asks that individual window to close.

Windows Terminal gets one icon for all its open windows. Tabs inside a single window stay inside Terminal. The dock follows app windows on the current Windows desktop, excluding hidden utilities and background processes.

## Windows taskbar

Glint hides the Windows taskbar on all displays, including when Glint slides out of sight. Right-click Glint’s Windows logo and select **Show Windows taskbar** to restore it. Choose **Hide Windows taskbar** to switch back. Glint remembers the choice.

To temporarily switch back to Windows, press **Ctrl + Alt + G** if the shortcut is available. Press it again to return to Glint. **Quit Glint** also restores the taskbar. Windows keeps its own taskbar preferences, including auto-hide. This means you may need to touch the bottom edge to see it after restoring it.

While hiding the taskbar, Glint starts a second windowless Glint process. This helper restores the taskbar if the main app closes or exits unexpectedly. Use the menu to quit normally. If you force both processes to end together, restarting Explorer from Task Manager can recover the Windows taskbar.

## Auto-hide and pointer effects

The dock slides away about half a second after you move away. **Pause just above the bottom center of the screen** to bring it back. You can also pause anywhere along the lower edge under the dock. The very bottom pixel works with the Windows taskbar hidden. The dock stays open while you use a menu, preview, launcher or Today. Tap Win to go straight to the launcher even while the dock is tucked away.

Right-click Glint’s Windows logo and choose **Keep dock visible** to pin the bar. Choose **Auto-hide dock** to restore the default. Glint remembers the choice between sessions. **Lift dock** moves the dock higher and leaves the reveal area at the lower edge of the work area.

The softened reflection on each glass card follows the most recent pointer position directly. Text, icons and click areas stay aligned. Choose **Reduce motion** in the Windows-logo menu to skip the droplet, page movement and clock wipe. Choose **Enable motion** to restore them.

## Dock and launcher

| Control | What happens |
| --- | --- |
| Win, Glint’s Windows logo or Ctrl + Alt + Space | Toggle the launcher. The keyboard shortcuts are available when Windows permits registration and input routing. |
| Hover over an app | The icon lifts. In the compact dock, a short pause shows the app name or matching window previews in pages of five. |
| Click a dock app | Launch it, switch to a running window, or choose among its windows. Click × on a preview to request that window close. |
| Right-click an app | Open a glass menu anchored to the icon. Open the app, select a window, move a pin, or explicitly pin or unpin. Opening and dismissing the menu preserves the order. |
| Right-click the Windows logo | Open desktop controls. **Undo dock change** appears after an edit. **Restore default pins** appears for a custom order. |
| Right-click a date, media, processor, Quick Settings or desktop capsule | Open the corresponding shortcut menu. Use Up, Down and Enter in a menu. Esc or an outside click dismisses it. |
| Arrow keys in the pinned grid | Move the highlight. Enter opens the app. The context-menu key or Shift + F10 opens its menu. |
| All apps | Use the wheel or Page Up and Page Down to change pages. Select an icon with the arrow keys. |
| Type in the launcher | Search installed apps, known windows, recent items and settings. Up and Down select a result. Enter opens it. Web searches open the default browser only on selection. |
| Ctrl + Alt + G | Hide or restore Glint if the shortcut is free. Hiding Glint lets the Windows key pass through. |
| Small desktop capsule at the far right | Toggle Show desktop through Explorer. |

You can save up to nine pins. Running apps can extend the dock beyond the pins and wrap onto more rows when needed. If all nine pins are occupied, the pin command identifies the last pin it will replace. Undo restores the previous pin list during the same session.

## Today and System Activity

- Select the date or media capsule for Today. Type a task and press Enter to add it. Select a task to remove it. Today shows the first three tasks.
- Timer and Focus start five- and 25-minute countdowns. Select the same timer again to cancel it. Glint displays completion in the dock.
- Select the CPU capsule, the processor icon in the launcher footer, or the System activity card in Today. The panel expands from the selected control. Esc or × folds it away and leaves the underlying view available.
- **Reduce motion** disables the custom movements for the session. **Lift dock** raises it by 78 logical pixels, useful if another control covers the bottom edge. **Quit** exits Glint.

## Installation and data

The local portable folder contains the executable, source and two optional backgrounds, **Alpine.png** and **BlueHour.png**. Glint leaves Explorer running and preserves your wallpaper and Windows taskbar settings. Win combinations such as Win + E pass through to Windows. Some games, elevated applications, managed devices and other shortcut tools can limit interception or focus changes.

The installed copy uses `%LOCALAPPDATA%\Programs\Glint`. Its Start menu and sign-in shortcuts point to the same executable. The portable app does not add sign-in shortcuts by itself. To remove the installation, quit Glint and remove its Glint shortcuts from the current user’s Programs and Startup folders, then remove the installed Glint folder. The binary is unsigned and runs without elevation.

Preferences and tasks are local to `%LOCALAPPDATA%\Glint`. Dock order, tasks, raised position, auto-hide, Windows taskbar visibility and the Win key preference use `dock.txt`, `today.txt`, `position.txt`, `autohide.txt`, `taskbar.txt` and `native-start.txt`. The optional screen pin is stored in `display.txt`. Device names, network lists and audio session details stay in memory. These preferences are separate from the program. A running timer, an unfinished task entry, the undo history and the motion toggle are session-only.

Glint uses the Windows app catalog, Recent shortcuts, visible window information, current media session, clock and system counters. The app and recent lists refresh on relaunch. The Windows-key handler keeps only the pending side and a shortcut flag. It records no keystrokes. Normal text input for search and tasks is handled in Glint’s focused window. Windows supplies window thumbnails and media metadata. Some apps expose limited artwork, previews or playback controls.

## Build

Use 64-bit Rust on Windows with the GNU toolchain and MinGW-w64, or MSVC and Visual Studio C++ build tools. A resource compiler embeds the icon and file version.

```powershell
cargo build --release --locked
cargo test --release --locked
cargo clippy --release --all-targets --locked -- -D warnings
```

The default build output is `target\release\glint.exe`. The local portable build uses the GNU toolchain. Verify its SHA-256 against `SHA256.txt` with `Get-FileHash -LiteralPath .\Glint.exe`.

The optional `--gpu` flag requests hardware Direct2D painting. The default uses WARP to paint changed surfaces and Windows Composition for motion. Quit the previous instance before switching modes. The optional `--demo` flag supplies a sample name, tasks, music, devices and two display entries. Quick Settings changes in this mode affect only the demo. It skips global shortcuts, taskbar management and the Win key hook. Launch and desktop actions remain live.

See [design and performance](Design-and-performance.md) for implementation details, measurements and limits.
