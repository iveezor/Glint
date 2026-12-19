use super::*;
use placement::{Edge, Pose};
use std::cell::Cell;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::UI::Composition::SpriteVisual;
use windows_numerics::Vector3;

const STACK: u32 = WM_APP + 103;
const RESORT: usize = 1;
const DRAG: usize = 2;
const CLASS: PCWSTR = w!("Glint.DesktopWidget");
const FLAT: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0 | SWP_NOSENDCHANGING.0);
const NULL: HWND = HWND(std::ptr::null_mut());

#[derive(Clone, Copy)]
struct Press {
    hwnd: HWND,
    cursor: POINT,
    original: Pose,
    current: Pose,
    base: (f32, f32),
    edge: Edge,
    moved: bool,
    preview: Instant,
}

struct Surface {
    node: SpriteVisual,
    grip: SpriteVisual,
    base: (f32, f32),
    scale: f32,
    zoom: f32,
    animate: bool,
    hover: u8,
}

pub(super) fn bind(card: &Card, grip: &Layer, zoom: f32) {
    SURFACES.with_borrow_mut(|map| {
        map.insert(
            card.hwnd.0 as isize,
            Surface {
                node: card.layer.node.clone(),
                grip: grip.node.clone(),
                base: (card.layer.bounds.w, card.layer.bounds.h),
                scale: card.scene.scale,
                zoom,
                animate: card.scene.motion,
                hover: 0,
            },
        );
    });
    orient(card.hwnd, card.bounds);
}

// A fresh card usually sits at the top right. Show the handle on the
// inward-facing corner so the first outward pull has room to grow.
pub(super) fn orient(h: HWND, rect: RECT) {
    let Some((grip, (w, height))) =
        SURFACES.with_borrow(|map| map.get(&(h.0 as isize)).map(|s| (s.grip.clone(), s.base)))
    else {
        return;
    };
    let (left, top) = SCREENS.with_borrow(|screens| {
        screens
            .iter()
            .find(|m| m.contains(rect.left, rect.top))
            .map_or((false, false), |m| {
                (
                    rect.left - m.work.left > m.work.right - rect.right,
                    rect.top - m.work.top > m.work.bottom - rect.bottom,
                )
            })
    });
    let _ = grip.SetCenterPoint(Vector3::default());
    let _ = grip.SetScale(Vector3 {
        X: if left { -1. } else { 1. },
        Y: if top { -1. } else { 1. },
        Z: 1.,
    });
    let _ = grip.SetOffset(Vector3 {
        X: if left { 27. } else { w - 27. },
        Y: if top { 27. } else { height - 27. },
        Z: 0.,
    });
}

pub(super) fn unbind(h: HWND) {
    SURFACES.with_borrow_mut(|map| map.remove(&(h.0 as isize)));
}

fn surface(h: HWND) -> Option<((f32, f32), f32, f32)> {
    SURFACES.with_borrow(|map| {
        map.get(&(h.0 as isize))
            .map(|s| (s.base, s.scale / s.zoom, s.zoom))
    })
}

unsafe fn hint(h: HWND, level: u8) {
    let changed = SURFACES.with_borrow_mut(|map| {
        let s = map.get_mut(&(h.0 as isize))?;
        if s.hover == level {
            return None;
        }
        s.hover = level;
        Some((s.grip.clone(), s.animate))
    });
    let Some((grip, animate)) = changed else {
        return;
    };
    if level != 0 {
        let mut t = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as _,
            dwFlags: TME_LEAVE,
            hwndTrack: h,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut t);
    }
    let alpha = match level {
        0 => 0.,
        1 => 0.48,
        _ => 0.95,
    };
    if animate {
        if let Ok(a) = grip
            .Compositor()
            .and_then(|c| c.CreateScalarKeyFrameAnimation())
        {
            let _ = a.SetDuration(windows::Foundation::TimeSpan { Duration: 920_000 });
            let _ = a.InsertKeyFrame(1., alpha);
            if grip.StartAnimation(h!("Opacity"), &a).is_ok() {
                return;
            }
        }
    }
    let _ = grip.SetOpacity(alpha);
}

