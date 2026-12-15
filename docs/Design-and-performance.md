# Glint 0.7.1 design and performance

## How the glass moves

The upper edge of the source pill stretches into the droplet. The two shapes share five poses at the neck. At full extension on the media pill, the glass rises 22.5 device-independent pixels. Smaller buttons use a shorter pull. The outline tapers toward the nearer end of the app strip when the launcher opens from the first icon.

At release, the tip pulls down first. The shoulders follow about 9 ms later and the outer rim follows about 16 ms later on the standard 338 ms curve. The center dips by roughly 4.5 pixels, rises about 2.3 pixels and settles in progressively smaller waves. The bottom edge stays in place. The foreground can lift slightly with the glass while icons and text keep their proportions and click targets.

Windows Composition interpolates the curves. The Rust code sets up the keyframes once at the start of each movement. The backdrop, rim and text clip use the same geometry, including during the clock wipe. A quick reversal takes the current pose back toward the pill. If the clock is resizing or the previous movement was interrupted, both outlines follow the remaining return path until the glass is back at rest.

| Interaction | Configured duration |
| --- | --- |
| Quick Settings and large dock flyouts | 338 ms |
| Today | 378 ms including a 45 ms lead for the clock |
| Launcher and compact menus | 298 ms |
| Small previews under 85 logical pixels in height | 233 ms |
| Clock retraction and return | 198 ms and 231 ms |
| Full return | 214 ms for the card, about 111 ms more for the pill to settle |

The timings describe the motion curves. Actual presentation depends on the display, graphics driver and workload. **Reduce motion** skips the droplet, rebound and clock wipe.

### Checks on 0.7.1

- All 39 release tests passed, including checks for the neck join at both ends of the app strip, fixed bottom edge, decreasing rebound height, clock wipe and interrupted returns. The live device test only read state. Rustfmt and Clippy with warnings denied passed.
- The isolated demo passed 227 UI assertions and then moved between five simulated screen layouts. Frame captures covered normal opening, landing and interrupted motion on the clock, media, Quick Settings and launcher controls. The preview uses the demo with sample data. The full views use native timing reconstructed from capture timestamps. The close-ups replay the same movement at roughly one-third speed.
- A separate hidden demo ran 80 interrupted animation cycles and 15 cycles with Reduce motion. All 793 checks passed, including removal of the temporary shape after each batch. The process used 582 to 585 handles at the end of the five batches.
- On the installed copy at 2880 × 1800 and 200% scale, Today shrank the clock from 408 to 180 screen pixels. Its right edge stayed at 778 pixels and the other five controls kept their positions. The 844-pixel Quick Settings panel opened above the second pill. The launcher, Escape, auto-hide, click-through and hidden Windows taskbar were checked after the upgrade.
- During 30.47 seconds at idle, the app averaged 33.92 MiB of private memory and 106.95 MiB of working set. The helper averaged 1.68 and 10.00 MiB respectively. Together they used 31.25 ms of CPU time, roughly 0.10% of one logical processor. Private memory and working set overlap. These figures measure a short period on this machine and cannot establish an improvement in Windows-wide performance.

## Earlier releases


## From pill to card in 0.7

The dock centers the full row of controls and running apps. The status controls now sit beside the battery. A 204 DIP clock pill reduces to 90 DIPs while Today is open, keeping its right edge fixed. The clock face has its own surface. A single animated rounded geometry clips the text and draws the rim while the text moves behind the edge. The battery is painted at its final size throughout.

Windows Composition interpolates Direct2D paths between the bulge, pinch, detached drop and card. A second contour recedes into the source. A gradient stroke keeps the rim open across the neck until it separates. As the drop expands, the card fades in with uniform scaling and animated corner radii. The shape is bounded to the travel area and removed after the motion. Neither a video nor generated reference images ship in the executable.

| Interaction | Configured animation duration |
| --- | --- |
| Quick Settings or System Activity from the dock | 306 ms |
| Today | 352 ms including a 49 ms lead for the clock |
| Clock retraction and return | 198 ms and 231 ms |
| Launcher from the Windows control | 274 ms |
| Card returning to a pill | 202 ms |
| Quick Settings page slide | 174 ms |

