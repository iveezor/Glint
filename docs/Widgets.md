# Glint widgets on the Windows desktop

**Local build 0.13.14 · December 17, 2026**

## Desktop widgets

Open **Desktop tools → Widgets**, right-click the far-right desktop pill and select **Desktop widgets**, or tap Win and type **widgets**. The picker opens with no cards selected on first use. Click a preview to add it to the Windows desktop. Click it again to remove it. Use the six tabs, arrow keys or mouse wheel to browse. **Open Windows widgets** still opens the Windows board.

Choose up to six cards. Drag a card by its background to move it between screens. Pull any edge or corner to resize it proportionally from 70% to 200% as space allows. Press Esc during a drag to cancel. Right-click the card to remove it. Glint remembers the size and location for each card. **Ctrl + Alt + G** hides or restores both Glint and your cards.

| Group | Cards and controls |
| --- | --- |
| Time | Digital clock, Analog clock, World clocks and Day progress open the calendar. World clocks compares local time with Reykjavík and Tokyo. |
| Dates | Calendar, This week, Year progress and Weekend open the calendar. Weekend counts down to Friday in the Israel time zone and Saturday elsewhere. |
| Tasks | Click a row in Today or the circle on Next task to complete a task. Click the title to open Today. Focus and Five minutes start or stop Glint’s shared timer. Starting one replaces the other. |
| Audio | Now playing has previous, play or pause, and next. Click the volume track, brightness arc or a mixer slider to adjust a supported level. Click the heading to open controls. |
| System | Battery opens power settings. Processor and Memory open System activity. Storage shows free space on the Windows drive and opens Windows storage settings. |
| Devices | Wi-Fi and Bluetooth open their respective controls. The Bluetooth switch toggles the radio when supported. Workspace opens the window switcher. Phone link shows transfer status and opens the pairing panel. It never starts a transfer on its own. |

When you move or resize a widget on a manually arranged desktop, Glint shifts shortcuts around the widget. It tries to return them to their original positions when you move a card away, remove it or quit. Moving a shortcut yourself takes priority. **Align icons to grid** can make movement appear stepped. If **Auto arrange icons** is on, Glint looks for room for the card instead. Glint keeps Windows’ icon visibility and arrangement settings intact. Widget contents, including tasks, media and device names, are visible to anyone looking at your desktop.

## How placement works

Glint reads the Windows desktop through [IShellWindows](https://learn.microsoft.com/en-us/windows/win32/api/exdisp/nf-exdisp-ishellwindows-findwindowsw). A worker samples [item positions](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifolderview-getitemposition), [spacing](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifolderview-getspacing) and [Auto Arrange](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifolderview-getautoarrange). If icons are hidden, it leaves them alone. The worker skips positioning when Explorer enforces automatic arrangement or reports a mirrored layout.

The planner reserves card bounds and checks space on the same monitor before moving any shortcuts. During a drag the latest bounds supersede earlier samples. Each transition takes about 150 ms with motion enabled. The worker batches changed positions using [SelectAndPositionItems](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifolderview-selectandpositionitems), following [Microsoft’s guidance for desktop programs](https://devblogs.microsoft.com/oldnewthing/20211122-00/?p=105948). It verifies the final positions against Explorer and attempts a rollback if Explorer rejects them. The files themselves stay put.

Glint stores monitor and item tokens, grid spacing and coordinates in `widget-icon-layout.json` in its local settings folder. It checks these values before restoring shortcuts. Manual changes, changed display geometry and occupied old locations take priority. When the final widget is removed while desktop icons are hidden, the worker can retry restoration after the icons become visible.

## Regression checks

Run the native tests with `cargo +stable-gnu test --locked --offline`. The layout tests cover negative display coordinates, changes of scale, dense and sparse grids, cancellation and restoration. For a live pass on a disposable Windows desktop, test with icons visible, then hidden, with and without Auto arrange and Align icons to grid. Drag a card between screens, resize it onto occupied cells and remove it. Check the shortcut positions after a manual move, a display change and an Explorer restart.