fn cursor(edge: Edge) -> PCWSTR {
    match edge {
        Edge(0, 0) => IDC_HAND,
        Edge(0, _) => IDC_SIZENS,
        Edge(_, 0) => IDC_SIZEWE,
        Edge(x, y) if x == y => IDC_SIZENWSE,
        _ => IDC_SIZENESW,
    }
}

unsafe fn edge_at(h: HWND) -> Edge {
    if let Some(p) = DOWN.get().filter(|p| p.hwnd == h) {
        return p.edge;
    }
    let mut cur = POINT::default();
    let mut r = RECT::default();
    if let Some((_, dpi, zoom)) = surface(h) {
        if GetCursorPos(&mut cur).is_ok() && GetWindowRect(h, &mut r).is_ok() {
            return Edge::at(r, cur, dpi, zoom);
        }
    }
    Edge::default()
}

// The dispatcher and the out-of-context event hook use the UI thread.
// Never hold a Rust borrow across a Win32 call that can dispatch messages.
thread_local! {
    static CARDS:Cell<[HWND;crate::widgets::TOTAL_IDS]>=const {Cell::new([NULL;crate::widgets::TOTAL_IDS])};
    static DOCK:Cell<HWND>=const {Cell::new(NULL)};
    static ROOT:Cell<HWND>=const {Cell::new(NULL)};
    static SHELL:Cell<HWND>=const {Cell::new(NULL)};
    static DOWN:Cell<Option<Press>>=const {Cell::new(None)};
    static RIGHT:Cell<Option<(HWND,POINT)>>=const {Cell::new(None)};
    static MOVED:Cell<Option<(HWND,f32)>>=const {Cell::new(None)};
    static SURFACES:RefCell<BTreeMap<isize,Surface>>=const {RefCell::new(BTreeMap::new())};
    static SCREENS:RefCell<Vec<Monitor>>=const {RefCell::new(Vec::new())};
    static NEIGHBOURS:RefCell<Vec<RECT>>=const {RefCell::new(Vec::new())};
    static ON_DESKTOP:Cell<bool>=const {Cell::new(false)};
}

pub(super) fn moved() -> Option<(HWND, f32)> {
    MOVED.take()
}
pub(super) fn editing() -> bool {
    DOWN.get().is_some()
}
pub(super) fn screens(monitors: &[Monitor]) {
    SCREENS.with_borrow_mut(|v| {
        v.clear();
        v.extend_from_slice(monitors);
    });
}
pub(super) fn held(h: HWND) -> bool {
    DOWN.get().is_some_and(|p| p.hwnd == h)
}

unsafe fn post(h: HWND, m: u32, l: LPARAM) {
    if let Some(id) = CARDS.get().iter().position(|&w| w == h) {
        let _ = PostMessageW(Some(DOCK.get()), m, WPARAM(id), l);
    }
}

pub(super) fn pack(x: i32, y: i32, w: i32, h: i32) -> LPARAM {
    let frac = |v: i32, n: i32| i64::from(v.clamp(0, n.max(1))) * 65535 / i64::from(n.max(1));
    LPARAM((frac(x, w) | (frac(y, h) << 16)) as isize)
}

unsafe fn shape(h: HWND, width: i32, height: i32, scale: f32) -> bool {
    let diameter = (52. * scale).round() as i32;
    let clip = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
    if clip.is_invalid() {
        return false;
    }
    if SetWindowRgn(h, Some(clip), false) == 0 {
        let _ = DeleteObject(clip.into());
        return false;
    }
    true
}

// Scale the retained texture during capture. The host rasterizes one new
// crisp texture at the committed density after the pointer is released.
pub(super) unsafe fn apply(h: HWND, pose: Pose, resize: bool) -> bool {
    let r = pose.rect;
    let (w, height) = (r.right - r.left, r.bottom - r.top);
    let mut flags = FLAT | SWP_NOZORDER;
    if resize {
        let density = pose.dpi * pose.zoom;
        let Some((node, scale)) =
            SURFACES.with_borrow(|map| map.get(&(h.0 as isize)).map(|s| (s.node.clone(), s.scale)))
        else {
            return false;
        };
        let k = density / scale;
        if node.SetScale(Vector3 { X: k, Y: k, Z: 1. }).is_err() || !shape(h, w, height, density) {
            return false;
        }
    } else {
        flags |= SWP_NOSIZE;
    }
    SetWindowPos(h, None, r.left, r.top, w, height, flags).is_ok()
}