These times describe the curves. Actual presentation depends on Windows, the graphics driver, refresh rate and workload. Placement that cannot support an upward drop, such as the System Activity button inside Today, uses a local rounded expansion. Interrupted openings have a short exit. Reduce motion bypasses the curves.

The Quick Settings surface holds the colored glass and stays still as the content changes pages. The controls have independent drawing surfaces for the audio, microphone, mixer and brightness sliders. Each drag updates only its own meter and the status glyph if needed. The radio cards and sliders use native resolution artwork and DirectWrite labels. The blue and indigo buttons, blue and amber rails, white handles, grouped device rows and mint microphone track follow the two design references.

### Verification for 0.7

- The release passed 35 tests, including a read-only check of the laptop's audio, wireless, display and brightness support. Rustfmt and Clippy with warnings denied passed.
- An isolated demo exercised 227 UI assertions before relocating the window to five simulated display layouts. It checked opening and dismissing cards mid-animation, stable pill positions, radio and mute controls, higher and lower slider limits, network and audio session pages, keyboard operation, menus and auto-hide. A burst of 241 pointer events reached the correct final volume. Device changes used sample data. One physical display was available.
- On the installed copy at 2880 × 1800 and 200% scaling, the dock had equal 338 px margins. Today reduced the left pill from 408 to 180 px. The other five controls retained identical positions. The 844 px Quick Settings panel opened above the second pill. The launcher, Escape, auto-hide, click-through and hidden Windows taskbar were checked in the same session.
- In a 30.46 second idle sample after using the panels, the dock averaged 41.83 MiB of private memory and a 105.29 MiB working set. The taskbar helper averaged 1.61 MiB and 9.96 MiB respectively. The two processes used a combined 31.25 ms of CPU time, about 0.10% of one logical core. Private memory and working set measure different things and share some of the same pages. This short observation cannot establish an improvement in Windows-wide performance.

The sections below preserve earlier implementation notes and measurements for comparison.

## Quick Settings and displays in 0.6

In 0.6, the status capsule sat between the CPU and desktop controls. A click expands a glass panel from the capsule. The right-click menu, launcher button and search results lead to the same pages. Each slider has a separate Direct2D drawing surface. The UI paints the moving control immediately. Device calls run on independent audio, wireless and brightness workers. Drag updates for the same control can coalesce. Releasing a slider requests the current device value, and sequence numbers discard stale replies. Polling for these devices pauses while the dock is tucked away.

