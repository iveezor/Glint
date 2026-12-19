//! Orbit companion surfaces share the primary DirectComposition device. Each
//! display owns its HWND, backing texture and optional Explorer appbar lease.
use crate::{
    model::{Action, Mode, State},
    paint::{self, b, inset, Box2, Canvas, Layer, Scene, BLUE, DIM, WHITE},
    suite::{
        shell_dock::{
            multi_monitor::{
                monitor_handle_at_point, monitor_handle_for_window, MultiMonitorWindowMode, RectPx,
            },
            topbar::{AppBarHandle, TopBarConfig},
        },
        FeatureId::{self, *},
    },
    ui, App,
};
use ::windows::{
    core::{w, Interface, Result},
    Win32::{
        Foundation::*,
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{Shell::ABN_POSCHANGED, WindowsAndMessaging::*},
    },
    UI::Composition::Desktop::DesktopWindowTarget,
};
use std::time::{Duration, Instant};
use windows_numerics::{Vector2, Vector3};

const CLICK: u32 = WM_APP + 0x339;
const APPBAR: u32 = WM_APP + 0x33b;
const REPOSITION: u32 = WM_APP + 0x33c;

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let dock = HWND(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as _);
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP if !dock.0.is_null() => {
            let _ = PostMessageW(Some(dock), CLICK, WPARAM(hwnd.0 as _), l);
            return LRESULT(0);
        }
        APPBAR if !dock.0.is_null() && w.0 == ABN_POSCHANGED as usize => {
            let _ = PostMessageW(Some(dock), REPOSITION, WPARAM(hwnd.0 as _), LPARAM(0));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, w, l)
}

struct Handle(HWND);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub(super) struct Surface {
    target: DesktopWindowTarget,
    pub(super) layer: Layer,
    reservation: Option<AppBarHandle>,
    placed: RectPx,
    requested: RectPx,
    scale: f32,
    handle: Handle,
}
impl Drop for Surface {
    fn drop(&mut self) {
        self.reservation.take();
        let _ = self.target.SetRoot(None);
        let _ = self.target.Close();
    }
}