unsafe fn finish_hint(h: HWND) {
    let mut cur = POINT::default();
    let inside = GetCursorPos(&mut cur).is_ok() && WindowFromPoint(cur) == h;
    hint(h, if inside { 1 } else { 0 });
}

unsafe fn cancel(h: HWND) {
    if RIGHT.get().is_some_and(|(which, _)| which == h) {
        RIGHT.set(None);
        if GetCapture() == h {
            let _ = ReleaseCapture();
        }
    }
    if let Some(p) = DOWN.get().filter(|p| p.hwnd == h) {
        DOWN.set(None);
        let _ = KillTimer(Some(h), DRAG);
        if GetCapture() == h {
            let _ = ReleaseCapture();
        }
        if p.moved {
            apply(h, p.original, true);
        }
        finish_hint(h);
        post(h, PREVIEW, LPARAM(0));
    }
}

unsafe fn motion(h: HWND) -> Option<Press> {
    let mut p = DOWN.get().filter(|p| p.hwnd == h)?;
    let mut cur = POINT::default();
    if GetCapture() != h
        || GetCursorPos(&mut cur).is_err()
        || GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0
    {
        cancel(h);
        return None;
    }
    let (dx, dy) = (cur.x - p.cursor.x, cur.y - p.cursor.y);
    let slop = (GetDpiForWindow(h) / 24).max(4) as i32;
    if p.moved || dx.abs().max(dy.abs()) >= slop {
        p.moved = true;
        let prev = p.current;
        let moving = p.edge == Edge::default();
        let r = p.original.rect;
        let next = SCREENS
            .with_borrow(|screens| {
                NEIGHBOURS.with_borrow(|others| {
                    let origin = screens.iter().find(|m| m.contains(r.left, r.top));
                    if moving {
                        let dest = screens
                            .iter()
                            .find(|m| m.contains(cur.x, cur.y))
                            .or(origin)?;
                        placement::translate(p.original, p.base, p.cursor, cur, dest, others)
                    } else {
                        Some(placement::resize(
                            p.original,
                            p.base,
                            p.edge,
                            (dx, dy),
                            origin?,
                            others,
                        ))
                    }
                })
            })
            .unwrap_or(prev);
        let update = prev.rect != next.rect;
        let preview = update && p.preview.elapsed().as_millis() >= 40;
        if preview {
            p.preview = Instant::now();
        }
        p.current = next;
        DOWN.set(Some(p));
        if update {
            if !apply(
                h,
                next,
                !moving || prev.dpi != next.dpi || prev.zoom != next.zoom,
            ) {
                cancel(h);
                return None;
            }
            if preview && held(h) {
                post(h, PREVIEW, LPARAM(0));
            }
        }
    }
    DOWN.get().filter(|v| v.hwnd == h)
}

