# Glint 0.13 for Windows 11

Glint is a native Rust dock and launcher for Windows 11. Use the [Windows 11 installer](../README.md#install-glint) or [build the project](../README.md#build-on-windows). If Glint is already running, launching it again toggles the current launcher.

**Tap either Windows key to open Glint.** Type to search, tap Win again to close, or press Esc to step back. Right-click the Windows logo and choose **Use Windows Start for Win** to return the key to the Windows shell. Choose **Use Glint for Win** to switch back. Ctrl + Esc remains available for Windows Start.

## The dock

The dock groups the clock and battery, Desktop tools and Quick Settings, media, apps, System Activity, Task view and Show desktop. The full strip stays centered as windows appear and close.

Tap **Win** or click the **Windows logo** to open Home. The **center pill** showing your media title grows in place. The same pill holds Home, All apps and Search. The neighboring controls make room, and your running apps stay within reach.

Click the center pill to open **Today** with media, timers and tasks. Press **Esc** or click outside to close it. The clock, battery, system controls and activity indicator each expand in their own position.

Hover over an app to lift its icon. The upper edge follows the icon and leaves room for its count badge. After a brief pause, a preview appears. Move across the icons and the frame slides along the dock, growing or shrinking to fit the windows for each app. Move up to select a window. Use the wheel or arrows for groups larger than five. A short last page keeps the arrows in the same place. If you close a window, the others slide into the space it leaves.

For instant transitions, open **System activity** and choose **Reduce motion**.

## Calendar and Desktop tools

Click **the date or time** to browse the month. Select any day to see how far it is from today. Arrow keys change the selection by a day or a week. Page Up and Page Down change the month, and Home jumps to today. **Focus** starts the 25-minute timer. **Today view** opens your tasks and media. The calendar uses the local clock and has no calendar-account connection.

Click **the battery** for power controls. Click **the chevron beside Wi-Fi** for Desktop tools. You can also select **Tools** in Quick Settings or search for **desktop tools** with Win.

| Destination | What opens |
| --- | --- |
| File Explorer | Windows File Explorer. **Win + E** and the **Explorer** button at the bottom of the launcher open it too. |
| Task view | Windows’ open windows and virtual desktops. The left button in the far-right capsule does the same thing. The right button shows the desktop. |
| Notifications, Widgets, Search | The corresponding Windows views. Search here uses Windows Search. Typing after Win searches Glint. |
| Clipboard, Cast, Screenshot | Windows clipboard history, wireless display picker or screen snip. Windows may ask you to enable a feature. |
| Tray icons | Glint steps aside while the actual Windows tray is available. This gives each tray app access to its own menus. |
| Next keyboard | Switch to the next installed input language or layout. |
| Accessibility, Task Manager, Power… | Windows accessibility settings, Task Manager, or the Windows power dialog. You choose and confirm any power action in Windows. |

If Glint normally hides the taskbar, a tray visit lasts at least about 3½ seconds. Move away and return focus to an app to end the visit. Glint also takes the bar back when you reopen its launcher, or after about 45 seconds if the tray keeps focus. The visit leaves your taskbar preference alone. With Windows auto-hide enabled you may need to touch the screen edge.

## Notifications

A new Windows app alert briefly replaces the media title in the center pill. When you dismiss it or it expires, the current title eases back into view. Click the pill to read the details in Today. Click the alert row to open **Windows Notification Center**, or use **Win + N**. The × dismisses only the Glint copy. Your Windows banners and notification history keep their usual settings.

- Right-click the center pill for **Pause dock notifications** or **Show dock notifications**. If Windows needs permission, choose **Allow notifications** there. If access is blocked, **Notification access** opens Windows Settings.
- Glint uses Windows notification access to check which alerts are new. It skips existing history on launch and resume. It keeps the displayed message in memory and never writes notification content to disk. Hiding Glint with **Ctrl + Alt + G** pauses the listener.
- An alert can briefly reveal an auto-hidden dock without taking keyboard focus. The most recent alert waits briefly while you finish using another menu or preview. Hover over the center pill or leave Today open to keep reading. Glint skips app alerts when Windows reports a restricted notification mode. Apps that draw their own overlays outside Windows notifications may have nothing for Glint to display.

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
| Notifications | Open Windows Notification Center. Search for **notifications** in the launcher for Windows preferences. |

Use Tab or Up and Down to select controls. Left and Right adjust the selected slider by two points. Home and End jump to the limits. Space toggles mute on an audio slider. The mouse wheel adjusts the slider under the pointer. Esc steps back, and **×** closes the panel.

Windows can ask for radio permission when you first use a switch and for location access when you request nearby Wi-Fi networks. Glint only reads nearby networks when you open or refresh that page. It leaves passwords and pairing codes to Windows and does not record microphone audio. If access is restricted, use **Windows settings** at the bottom of the page. Changing a radio can disconnect devices or interrupt network access.

## Phone transfer

Use the same trusted home or office network on both devices. The PC can also use Ethernet on that network. The phone only needs its camera and a modern browser.

1. Open **Quick Settings → Phone** or tap Win and type **send files**. Select **Show QR code**. Opening the panel alone leaves the connection off.
2. Scan the code with your phone. Open the page in the phone’s browser. Check that the six digits on both screens match. Choose **Allow** on your PC only when you recognize the device and the digits match. If Glint closed while you were checking a Windows prompt, reopen **Phone**.
3. To send to the PC, tap **Send files to PC** on your phone. Completed files appear in your Windows Downloads folder. Glint adds a number to a duplicate name so the original stays intact. **Downloads** on the PC opens that folder.
4. To send to the phone, select **Choose files** in Glint. You can offer up to 32 files at once. Tap the download button next to a file under **From your PC**. If the browser needs an extra tap, choose **Save** in **Recent transfers**. Remove a file from the PC’s list to stop sharing it. The original stays on your PC.
5. Keep the browser tab open while sending. Use **Disconnect** when finished. A code lasts three minutes. An approved session ends after 15 minutes without transfer activity. A brief connection loss can resume in the same tab for up to 90 seconds. Hiding Glint with Ctrl + Alt + G or quitting ends the session.

**Network and privacy.** The PC serves the page directly over local HTTP. File records are encrypted with a key in the QR code, but someone controlling the network could modify the initial page. Keep the code private and use this only on a network you trust. Glint provides access to the files you choose and can receive uploads into Downloads. It has no cloud relay or directory browser. Browser history and the phone’s downloads are managed by the browser.

**If the page does not open**, check that both devices are on the same private IPv4 subnet. Guest networks can isolate devices. If the PC has several connections, choose **Switch network** and scan the new code. Check Windows Firewall permissions for Glint on the trusted private network. Glint leaves firewall rules alone. Some browsers limit large downloads, especially on phones low on storage. Keep the page open and save files individually. The PC’s Downloads location must support Windows download markers.

## Multiple displays

Glint uses one dock. With **Follow the pointer** selected, pause near the bottom center of a screen to move the dock there, or press Win there to open the launcher. Close any open panel before switching screens. Under **Displays**, select a screen to pin Glint to it. When a pinned screen disconnects, the dock uses the main screen until the pinned one returns. Select **Follow the pointer** to clear the pin.

## Finding open apps

The dock shows your pins first, followed by a divider and other running apps. A white dash means an app has an open window. Minimized windows stay in the dock. An unpinned app leaves the dock when its last window closes.

Click an icon to bring its window forward. Click again to minimize a single active window. Shift-click or middle-click to request another window from an app that supports it. A numbered badge means there are several windows. Click or hover over the icon to see numbered previews, then click the one you want. Use the arrows or mouse wheel for groups larger than five. The × on a preview asks that individual window to close.

Windows Terminal gets one icon for all its open windows. Tabs inside a single window stay inside Terminal. The dock follows app windows on the current Windows desktop, excluding hidden utilities and background processes.

## Windows taskbar

Glint hides the Windows taskbar on all displays, including when Glint slides out of sight. Right-click Glint’s Windows logo and select **Show Windows taskbar** to restore it. Choose **Hide Windows taskbar** to switch back. Glint remembers the choice.

To temporarily switch back to Windows, press **Ctrl + Alt + G** if the shortcut is available. Press it again to return to Glint. **Quit Glint** also restores the taskbar. Windows keeps its own taskbar preferences, including auto-hide. This means you may need to touch the bottom edge to see it after restoring it.

While hiding the taskbar, Glint starts a second windowless Glint process. This helper restores the taskbar if the main app closes or exits unexpectedly. Use the menu to quit normally. If you force both processes to end together, restarting Explorer from Task Manager can recover the Windows taskbar.

## Auto-hide and pointer effects

The dock slides away about half a second after you move away. **Pause just above the bottom center of the screen** to bring it back. You can also pause anywhere along the lower edge under the dock. The very bottom pixel works with the Windows taskbar hidden. The dock stays open while you use a menu, preview, launcher or Today. Tap Win to go straight to the launcher even while the dock is tucked away.

Right-click Glint’s Windows logo and choose **Keep dock visible** to pin the bar or **Auto-hide dock** to have it slide away. Glint remembers the choice. **Lift dock** raises it by 78 logical pixels. **Return dock to bottom** restores the normal position. While Glint replaces the Windows taskbar, the dock follows the physical edge of each display, even if Windows keeps space reserved for its own taskbar.

The dock and panels have a matte graphite finish. Moving between controls highlights the section you can click. Choose **Reduce motion** in the Windows-logo menu to skip transitions, including the clock wipe. **Enable motion** restores the animations.

The strip behind the dock softens toward the lower edge of the display. This background lets clicks through. It fades with the dock. Where the Windows compositor cannot provide live blur, Glint keeps a shaded gradient.

## Dock and launcher

| Control | What happens |
| --- | --- |
| Win, Glint’s Windows logo or Ctrl + Alt + Space | Toggle the launcher. The keyboard shortcuts are available when Windows permits registration and input routing. |
| Hover over an app | The icon lifts. In the compact dock, a short pause shows the app name or matching window previews in pages of five. |
| Click a dock app | Launch it, switch to a running window, or choose among its windows. Click × on a preview to request that window close. |
| Right-click an app | **Pin** or **Unpin from dock** follows the open command. For one live window, **Close window** is last. For several, **Close a window…** opens previews so you can use the × on the right window. Dismissing the menu preserves the order. |
| Right-click the Windows logo | Open desktop controls. **Undo dock change** appears after an edit. **Restore default pins** appears for a custom order. |
| Right-click a date, media, processor, Quick Settings or desktop capsule | Open the corresponding shortcut menu. Use Up, Down and Enter in a menu. Esc or an outside click dismisses it. |
| Arrow keys in the pinned grid | Move the highlight. Enter opens the app. The context-menu key or Shift + F10 opens its menu. |
| All apps | Use the wheel or Page Up and Page Down to change pages. Select an icon with the arrow keys. |
| Type in the launcher | Search installed apps, known windows, recent items and settings. Up and Down select a result. Enter opens it. Web searches open the default browser only on selection. |
| Ctrl + Alt + G | Hide or restore Glint if the shortcut is free. Hiding Glint lets the Windows key pass through. |
| Far-right capsule | The left half opens Task view. The right half toggles Show desktop. |
| Launcher footer | Your name opens Account info. The other buttons open File Explorer, Today, System Activity, Quick Settings, Settings, Desktop tools and power choices. |
| Tab or Shift + Tab | Move between controls. Enter activates the selected control. Ctrl + V pastes text into search or task entry. |

You can save up to nine pins. Running apps can extend the dock beyond the pins and wrap onto more rows when needed. If all nine pins are occupied, the pin command identifies the last pin it will replace. Undo restores the previous pin list during the same session.

## Today and System Activity

- Click **Add to today** or **To do**, type your task, and press **Enter**. Click in the text to position the caret. Drag to select text or use Shift + arrow keys. Ctrl + A selects the draft. Ctrl + V pastes. Home and End jump to either end. Click a finished task to remove it.
- Use the page controls, wheel or Page Up and Page Down to browse three tasks at a time. Select the week to open Calendar or Workspace to open Task view.
- Timer and Focus start five- and 25-minute countdowns. Select the same timer again to cancel it. Glint displays completion in the dock.
- Select the CPU capsule, the processor icon in the launcher footer, or the System activity card in Today. The panel expands from the selected control. Esc or × folds it away and leaves the underlying view available.
- **Reduce motion** disables the custom movements for the session. **Lift dock** raises it by 78 logical pixels, useful if another control covers the bottom edge. **Quit** exits Glint.

## Installation and data

Glint leaves Explorer running and preserves your wallpaper and Windows taskbar settings. Win combinations such as Win + E pass through to Windows. Some games, elevated applications, managed devices and other shortcut tools can limit interception or focus changes.

The MSI installs to `%LOCALAPPDATA%\Programs\Glint` and creates a Start menu shortcut. An interactive install launches Glint when it succeeds. A silent deployment, repair or removal skips that launch. Quit Glint before a manual upgrade or uninstall. To remove it, open **Settings → Apps → Installed apps**. The initial installer has no Windows publisher certificate.

### First launch

Setup appears full screen once. Type the display name you want in Today. Pause briefly to see a preview. Leaving the field blank keeps your Windows account name private. Choose whether to start at sign-in, use the Windows key for Glint, auto-hide the dock and mirror notifications. The example alert belongs to the preview. Windows controls access to real notifications.

Choose **Finish** to save, then **Show my dock**. **Skip setup** keeps the original choices. Closing with Alt + F4 before saving leaves setup available at next launch. Right-click Glint’s Windows button and choose **Run setup again** to revisit any choice. You can also start `Glint.exe --setup`. The WebView2 Runtime is only used for setup.

### Automatic updates

A per-user MSI installation checks the signed GitHub feed shortly after starting and every 15 minutes. On an idle dock it verifies and installs a newer MSI, then starts Glint again. An open menu, timer or active phone transfer delays the restart. Right-click Glint’s Windows button and choose **Pause automatic updates** or **Enable automatic updates**. Older releases and portable copies need a one-time MSI installation to join the channel.

If Windows Installer was busy during a managed deployment, Glint can finish registering the exact installed build in the background. This requires the signed manifest and matching MSI staged in `%LOCALAPPDATA%\Glint\Updates\PendingInstall` and the application in its normal installation folder. Pausing updates also pauses this retry. Glint leaves the dock open while registering the same version.

### Local data

Your display name and setup completion are stored in `setup-v3.json`. The update toggle uses `updates.txt`. Start at sign-in uses your Windows Startup folder. Setup never sends your name or choices to the update service.

Preferences and tasks are local to `%LOCALAPPDATA%\Glint`. Dock order, tasks, raised position, auto-hide, Windows taskbar visibility and the Win key preference use `dock.txt`, `today.txt`, `position.txt`, `autohide.txt`, `taskbar.txt` and `native-start.txt`. The notification switch uses `notifications.txt`. The optional screen pin is stored in `display.txt`. Device names, network lists and audio session details stay in memory. These preferences are separate from the program. A running timer, an unfinished task entry, the undo history and the motion toggle are session-only.

Glint uses the Windows app catalog, Recent shortcuts, visible window information, current media session, clock and system counters. The app and recent lists refresh on relaunch. The Windows-key handler keeps only the pending side and a shortcut flag. It records no keystrokes. Normal text input for search and tasks is handled in Glint’s focused window. Windows supplies window thumbnails and media metadata. Some apps expose limited artwork, previews or playback controls.

## Build

Use 64-bit Rust on Windows with the GNU toolchain and MinGW-w64, or MSVC and Visual Studio C++ build tools. Include windres for GNU or the Windows SDK resource compiler rc.exe for MSVC. The compiler embeds the icon, file version and application manifest.

```powershell
cargo build --release --locked
cargo test --release --locked
cargo clippy --release --all-targets --locked -- -D warnings
```

The default build output is `target\release\glint.exe`. See [download and verification](../README.md#install-glint) for the packaged installer.

The optional `--gpu` flag requests hardware Direct2D painting. The default uses WARP to paint changed surfaces and Windows Composition for motion. Quit the previous instance before switching modes. The optional `--demo` flag supplies a sample name, tasks, music, devices and two display entries. Quick Settings changes in this mode affect only the demo. It skips global shortcuts, taskbar management and the Win key hook. Desktop tools skip system shortcuts in demo mode. Some app and settings links still open real windows.

See [design and performance](Design-and-performance.md) for implementation details, measurements and limits.