impl Surface {
    pub(super) fn new(
        scene: &Scene,
        host: HWND,
        requested: RectPx,
        scale: f32,
        radius: f32,
        reserve: bool,
    ) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            let class = w!("Glint.Orbit.Companion");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            let handle = Handle(CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                class,
                w!("Glint Orbit"),
                WS_POPUP,
                requested.left,
                requested.top,
                requested.width(),
                requested.height(),
                None,
                None,
                Some(module.into()),
                None,
            )?);
            let hwnd = handle.0;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, host.0 as _);
            let reservation = if reserve {
                Some(
                    AppBarHandle::register(hwnd, APPBAR, requested).ok_or_else(|| {
                        ::windows::core::Error::new(E_FAIL, "Explorer declined the appbar")
                    })?,
                )
            } else {
                None
            };
            let placed = reservation
                .as_ref()
                .map_or(requested, AppBarHandle::reserved_rect);
            let target = scene
                .comp
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, false)?;
            let root = scene.comp.CreateContainerVisual()?;
            let area = b(
                0.,
                0.,
                placed.width() as f32 / scale,
                placed.height() as f32 / scale,
            );
            let size = Vector2 {
                X: area.w,
                Y: area.h,
            };
            root.SetSize(size)?;
            root.SetScale(Vector3 {
                X: scale,
                Y: scale,
                Z: 1.,
            })?;
            if radius > 0. {
                let shape = scene.comp.CreateRoundedRectangleGeometry()?;
                shape.SetSize(size)?;
                shape.SetCornerRadius(Vector2 {
                    X: radius,
                    Y: radius,
                })?;
                root.SetClip(&scene.comp.CreateGeometricClipWithGeometry(&shape)?)?;
            }
            let glass = paint::full_blur(scene, hwnd, 7.5 * scale, 0xad101b2c, 0xff101b2c)?;
            root.Children()?.InsertAtTop(&glass)?;
            let layer = scene.detached_surface(area, scale)?;
            root.Children()?.InsertAtTop(&layer.node)?;
            target.SetRoot(&root)?;
            Ok(Self {
                target,
                layer,
                reservation,
                placed,
                requested,
                scale,
                handle,
            })
        }
    }
    pub(super) fn hwnd(&self) -> HWND {
        self.handle.0
    }
    pub(super) fn show(&self) -> Result<()> {
        let r = self.placed;
        unsafe {
            SetWindowPos(
                self.hwnd(),
                Some(HWND_TOPMOST),
                r.left,
                r.top,
                r.width(),
                r.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Home,
    Today,
    Expose,
    Desktop,
    Feature(FeatureId),
    Window(HWND, u32),
    Start(String),
}

struct Rail {
    surface: Surface,
    top: bool,
    hits: Vec<(Box2, Hit)>,
    frame: Option<Frame>,
    edge: i32,
    leave: Option<Instant>,
}

#[derive(PartialEq)]
enum Frame {
    Menu {
        title: String,
        hour: u16,
        minute: u16,
        cpu: Option<u32>,
        battery: Option<u8>,
    },
    Dock(Vec<Icon>, bool),
}

#[derive(Default)]
pub(super) struct Rails(Vec<Rail>);
impl Rails {
    pub(super) fn dock_count(&self) -> usize {
        self.0.iter().filter(|r| !r.top).count()
    }
    pub(super) fn top_count(&self) -> usize {
        self.0.len() - self.dock_count()
    }
}

fn paint_top(c: &Canvas, s: &State, cfg: &TopBarConfig, title: &str, hits: &mut Vec<(Box2, Hit)>) {
    let mut x = 8.;
    let mut left = |title: &str, width: f32, hit: Hit| {
        let r = b(x, 0., width, c.h);
        if hit == Hit::Home {
            c.fill(inset(r, 3.), 8., 0x343ebde4);
        }
        c.mid(title, r, 12, if hit == Hit::Home { WHITE } else { DIM });
        hits.push((r, hit));
        x += width;
    };
    left("✦  Glint", 74., Hit::Home);
    if c.w >= 380. {
        left("Windows", 76., Hit::Expose);
    }
    if c.w >= 520. {
        left("Stacks", 64., Hit::Feature(F31DockStacks));
    }
    if c.w >= 620. {
        left("Snap", 52., Hit::Feature(F04WindowTiling));
    }
    let mut end = c.w - 8.;
    let mut right = |title: &str, width: f32, hit: Hit| {
        end -= width;
        let r = b(end, 0., width, c.h);
        c.mid(title, r, 12, WHITE);
        hits.push((r, hit));
    };
    right(
        &format!("{:02}:{:02}", s.now.wHour, s.now.wMinute),
        62.,
        Hit::Today,
    );
    if cfg.show_battery && s.stats.battery <= 100 && c.w >= 460. {
        right(
            &format!("{}%  ⚡", s.stats.battery),
            58.,
            Hit::Feature(F13SystemTrayHub),
        );
    }
    if cfg.show_cpu_chip && c.w >= 580. {
        right(
            &format!("CPU  {}%", s.stats.cpu),
            78.,
            Hit::Feature(F28ActivityMonitorPro),
        );
    }
    if c.w >= 720. {
        right("Displays", 80., Hit::Feature(F09MonitorStudio));
    }
    if end - x > 120. {
        let r = b(x + 10., 0., end - x - 20., c.h);
        c.mid(title, r, 12, DIM);
        hits.push((r, Hit::Today));
    }
    c.line(0., c.h - 0.5, c.w, c.h - 0.5, 0x38daedff, 1.);
}

#[derive(PartialEq)]
struct Icon {
    index: usize,
    hit: Hit,
    active: bool,
    image_size: u32,
}
fn dock_items(s: &State, mode: MultiMonitorWindowMode, display: isize) -> Vec<Icon> {
    let mut entries = Vec::new();
    for (index, g) in s.groups.iter().enumerate() {
        let running = g.wins.iter().filter_map(|&i| s.wins.get(i)).find(|w| {
            mode == MultiMonitorWindowMode::MirrorAll
                || monitor_handle_for_window(w.hwnd) == display
        });
        if let Some(w) = running {
            entries.push(Icon {
                index,
                image_size: g.item(s).image.w,
                hit: Hit::Window(w.hwnd, w.pid),
                active: w.hwnd == s.active_hwnd,
            });
        } else if mode != MultiMonitorWindowMode::PrimaryFullSideMinimal
            && g.catalog().is_some_and(|i| s.dock.contains(&i))
        {
            entries.push(Icon {
                index,
                image_size: g.item(s).image.w,
                hit: Hit::Start(g.item(s).path.clone()),
                active: false,
            });
        }
    }
    entries
}

fn paint_dock(c: &Canvas, s: &State, icons: &[Icon], overflow: bool, hits: &mut Vec<(Box2, Hit)>) {
    let area = b(0., 0., c.w, c.h);
    c.gradient(area, 17., &[(0., 0x1fd9edff), (1., 0x02132436)]);
    c.border(inset(area, 0.5), 16.5, 0x6bddeeff, 1.);
    let step = (c.w - 14.) / (icons.len() + 3) as f32;
    let slot = |i: usize| b(7. + i as f32 * step, 0., step, c.h);
    let logo = slot(0);
    c.sym("\u{e782}", logo, 21, BLUE);
    hits.push((logo, Hit::Home));
    for (i, icon) in icons.iter().enumerate() {
        let r = slot(i + 1);
        let side = 32f32.min(r.w - 3.);
        ui::icon(
            c,
            s.groups[icon.index].item(s),
            b(
                r.x + (r.w - side) * 0.5,
                (r.h - side) * 0.5 - 1.,
                side,
                side,
            ),
        );
        if matches!(icon.hit, Hit::Window(..)) {
            let w = if icon.active { 14. } else { 4. };
            c.fill(
                b(r.x + (r.w - w) * 0.5, r.h - 7., w, 3.),
                1.5,
                if icon.active { BLUE } else { WHITE },
            );
        }
        hits.push((r, icon.hit.clone()));
    }
    let stacks = slot(icons.len() + 1);
    let desk = slot(icons.len() + 2);
    c.line(stacks.x, 13., stacks.x, c.h - 13., 0x50e2f5ff, 1.);
    c.sym(
        if overflow { "\u{e712}" } else { "\u{e8b7}" },
        stacks,
        18,
        DIM,
    );
    c.sym("\u{e7f4}", desk, 18, WHITE);
    hits.push((
        stacks,
        if overflow {
            Hit::Expose
        } else {
            Hit::Feature(F31DockStacks)
        },
    ));
    hits.push((desk, Hit::Desktop));
}

fn bottom_rect(work: RectPx, scale: f32, n: usize) -> (RectPx, usize) {
    let width = (work.width() as f32 / scale - 24.).max(120.);
    let shown = n.min((((width - 14.) / 44.) as usize).saturating_sub(3));
    let w = (((shown + 3) as f32 * 44. + 14.).min(width) * scale).round() as i32;
    let left = work.left + (work.width() - w) / 2;
    let bottom = work.bottom - (10. * scale).round() as i32;
    (
        RectPx::new(
            left,
            bottom - (54. * scale).round() as i32,
            left + w,
            bottom,
        ),
        shown,
    )
}

pub(super) fn sync(app: &mut App) -> Result<()> {
    let cfg = &app.suite.shell_dock.topbar.config;
    let top = cfg.enabled && app.suite.config.is_enabled(F47TopMenuBar);
    let docks = app.suite.config.is_enabled(F14MultiMonitorDocks)
        && app.suite.shell_dock.multi_monitor.enabled;
    let screens = &app.s.quick.monitors;
    let rails = &mut app.actions.windows.rails.0;
    if (!top && (!docks || screens.len() < 2))
        || app.hidden
        || app.suite.gaming_yield.should_yield_gpu()
    {
        rails.clear();
        return Ok(());
    }
    let mode = app.suite.shell_dock.multi_monitor.mode;
    let mut old = std::mem::take(rails);
    for screen in screens {
        let scale = screen.dpi.max(48) as f32 / 96.;
        let bounds = RectPx::from_win32(screen.bounds);
        for is_top in [true, false] {
            let reserve = is_top && cfg.reserve_work_area;
            let mut icons = Vec::new();
            let mut overflow = false;
            let rect = if is_top {
                if !top {
                    continue;
                }
                RectPx::new(
                    bounds.left,
                    bounds.top,
                    bounds.right,
                    bounds.top + (cfg.height_dip * scale).round() as i32,
                )
            } else {
                if !docks || screen.bounds == app.v.screen.bounds {
                    continue;
                }
                let monitor = monitor_handle_at_point(bounds.left, bounds.top);
                icons = dock_items(&app.s, mode, monitor);
                let (area, count) =
                    bottom_rect(RectPx::from_win32(screen.work), scale, icons.len());
                overflow = icons.len() > count;
                icons.truncate(count);
                area
            };
            let mut rail = if let Some(i) = old.iter().position(|r| {
                r.top == is_top
                    && r.surface.requested == rect
                    && r.surface.scale == scale
                    && r.surface.reservation.is_some() == reserve
            }) {
                old.swap_remove(i)
            } else {
                // Release a replaced appbar before asking Explorer for the same edge.
                if is_top {
                    old.retain(|r| {
                        !(r.top
                            && r.surface.requested.left == rect.left
                            && r.surface.requested.top == rect.top)
                    });
                }
                let surface = Surface::new(
                    &app.v.scene,
                    app.v.hwnd,
                    rect,
                    scale,
                    if is_top { 0. } else { 17. },
                    reserve,
                )?;
                Rail {
                    surface,
                    top: is_top,
                    hits: Vec::new(),
                    frame: None,
                    edge: screen.work.bottom,
                    leave: None,
                }
            };
            let frame = if is_top {
                Frame::Menu {
                    title: if app.suite.overlays.privacy_shield.is_shield_active() {
                        "Shield active".to_owned()
                    } else {
                        app.s
                            .wins
                            .iter()
                            .find(|w| w.hwnd == app.s.active_hwnd)
                            .map_or_else(|| "Today".to_owned(), |w| w.name.clone())
                    },
                    hour: app.s.now.wHour,
                    minute: app.s.now.wMinute,
                    cpu: cfg.show_cpu_chip.then_some(app.s.stats.cpu),
                    battery: cfg.show_battery.then_some(app.s.stats.battery),
                }
            } else {
                Frame::Dock(icons, overflow)
            };
            if rail.frame.as_ref() != Some(&frame) {
                rail.hits.clear();
                app.v.scene.paint(&rail.surface.layer, |c| match &frame {
                    Frame::Menu { title, .. } => paint_top(c, &app.s, cfg, title, &mut rail.hits),
                    Frame::Dock(icons, overflow) => {
                        paint_dock(c, &app.s, icons, *overflow, &mut rail.hits)
                    }
                })?;
                rail.frame = Some(frame);
            }
            if (is_top || !app.s.auto_hide)
                && !unsafe { IsWindowVisible(rail.surface.hwnd()) }.as_bool()
            {
                rail.surface.show()?;
            }
            rails.push(rail);
        }
    }
    Ok(())
}

pub(super) fn event(app: &mut App, msg: &MSG) -> Result<bool> {
    if msg.message == WM_TIMER
        && msg.wParam.0 == crate::EDGE
        && app.s.auto_hide
        && !app.hidden
        && app.actions.windows.rails.dock_count() > 0
    {
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            for rail in app.actions.windows.rails.0.iter_mut().filter(|r| !r.top) {
                let r = rail.surface.placed;
                let visible = unsafe { IsWindowVisible(rail.surface.hwnd()) }.as_bool();
                let trigger_at = if visible {
                    r.top - 4
                } else {
                    rail.edge - (8. * rail.surface.scale).round() as i32
                };
                if (r.left..r.right).contains(&pt.x) && (trigger_at..rail.edge).contains(&pt.y) {
                    rail.leave = None;
                    if !visible {
                        rail.surface.show()?;
                    }
                } else if visible
                    && rail.leave.get_or_insert_with(Instant::now).elapsed()
                        > Duration::from_millis(500)
                {
                    unsafe {
                        let _ = ShowWindow(rail.surface.hwnd(), SW_HIDE);
                    }
                    rail.leave = None;
                }
            }
        }
    }
    if !matches!(msg.message, CLICK | REPOSITION) {
        return Ok(false);
    }
    let rails = &mut app.actions.windows.rails.0;
    let Some(r) = rails
        .iter_mut()
        .find(|r| r.surface.hwnd().0 as usize == msg.wParam.0)
    else {
        return Ok(true);
    };
    let surface = &mut r.surface;
    if msg.message == REPOSITION {
        if let Some(res) = &mut surface.reservation {
            let rect = res.update_rect(surface.requested);
            if surface.placed != rect {
                surface.placed = rect;
                surface.show()?;
            }
        }
        return Ok(true);
    }
    if app.hidden || app.suite.gaming_yield.should_yield_gpu() {
        return Ok(true);
    }
    let (x, y) = crate::point(msg.lParam);
    let choice = r
        .hits
        .iter()
        .find(|(box2, _)| box2.has(x / surface.scale, y / surface.scale))
        .map(|(_, hit)| hit.clone());
    match choice {
        None => (),
        Some(Hit::Window(hwnd, pid)) => {
            if app
                .s
                .wins
                .iter()
                .any(|w| w.hwnd == hwnd && w.pid == pid && w.alive())
            {
                super::focus(app, hwnd)?;
            }
        }
        Some(Hit::Start(path)) => {
            app.launch(&path)?;
        }
        Some(action) => {
            app.wake(true)?;
            if app.follow(true)? {
                sync(app)?;
            }
            match action {
                Hit::Home => app.act(Action::Dock(0))?,
                Hit::Today => app.act(Action::Show(Mode::Day))?,
                Hit::Expose if app.suite.config.is_enabled(F16ExposePro) => app.toggle_expose()?,
                Hit::Desktop => app.act(Action::Desk)?,
                Hit::Feature(id) => app.run_suite_feature(id)?,
                _ => (),
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portrait_and_mixed_scale_rails_never_overflow() {
        for width in [600, 768, 1024, 1440, 3840] {
            for scale in [1., 1.25, 1.5, 2.] {
                for n in [0, 3, 12, 50] {
                    let work = RectPx::new(-width, 250, 0, 1600);
                    let (rect, count) = bottom_rect(work, scale, n);
                    assert!(count <= n && rect.left > work.left && rect.right < work.right);
                    assert!(rect.bottom < work.bottom && rect.top > work.top);
                    assert!(rect.width() as f32 / scale / (count + 3) as f32 >= 42.);
                }
            }
        }
    }
}