- Windows supplies the current connection and radio states. A switch click requests [radio access](https://learn.microsoft.com/en-us/uwp/api/windows.devices.radios.radio.requestaccessasync?view=winrt-26100) on the UI thread. Listing nearby networks requires an explicit action because of [Windows Wi-Fi location access](https://learn.microsoft.com/en-us/windows/win32/nativewifi/wi-fi-access-location-changes). The network list uses the results Windows has available. Glint asks Windows to join saved profiles. Windows handles passwords and Bluetooth pairing.
- The [Core Audio endpoint](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nn-endpointvolume-iaudioendpointvolume) and session controls target the current default multimedia devices. An edit checks the endpoint or session identity so a disconnected device or an app that exits cannot redirect a drag. The microphone control changes the default recording endpoint. Apps using another recording device can still receive audio.
- The brightness page uses the active internal display’s WMI provider and [WmiSetBrightness](https://learn.microsoft.com/en-us/windows/win32/wmicoreprov/wmisetbrightness-method-in-class-wmimonitorbrightnessmethods). External monitor hardware brightness is outside this control. Advanced device and display configuration uses [Windows Settings links](https://learn.microsoft.com/en-us/windows/apps/develop/launch/launch-settings).
- Glint tracks one dock across the desktop. It reads work areas, coordinates, DPI and refresh rates when the display arrangement changes. The taskbar guard tracks each Explorer taskbar that it hides. If a pinned screen disappears, Glint uses the primary display and keeps the pin for reconnection.

### Verification on this laptop

The release passed 32 Rust tests, including a read-only laptop check and the device worker queues. Clippy passed with warnings treated as errors. The hardware check detected an output, a microphone, seven playback sessions, Wi-Fi, Bluetooth, one connected Bluetooth device, one display and readable internal brightness. The test prepared the brightness method parameters without executing it. No real connections, radio states, volume, microphone or brightness values were changed for testing.

An isolated UI build passed 75 checks of page navigation, slider and mute input, sample networks, radio switches, display choices, context menus, launcher search and auto-hide. A burst of 241 queued pointer events reached the intended final volume. Five simulated screen layouts exercised actual native window placement and opening the panel at several scales, including portrait. Multi-monitor hot-plug and switching between two physical screens still need real hardware.

The installed executable first showed its dock after 161 ms in one launch. The live input check found a 184-pixel status capsule and an 844-pixel panel at 200% scaling. Escape closed the panel and the tucked dock released its hit areas. The native taskbar remained hidden.

In a 20.54-second sample after opening and dismissing Quick Settings, the main dock averaged 34.15 MiB of private memory and a 102.61 MiB working set. The taskbar guard averaged 1.61 MiB private and a 9.93 MiB working set. The two processes together used about 0.047 CPU seconds, or 0.23% of one logical core during this interval. These are short measurements of Glint on this machine. They cannot establish a system-wide performance improvement.

The following sections record prior releases and their original measurements.

## Changes in 0.5

- The saved pin list stays separate from running app groups. The dock enumerates visible top-level windows, including minimized windows, on the active desktop. It filters out shell surfaces, hidden tools and cloaked windows. Grouping uses catalog matches with executable identity as a fallback. Programs missing from the app catalog can use their executable artwork. Icon loading runs on a worker thread.
- Shell notifications prompt a refresh after windows are created or destroyed. Glint also checks when revealing the dock and while it is visible. It keeps the window list stable during menu, picker and search interactions. Switching focus preserves icon order. Each unpinned group disappears after its last window closes.
- The app strip can grow beyond the saved pins and wrap when space is tight. Numbered badges distinguish multiple windows. A group opens a picker with five thumbnails per page. Thumbnails, labels and hit targets share the same positioning, including a partially filled last page.

### Verification on the laptop

Glint grouped three real minimized Windows Terminal windows. Selecting each of two temporary test sessions restored the chosen window and gave it focus. The test sessions then exited. A seven-window fixture verified that selecting the first thumbnail on page two targeted window six. A separate installed test opened a minimized program and measured a 64-pixel increase at the right edge of the dock at 200% scaling. The dock returned to its original width when the test app closed. All 24 Rust tests passed, including grouping, removal, stable order, large sets of apps and multiple preview pages.

The measurements in the sections below refer to earlier builds.

## Changes in 0.4

The Windows taskbar stays hidden while Glint manages the primary display, even at the last pixel of the screen. The Windows-logo menu includes **Show Windows taskbar** and **Hide Windows taskbar**. Glint preserves the existing Explorer taskbar preferences. A windowless helper watches the main process and remembers which taskbar it hid. It restores that window when the main process exits or the user hides Glint with Ctrl + Alt + G. A taskbar already hidden by another app is left alone. The helper checks for Explorer window changes every 220 ms. A newly created taskbar may be briefly visible while Explorer restarts.

The reflection uses the latest pointer position directly. Version 0.3 restarted an 82 ms animation on every move. Closely spaced moves could repeatedly interrupt the transition. The current build reuses the same visual as the pointer crosses menu items and only changes geometry when the card dimensions change. The menu glow uses about 30% of the previous opacity. Curved glints on the edges remain visible. The Today panel uses separate visuals for its hover selection and task checkmark, avoiding full panel repaint during a sweep.

### Pointer sweep measurements

The test drove a Glint test window with repeated horizontal pointer moves at 1,300 physical pixels per second across one menu row. A DXGI desktop duplication probe tracked the position of the brightest section of its upper glass rim at presentation time. Each sample covered 2.88 seconds after warm-up on this laptop at 2880 × 1800 and 120 Hz.

| Requested interval between inputs | Distinct positions in 0.3 | Distinct positions in 0.4 | Updates per second in 0.4 | Median interval in 0.4 | 95th percentile in 0.4 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 3 ms | 1 | 346 | 120.1 | 8.31 ms | 8.86 ms |
| 8 ms | 15 | 334 | 116.0 | 8.33 ms | 9.40 ms |

These counts describe the visible warp in a controlled menu sweep. They do not measure the frame rate of other apps, physical mouse latency or overall system performance. Timing and scheduling vary with load.

### Installed 0.4 checks

- Windows kept the taskbar window hidden in all 109 visibility samples with the pointer held on the last screen pixel for 1.7 seconds. Glint appeared at that edge, then stopped intercepting clicks when it slid away.
- The context menu restored and hid the taskbar. Ctrl + Alt + G, normal quit and restart restored and hid it as expected. The test verified both Windows keys and a Windows shortcut.
- All 21 Rust tests passed. Formatting and Clippy with warnings denied passed. The previous launcher timings and older resource measurements below refer to the versions named in their headings.


## Changes in 0.3

- Glint checks pointer position every 48 ms while auto-hide is enabled. Pausing in the last 12 logical pixels of the work area under the dock triggers a reveal after two consecutive samples. The direction reverses smoothly if the pointer returns mid-transition. Dragging suspends the trigger. The gap below a raised dock is part of its active area.
- After 410 ms away from the dock, Glint clears its hit targets and slides down over 148 ms. It then assigns an empty window region. Even clicks over the old pill positions go to the app underneath. A reveal takes 182 ms. Opening the launcher from the keyboard skips this slide. The dock stays available during active interactions and panel transitions.
- While tucked away, Glint skips regular processor and clock drawing and periodic window enumeration. The system counters still sample in the background, so the next view has recent data.
- The glass effect uses two small shared textures, one for a blue-violet reflection and one for curved glints along the edges. A radial gradient lights the rim. The reflection tightens on entry over 260 ms. The Windows compositor follows the pointer with an 82 ms easing curve. It reuses the textures and animation as the pointer moves. Labels stay at their original resolution. Reduced motion removes the easing and scaling.
- The launcher measurements and recorded walkthrough below refer to 0.2. They have been retained for comparison.


### Installed 0.3 checks

On the 2880 × 1800 primary display at 200% scaling, a probe at the lower edge found the media pill interactive after 83 ms in one run. This measures input availability. The visual slide takes longer to settle. Moving away with the right-click menu open kept the dock interactive. After dismissal, a window check at each of the five former dock positions found the underlying windows. Both Windows keys opened the launcher and the native taskbar stayed at y = 1798. The app also passed its 19 Rust tests, formatting and Clippy with warnings denied.

In a 20.28-second idle sample with the dock tucked away, Glint used 46.875 ms of process CPU time, about 0.23% of one logical processor. The working set ranged from 83.67 to 83.78 MiB. Private bytes ranged from 25.96 to 26.52 MiB. These are short measurements of the Glint process on this laptop. Desktop Window Manager, other processes and power draw were outside the sample.

## What makes the reference feel smooth

The [Oriel clip on X](https://x.com/tryoriel/status/2130777163905257561) shows a compact dock that expands into several related views. The original video is 1920 × 1080 at 60 fps. Review samples were available up to 720p. The times below refer to visible interactions in the clip.

| Clip time | Motion and layout | Glint implementation |
| --- | --- | --- |
| 0:00–0:02 | Five dark capsules float a few pixels above the bottom. The media capsule is taller. The recording zooms toward them. | Keep the media control near the screen center. Fit adjacent capsules into the work area. Leave the desktop still while controls move. |
| 0:02–0:06 | Nearby icons grow together. Three previews share one floating frame. A close button appears only on the hovered window. | Magnify the nearest icon up to 1.51× and move neighbors apart. After 265 ms of hover, open a grouped panel. Ask Windows for live thumbnails only while the group is visible. |
| 0:07–0:09 | A notification briefly takes the place of the song. | Use this space for available media, the current date, or a running timer. Glint does not read notification contents. |
| 0:09.85–0:10.35 | The central capsule stretches upward. A tall panel appears as the date and app icons move aside. | Keep the bottom edge fixed. Open Today in 238 ms. Move its neighbors over 178 ms and reveal the controls through an expanding rounded clip. |
| 0:14–0:17 | The launcher opens into a six-column grid above a two-column recent list and account strip. | Use 18 large app icons, the current username, a recent list and Windows actions. Grouped small controls remain close to the dock. |
| 0:17.5–0:21 | The panel becomes shorter and wider as typing begins. Results sit to the left of a stable action pane. | Transition from a 642 × 634 launcher to a 738 × 419 search panel in logical pixels. Match installed apps, open windows, common settings and local recent items. |
| 0:22–0:28 | The video finishes with a title and brand animation. | These elements belong to the video and are omitted from the desktop. |

Glint uses a [Windows host backdrop brush](https://learn.microsoft.com/en-us/uwp/api/windows.ui.composition.compositor.createhostbackdropbrush) behind a rounded clip. A narrow rim, a soft shadow and a tinted gradient let more wallpaper color through at the lower edge. Windows transparency and power settings affect the result. This is a frosted glass treatment without optical refraction.

## Changes in 0.2

**Opening the launcher.** Glint prepares the pinned grid after the app catalog loads. A Win tap reattaches the existing visuals. The glass clip grows from the media capsule while the contents scale uniformly. The media capsule fades out under that expansion. The launcher animation runs for 194 ms, and closing takes 152 ms. A second tap or Esc returns focus to the previous window when Windows permits it.

**Windows key.** A dedicated thread uses a [low-level keyboard callback](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc). The callback tracks the Windows-key side and whether a shortcut was used. It forwards normal modifier presses and combinations. On a lone release it uses [SendInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput) for a non-text modifier mask and release, then posts the launcher command. If Windows restricts the operation, the event passes through. The callback stores no key history or typed characters. Choosing Windows Start in the logo menu removes the hook. The standalone demo skips the hook.

**Icons and hover.** A background worker reads the original Windows app catalog objects with [IShellItemImageFactory](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellitemimagefactory-getimage). It asks for 256-pixel artwork, normalizes alpha, removes excessive transparent padding and filters to an appropriate cache size. At 200% scaling the limit is 128 pixels, sufficient for the largest search icon at 124 physical pixels. Smaller originals retain their available detail. The dock and launcher paint into higher-density surfaces for magnification. The pinned grid enlarges the hovered icon by 17% over 156 ms while its label stays still. Moving among apps uses compositor transforms and a sliding highlight.

**Anchored panels.** A right click opens a Glint menu without editing the dock. Explicit edits support one level of undo. System activity opens from the CPU capsule or launcher control, or unfolds downward from the Today card. It has a separate surface and an independent close animation. The media icon is a circular center crop. The charging symbol is a 7.3 logical pixel vector path centered in the 12-pixel-high battery body, excluding its terminal.

## Measurements on the target laptop for 0.2

Windows 11 Home build 26300, 16 logical processors, Intel Arc 140T graphics, 2880 × 1800 at 200% scaling, 120 Hz. The release executable is 725 KiB. These short measurements describe Glint on this computer.

### Launcher motion

| Observation | 0.1 | 0.2 |
| --- | ---: | ---: |
| First noticeable screen change, median | 23.3 ms | 15.0 ms |
| Near-full launcher height, median | 116.4 ms | 73.5 ms |
| Last noticeable change, median | 389.4 ms | 214.3 ms |
| Top edge overshoot, median | 78 px | 10 px |
| Median interval between observed changes | 8.36 ms | 8.30 ms |
| 90th percentile interval | 9.83 ms | 9.84 ms |
| Largest observed interval | 18.98 ms | 19.85 ms |

The median time to settle fell by about 45%. Both releases were close to the display’s refresh interval. The most noticeable improvements came from shortening the motion and reducing overshoot. The sample cannot establish a sustained frame-rate increase.

Each release ran five opening cycles in demo mode against a controlled light background, with no screen recording in progress. An external test sent Glint’s open command after initialization and sampled a 40-pixel vertical stripe at 40% of screen width. It used [DXGI desktop presentation timestamps](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/ns-dxgi1_2-dxgi_outdupl_frame_info). A change counted when more than 48 sampled color components differed by more than three levels. The near-full threshold required the dark top edge to reach row 628 or above and over 800 dark rows. The settled top edge was at row 510. Time starts at the open request, excluding physical keyboard latency, and the last change is an estimate over 540 ms. Intervals pool the observations within each build. Coalesced or visually unchanged frames may be absent. See [per-run measurements](Launcher-measurements.csv).

### Installed application

After updating the normal installation, both Windows keys opened the launcher with focus. A second tap closed it and returned focus to the test window. A registered Win + F13 combination reached the other window. The top of the native auto-hidden taskbar stayed at pixel 1798 on the 1800-pixel-tall screen. A right click in the installed dock displayed the menu, and pressing Esc left the saved pins identical.

| Measurement | Installed 0.2 |
| --- | ---: |
| First visible window in the update check | 151 ms |
| Working set over 45.54 seconds of idle sampling | 80.50–80.86 MiB |
| Private committed memory | 23.75–25.95 MiB |
| Process CPU time | 15.625 ms |
| Approximate share of one logical processor | 0.034% |
| Handle count | 553–555 |

The CPU reading is one accounting increment, so treat the percentage as approximate. The working set includes resident shared pages. Private bytes measure private committed memory and overlap with the working set. The earlier 0.1 test after eight cycles measured 41–49 MiB working set and about 20–21 MiB private. The idle tests were separate runs with different histories. Keeping sharper textures and the launcher ready has a memory cost. No system-wide speedup or memory reduction is claimed.

During development, a build that preloaded the first All apps page and used larger cached bitmaps measured about 52 MiB private in a short demo trial. The lighter configuration measured 28 MiB in that test. The release starts loading the first All apps page on hover or selection. It trims extra icons and the detached All apps page 30 seconds after returning to the dock. The pinned launcher stays ready.

## Resource use and verification for 0.2

- Rust waits for Win32 messages. Windows Composition runs visual changes. Direct2D and DirectWrite paint only surfaces that need an update. Changed surfaces use WARP by default. The optional `--gpu` flag tries hardware rasterization. The compositor, graphics driver and other processes are outside the process CPU figures.
- The CPU chart updates every two seconds. The dock checks window indicators about every six seconds while idle. Media checks run separately every four seconds. Hidden mode pauses regular polling. A countdown can still tick.
- [DWM thumbnails](https://learn.microsoft.com/en-us/windows/win32/dwm/thumbnail-ovw) are released when previews close. Glint has no screen recorder, system memory cleaner, background service, scheduling changes or power-plan changes.
- Sixteen Rust tests passed. Formatting and Clippy with warnings denied also passed. A scripted UI exercise covered ten right-click targets and verified identical dock pixels before and after dismissal. Additional tests covered rapid toggles, 135 hover transitions, unpin, undo, reorder, click-away dismissal, keyboard selection and all three System activity entry points.
- The 21.6-second walkthrough uses a controlled desktop, sample windows, example tasks, a sample track and scripted pointer input. The test harness drives Glint’s own UI. The camera and pointer overlay are added during playback. The recording is encoded at 120 fps and includes held frames. The stills use native desktop pixels before camera moves. The Home / X example uses square test artwork to exercise the same circular mask as live media.
- The target is Windows 11 on the primary display. Different hardware, icon resources, games and heavy GPU workloads can affect precision and frame pacing. The current dashboard focuses on local tasks, media, time and system counters. It does not implement the reference’s notification stream, cloud calendar, weather or window-layout manager.

### Repeat the idle measurement

To repeat the earlier measurement for the main dock, run this in PowerShell with the launcher closed. Keep the pointer off the dock while measuring. Version 0.4 also runs a small taskbar helper. Its usage is separate from this measurement.

```powershell
$p = Get-Process -Name Glint -ErrorAction Stop | Where-Object { $_.MainWindowHandle -ne 0 }
$watch = [Diagnostics.Stopwatch]::StartNew()
$before = $p.TotalProcessorTime.TotalMilliseconds
$samples = foreach ($i in 1..45) {
    Start-Sleep -Seconds 1
    $p.Refresh()
    [PSCustomObject]@{
        WorkingSetMiB = $p.WorkingSet64 / 1MB
        PrivateMiB = $p.PrivateMemorySize64 / 1MB
    }
}
$cpuMs = $p.TotalProcessorTime.TotalMilliseconds - $before
$seconds = $watch.Elapsed.TotalSeconds
$samples | Measure-Object -Property WorkingSetMiB, PrivateMiB -Minimum -Maximum
"Average CPU as percent of one logical processor = {0:N3}" -f ($cpuMs / (10 * $seconds))
```