unsafe fn release(h: HWND, click: Option<LPARAM>) {
    let _ = KillTimer(Some(h), DRAG);
    let Some(p) = motion(h) else { return };
    DOWN.set(None);
    let _ = ReleaseCapture();
    finish_hint(h);
    if p.moved {
        MOVED.set(Some((h, p.current.zoom)));
        post(h, REFLOW, LPARAM(0));
    } else {
        post(h, PREVIEW, LPARAM(0));
        let Some(l) = click.filter(|_| p.edge == Edge::default()) else {
            return;
        };
        let (x, y) = point(l);
        let r = p.original.rect;
        post(
            h,
            ACTIVATE,
            pack(x as i32, y as i32, r.right - r.left, r.bottom - r.top),
        );
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => {
            if let Ok(c) = LoadCursorW(None, cursor(edge_at(h))) {
                SetCursor(Some(c));
                return LRESULT(1);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_WINDOWPOSCHANGING if l.0 != 0 => {
            // Only our explicit non-activating stack operation can change z.
            let p = &mut *(l.0 as *mut WINDOWPOS);
            p.flags |= SWP_NOACTIVATE | SWP_NOZORDER;
        }
        WM_CLOSE => return LRESULT(0),
        WM_DPICHANGED => {
            if !held(h) && CARDS.get().contains(&h) {
                let _ = PostMessageW(Some(DOCK.get()), REPOSITION, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_SYSCOMMAND if (w.0 as u32 & 0xfff0) == SC_MINIMIZE => return LRESULT(0),
        WM_LBUTTONDOWN => {
            cancel(h);
            let Some((base, dpi, zoom)) = surface(h) else {
                return LRESULT(0);
            };
            let mut cursor = POINT::default();
            let mut rect = RECT::default();
            if GetCursorPos(&mut cursor).is_ok() && GetWindowRect(h, &mut rect).is_ok() {
                let original = Pose { rect, dpi, zoom };
                let edge = Edge::at(rect, cursor, dpi, zoom);
                let p = Press {
                    hwnd: h,
                    cursor,
                    base,
                    edge,
                    original,
                    current: original,
                    moved: false,
                    preview: Instant::now(),
                };
                let others = CARDS
                    .get()
                    .into_iter()
                    .filter(|&c| c != NULL && c != h)
                    .filter_map(|c| {
                        let mut r = RECT::default();
                        GetWindowRect(c, &mut r).ok().map(|_| r)
                    })
                    .collect();
                NEIGHBOURS.replace(others);
                let _ = SetCapture(h);
                if GetCapture() == h {
                    DOWN.set(Some(p));
                    hint(h, 2);
                    post(h, PREVIEW, LPARAM(0));
                    // A nonactivating window can lose pointer messages beyond
                    // its edge. Cover fast drags only while the button is down.
                    SetTimer(Some(h), DRAG, 24, None);
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE if held(h) => {
            motion(h);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => hint(h, if edge_at(h) == Edge::default() { 1 } else { 2 }),
        LEAVE if !held(h) => hint(h, 0),
        WM_LBUTTONUP => {
            release(h, Some(l));
            return LRESULT(0);
        }
        WM_TIMER if w.0 == DRAG && held(h) => {
            if GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 {
                motion(h);
            } else {
                release(h, None);
            }
            return LRESULT(0);
        }
        WM_CANCELMODE | WM_CAPTURECHANGED | WM_NCDESTROY => cancel(h),
        WM_RBUTTONDOWN => {
            if held(h) {
                cancel(h);
            } else {
                let mut pos = POINT::default();
                if GetCursorPos(&mut pos).is_ok() {
                    let _ = SetCapture(h);
                    if GetCapture() == h {
                        RIGHT.set(Some((h, pos)));
                    }
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            if let Some((_, start)) = RIGHT
                .take()
                .filter(|(which, _)| *which == h && GetCapture() == h)
            {
                let _ = ReleaseCapture();
                let mut end = POINT::default();
                let slop = (GetDpiForWindow(h) / 24).max(4);
                if GetCursorPos(&mut end).is_ok()
                    && start.x.abs_diff(end.x).max(start.y.abs_diff(end.y)) < slop
                {
                    post(h, REMOVE, LPARAM(0));
                }
            }
            return LRESULT(0);
        }
        STACK => {
            stack();
            // Show Desktop can finish animating after foreground changes.
            SetTimer(Some(h), RESORT, 160, None);
            return LRESULT(0);
        }
        WM_TIMER if w.0 == RESORT => {
            let _ = KillTimer(Some(h), RESORT);
            stack();
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

// Stay immediately above the desktop view, below regular windows. Never
// insert after a topmost window, which could promote our own windows.
pub(super) unsafe fn stack() {
    let root = ROOT.get();
    let shell = GetShellWindow();
    let mut root_pid = 0;
    let mut shell_pid = 0;
    GetWindowThreadProcessId(root, Some(&mut root_pid));
    GetWindowThreadProcessId(shell, Some(&mut shell_pid));
    let desktop = if root_pid != 0 && root_pid == shell_pid && shell == SHELL.get() {
        root
    } else {
        shell
    };
    let cards = CARDS.get();
    let mut after = HWND_BOTTOM;
    if desktop != NULL {
        let mut prev = GetWindow(desktop, GW_HWNDPREV).ok();
        for _ in 0..cards.len() {
            let Some(h) = prev.filter(|p| cards.contains(p)) else {
                break;
            };
            prev = GetWindow(h, GW_HWNDPREV).ok();
        }
        let foreground = GetForegroundWindow();
        after = prev
            .filter(|&h| GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0)
            .unwrap_or(if foreground == desktop || foreground == shell {
                HWND_TOP
            } else {
                HWND_BOTTOM
            });
    }
    for h in cards.into_iter().filter(|&h| h != NULL) {
        if IsWindowVisible(h).as_bool()
            && SetWindowPos(h, Some(after), 0, 0, 0, 0, FLAT | SWP_NOMOVE | SWP_NOSIZE).is_ok()
        {
            after = h;
        }
    }
}

unsafe extern "system" fn foreground(
    _: HWINEVENTHOOK,
    _: u32,
    h: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let shell = GetShellWindow();
    let on = h == ROOT.get() || h == shell;
    let changed = ON_DESKTOP.replace(on) != on;
    let Some(first) = CARDS.get().into_iter().find(|&c| c != NULL) else {
        return;
    };
    if SHELL.replace(shell) != shell {
        ROOT.set(NULL);
        post(first, REFLOW, LPARAM(0));
    }
    if changed || on {
        let _ = PostMessageW(Some(first), STACK, WPARAM(0), LPARAM(0));
    }
}

#[derive(Default)]
pub(super) struct Stack(HWINEVENTHOOK);
impl Stack {
    pub fn install(&mut self, dock: HWND, cards: &BTreeMap<usize, Card>, root: isize) {
        let mut handles = [NULL; crate::widgets::TOTAL_IDS];
        for (&id, c) in cards {
            handles[id] = c.hwnd;
        }
        CARDS.set(handles);
        DOCK.set(dock);
        unsafe {
            SHELL.set(GetShellWindow());
            ROOT.set(HWND(root as _));
            if cards.is_empty() {
                self.uninstall();
            } else {
                if self.0.is_invalid() {
                    self.0 = SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        None,
                        Some(foreground),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    );
                }
                stack();
            }
        }
    }
    fn uninstall(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = UnhookWinEvent(std::mem::take(&mut self.0));
            }
        }
        CARDS.set([NULL; crate::widgets::TOTAL_IDS]);
        DOCK.set(NULL);
        ROOT.set(NULL);
        MOVED.set(None);
    }
}
impl Drop for Stack {
    fn drop(&mut self) {
        self.uninstall();
    }
}

pub(super) unsafe fn create(bounds: RECT, scale: f32) -> Result<HWND> {
    let module = GetModuleHandleW(None)?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        hCursor: LoadCursorW(None, IDC_HAND)?,
        lpszClassName: CLASS,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);
    let (width, height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
    let h = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
        CLASS,
        w!("Glint widget"),
        WS_POPUP,
        bounds.left,
        bounds.top,
        width,
        height,
        None,
        None,
        Some(module.into()),
        None,
    )?;
    for flag in [DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_EXCLUDED_FROM_PEEK] {
        let _ = DwmSetWindowAttribute(h, flag, (&1u32 as *const u32).cast(), 4);
    }
    if !shape(h, width, height, scale) {
        let _ = DestroyWindow(h);
        return Err(Error::from_thread());
    }
    Ok(h)
}

pub(super) unsafe fn set_visible(h: HWND, show: bool) {
    if show {
        let _ = SetWindowPos(
            h,
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            FLAT | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
    } else {
        cancel(h);
        let _ = ShowWindow(h, SW_HIDE);
    }
}
