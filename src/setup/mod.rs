//! Full-screen first run. The web surface is local, short-lived and has no file,
//! network, shell or general-purpose native bridge. The dock remains native.
mod preferences;
use crate::{
    notifications,
    paint::{Box2, Picture},
};
use data_encoding::BASE64;
pub use preferences::{display_name, needed};
use preferences::{Choices, Initial, Store};
use serde::Deserialize;
use serde_json::json;
use std::{cell::Cell, rc::Rc};
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler,
};
use windows::{
    core::{w, Error, Interface, Result, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
};

pub const CLASS: PCWSTR = w!("Glint.Setup");
const READY: u32 = WM_APP + 1;
const FAILED: u32 = WM_APP + 2;
const REFIT: u32 = WM_APP + 3;
const RESIZE: u32 = WM_APP + 4;
const SAVED: u32 = WM_APP + 5;
const LAUNCH: u32 = WM_APP + 6;
const SKY_BYTES: usize = 160 * 90 * 4;

const TIMEOUT: usize = 1;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Message {
    Ready,
    Save(Choices),
    Skip,
    Launch,
    Done { sky: String },
    Failed,
}

fn page(initial: &Initial) -> Result<String> {
    let serialized = serde_json::to_vec(initial).map_err(|_| Error::from(E_INVALIDARG))?;
    // A base64 string cannot terminate a script or supply executable markup.
    let html = include_str!("../../setup/index.html")
        .replace("/* MOTION */", include_str!("../../setup/motion.js"))
        .replace("DATA_INITIAL", &BASE64.encode(&serialized))
        .replace(
            "DATA_BG",
            &image("jpeg", include_bytes!("../../setup/void.jpg")),
        );
    Ok(html)
}
fn image(format: &str, input: &[u8]) -> String {
    format!("data:image/{format};base64,{}", BASE64.encode(input))
}

unsafe fn post(window: HWND, code: u32) {
    let _ = PostMessageW(Some(window), code, WPARAM(0), LPARAM(0));
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => post(hwnd, RESIZE),
        WM_DISPLAYCHANGE | WM_DPICHANGED => post(hwnd, REFIT),
        // Keep setup above the dock while active. Yield on Alt+Tab and
        // restore priority only when the user activates setup again.
        WM_ACTIVATE => {
            let active = (w.0 & 0xffff) != WA_INACTIVE as usize;
            let _ = set_priority(hwnd, active);
        }
        WM_CLOSE => {
            post(hwnd, WM_APP);
            return LRESULT(0);
        }
        _ => (),
    }
    DefWindowProcW(hwnd, msg, w, l)
}
unsafe fn bounds(hwnd: Option<HWND>) -> Result<RECT> {
    let monitor = if let Some(hwnd) = hwnd {
        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
    } else {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    GetMonitorInfoW(monitor, &mut info).ok()?;
    Ok(info.rcMonitor)
}
unsafe fn resize(controller: &ICoreWebView2Controller, hwnd: HWND) -> Result<()> {
    let mut client = RECT::default();
    GetClientRect(hwnd, &mut client)?;
    if client.right > 0 && client.bottom > 0 {
        controller.SetBounds(client)?;
    }
    Ok(())
}
#[derive(Default)]
struct Session {
    host: Cell<Option<ICoreWebView2Controller>>,
    alive: Cell<bool>,
    ready: Cell<bool>,
    saved: Cell<bool>,
    prompt: Cell<bool>,
    launching: Cell<bool>,
    sky: Cell<Option<Picture>>,
}
impl Session {
    fn controller(&self) -> Option<ICoreWebView2Controller> {
        let host = self.host.take();
        self.host.set(host.clone());
        host
    }
}
pub struct Window(HWND, Rc<Session>);
impl Drop for Window {
    fn drop(&mut self) {
        self.1.alive.set(false);
        unsafe {
            let _ = ShowWindow(self.0, SW_HIDE);
            if let Some(controller) = self.1.host.take() {
                let _ = controller.Close();
            }
            let _ = DestroyWindow(self.0);
        }
    }
}

unsafe fn attach(
    hwnd: HWND,
    session: Rc<Session>,
    controller: &ICoreWebView2Controller,
    store: Store,
    initial: Initial,
) -> Result<()> {
    resize(controller, hwnd)?;
    if let Ok(v2) = controller.cast::<ICoreWebView2Controller2>() {
        v2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
            A: 255,
            R: 8,
            G: 11,
            B: 19,
        })?;
    }
    if let Ok(v4) = controller.cast::<ICoreWebView2Controller4>() {
        v4.SetAllowExternalDrop(false)?;
    }
    let view = controller.CoreWebView2()?;
    let settings = view.Settings()?;
    settings.SetAreHostObjectsAllowed(false)?;
    settings.SetIsWebMessageEnabled(true)?;
    settings.SetAreDefaultContextMenusEnabled(false)?;
    settings.SetAreDefaultScriptDialogsEnabled(false)?;
    settings.SetAreDevToolsEnabled(false)?;
    settings.SetIsZoomControlEnabled(false)?;
    settings.SetIsStatusBarEnabled(false)?;
    settings.SetIsBuiltInErrorPageEnabled(false)?;
    if let Ok(v3) = settings.cast::<ICoreWebView2Settings3>() {
        v3.SetAreBrowserAcceleratorKeysEnabled(false)?;
    }
    if let Ok(v4) = settings.cast::<ICoreWebView2Settings4>() {
        v4.SetIsPasswordAutosaveEnabled(false)?;
        v4.SetIsGeneralAutofillEnabled(false)?;
    }
    if let Ok(v5) = settings.cast::<ICoreWebView2Settings5>() {
        v5.SetIsPinchZoomEnabled(false)?;
    }
    if let Ok(v6) = settings.cast::<ICoreWebView2Settings6>() {
        v6.SetIsSwipeNavigationEnabled(false)?;
    }
    let html = page(&initial)?;

    // The runtime reports the internal data URI during NavigateToString and
    // about:blank for the resulting document. Only this exact document may load.
    let internal = Rc::new(format!(
        "data:text/html;charset=utf-8;base64,{}",
        BASE64.encode(html.as_bytes())
    ));
    let expected = internal.clone();
    let mut token = 0;
    let navigated = Cell::new(false);
    view.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let source = CoTaskMemPWSTR::from(uri).to_string();
                let trusted = source == "about:blank" || source == *expected;

                args.SetCancel(!trusted || navigated.replace(true))?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    view.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetHandled(true)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    view.add_ProcessFailed(
        &ProcessFailedEventHandler::create(Box::new(move |_, _| {
            post(hwnd, FAILED);
            Ok(())
        })),
        &mut token,
    )?;

    // Capture only a weak pointer here. Closing the controller releases every
    // callback, even when the user exits halfway through the introduction.
    let weak = Rc::downgrade(&session);
    view.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
            let (Some(web), Some(args), Some(s)) = (sender, args, weak.upgrade()) else {
                return Ok(());
            };
            if !s.alive.get() {
                return Ok(());
            }
            let mut source = PWSTR::null();
            args.Source(&mut source)?;
            let origin = CoTaskMemPWSTR::from(source).to_string();

            if origin != "about:blank" && origin != *internal {
                return Ok(());
            }
            let mut raw = PWSTR::null();
            args.WebMessageAsJson(&mut raw)?;
            let payload = CoTaskMemPWSTR::from(raw).to_string();

            // One final 160×90 RGBA field, never arbitrary screen pixels.
            let limit = if s.launching.get() {
                SKY_BYTES * 4 / 3 + 128
            } else {
                2048
            };
            if payload.len() > limit {
                return Ok(());
            }
            let Ok(message) = serde_json::from_str::<Message>(&payload) else {
                return Ok(());
            };
            match message {
                Message::Ready if !s.ready.replace(true) => post(hwnd, READY),
                Message::Failed => post(hwnd, FAILED),
                Message::Launch if s.saved.get() && !s.launching.replace(true) => {
                    post(hwnd, LAUNCH)
                }
                Message::Done { sky } if s.launching.get() => {
                    s.sky.set(decode_sky(&sky));
                    post(hwnd, WM_APP);
                }
                Message::Skip | Message::Save(_) if s.ready.get() && !s.saved.get() => {
                    let (choices, explicit) = match message {
                        Message::Save(opts) => (opts, true),
                        _ => (initial.choices.clone(), false),
                    };
                    let response = match store.save(choices) {
                        Ok(saved) => {
                            s.saved.set(true);
                            s.prompt.set(
                                explicit && saved.notify && !initial.granted && !initial.denied,
                            );

                            let mut value = json!(saved);
                            value["kind"] = json!("saved");
                            value
                        }
                        Err(message) => json!({"kind":"error", "message":message}),
                    };
                    if web
                        .PostWebMessageAsJson(&HSTRING::from(response.to_string()))
                        .is_err()
                    {
                        post(hwnd, FAILED);
                    } else if s.saved.get() {
                        // Keep the last screen alive while Rust builds the real, hidden dock.
                        post(hwnd, SAVED);
                    }
                }
                _ => (),
            }
            Ok(())
        })),
        &mut token,
    )?;
    controller.SetIsVisible(true)?;
    view.NavigateToString(&HSTRING::from(html))
}

unsafe fn start(hwnd: HWND, session: Rc<Session>, store: Store, initial: Initial) -> Result<()> {
    let path = HSTRING::from(store.dir.join("SetupBrowser").as_os_str());
    let ready =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
            if !session.alive.get() {
                return Ok(());
            }
            let Some(env) = env.filter(|_| status.is_ok()) else {
                post(hwnd, FAILED);
                return Ok(());
            };
            let controller_ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |status, value| {
                    if !session.alive.get() {
                        if let Some(c) = value {
                            let _ = c.Close();
                        }
                        return Ok(());
                    }
                    let Some(controller) = value.filter(|_| status.is_ok()) else {
                        post(hwnd, FAILED);
                        return Ok(());
                    };
                    session.host.set(Some(controller.clone()));
                    if attach(hwnd, session, &controller, store, initial).is_err() {
                        post(hwnd, FAILED);
                    }
                    Ok(())
                },
            ));
            if env
                .CreateCoreWebView2Controller(hwnd, &controller_ready)
                .is_err()
            {
                post(hwnd, FAILED);
            }
            Ok(())
        }));
    CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &path, None, &ready)
}

fn decode_sky(text: &str) -> Option<Picture> {
    if text.len() != SKY_BYTES * 4 / 3 {
        return None;
    }
    let mut data = BASE64.decode(text.as_bytes()).ok()?;
    if data.len() != SKY_BYTES {
        return None;
    }
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Some(Picture {
        w: 160,
        h: 90,
        data,
    })
}

#[derive(Default)]
pub struct Outcome {
    pub saved: bool,
    pub prompt: bool,
    pub window: Option<Window>,
}

#[derive(serde::Serialize)]
pub struct Destination {
    kind: &'static str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    lead: f32,
    label: String,
    motion: bool,
}
impl Destination {
    // Ratios are relative to the *full* setup window. CSS pixel scaling and the
    // inset setup artwork have no bearing on where the native pill ends.
    pub fn new(frame: RECT, dock: RECT, k: f32, pill: Box2, label: String, motion: bool) -> Self {
        let w = (frame.right - frame.left).max(1) as f32;
        let h = (frame.bottom - frame.top).max(1) as f32;
        let x = ((dock.left - frame.left) as f32 + k * (pill.x + pill.w * 0.5)) / w;
        let y = ((dock.top - frame.top) as f32 + k * (pill.y + pill.h * 0.5)) / h;
        Self {
            kind: "dock",
            x,
            y,
            w: k * pill.w / w,
            h: k * pill.h / h,
            lead: k * crate::paint::LEAD / h,
            label,
            motion: motion && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y),
        }
    }
}
pub fn show() -> Outcome {
    let result = Store::current()
        .map_err(|_| Error::from(E_FAIL))
        .and_then(|store| unsafe {
            let initial = store.initial(notifications::access());
            run(store, initial, false)
        });
    result.unwrap_or_else(|_| {
        unsafe {
            let _ = MessageBoxW(None, w!("Setup couldn’t open. Glint will start with your current settings. Repair Microsoft Edge WebView2 Runtime and choose Run setup again from Glint’s Windows button."), w!("Glint setup"), MB_OK | MB_ICONWARNING);
        }
        Outcome::default()
    })
}

unsafe fn set_priority(hwnd: HWND, active: bool) -> Result<()> {
    let after = if active { HWND_TOPMOST } else { HWND_NOTOPMOST };
    SetWindowPos(
        hwnd,
        Some(after),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
    )
}

unsafe fn is_topmost(hwnd: HWND) -> bool {
    GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
}

unsafe fn run(store: Store, initial: Initial, test: bool) -> Result<Outcome> {
    let module = GetModuleHandleW(None)?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: module.into(),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
        lpszClassName: CLASS,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err(Error::from_thread());
    }
    let mut r = bounds(None)?;
    if !test {
        if let Some(pin) = crate::shell::load("display.txt")
            .first()
            .filter(|p| !p.is_empty())
        {
            if let Some(m) = crate::screens::discover().iter().find(|m| m.id == *pin) {
                r = m.bounds;
            }
        }
    }
    let (x, y, width, height, style) = if test {
        (
            -25000,
            -25000,
            1280,
            720,
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        )
    } else {
        (
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            WS_EX_APPWINDOW | WS_EX_TOPMOST,
        )
    };
    let hwnd = CreateWindowExW(
        style,
        CLASS,
        w!("Glint setup"),
        WS_POPUP,
        x,
        y,
        width,
        height,
        None,
        None,
        Some(module.into()),
        None,
    )?;
    let s = Rc::new(Session::default());
    s.alive.set(true);
    let window = Window(hwnd, s.clone());
    for flag in [
        windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED,
        windows::Win32::Graphics::Dwm::DWMWA_EXCLUDED_FROM_PEEK,
    ] {
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            flag,
            (&1u32 as *const u32).cast(),
            4,
        );
    }
    // An installer can supply SW_HIDE for the first ShowWindow. Explicitly
    // show the full frame above the dock before WebView2 starts loading.
    let _ = ShowWindow(hwnd, if test { SW_SHOWNOACTIVATE } else { SW_SHOW });
    SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
    )?;
    if !test {
        let _ = SetForegroundWindow(hwnd);
    }
    if SetTimer(
        Some(hwnd),
        TIMEOUT,
        if test { 30_000 } else { 15_000 },
        None,
    ) == 0
    {
        return Err(Error::from_thread());
    }
    start(hwnd, s.clone(), store, initial)?;
    let phase = window.wait(test)?;
    Ok(Outcome {
        saved: s.saved.get(),
        prompt: s.prompt.get(),
        window: (phase == SAVED).then_some(window),
    })
}

impl Window {
    pub fn cover_dock(&self, dock: HWND) {
        unsafe {
            if is_topmost(self.0) || GetForegroundWindow() == self.0 {
                let _ = set_priority(self.0, true);
                let _ = SetWindowPos(
                    dock,
                    Some(self.0),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW,
                );
            }
        }
    }
    pub fn frame(&self) -> Option<RECT> {
        let mut r = RECT::default();
        unsafe {
            GetWindowRect(self.0, &mut r).ok()?;
        }
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }

    // Match the incoming native offset on the last WebView frame. The owner
    // shows the already-painted dock beneath us before dropping the window.
    pub fn land(
        &self,
        resolve: impl FnOnce(RECT) -> Result<Destination>,
    ) -> Result<Option<(RECT, Picture)>> {
        unsafe {
            if self.wait(false)? != LAUNCH {
                return Ok(None);
            }
            let rect = self.frame().ok_or_else(|| Error::from(E_FAIL))?;
            let target = resolve(rect)?;
            if target.motion && GetForegroundWindow() == self.0 {
                let _ = set_priority(self.0, true);
            }
            let controller = self.1.controller().ok_or_else(|| Error::from(E_FAIL))?;
            controller
                .CoreWebView2()?
                .PostWebMessageAsJson(&HSTRING::from(json!(target).to_string()))?;
            if SetTimer(Some(self.0), TIMEOUT, 4500, None) == 0 {
                return Err(Error::from_thread());
            }
            let result = self.wait(false);
            let _ = KillTimer(Some(self.0), TIMEOUT);
            result?;
            if target.motion && self.frame() == Some(rect) {
                Ok(self.1.sky.take().map(|picture| (rect, picture)))
            } else {
                Ok(None)
            }
        }
    }

    unsafe fn wait(&self, test: bool) -> Result<u32> {
        let Self(hwnd, s) = self;
        let hwnd = *hwnd;
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => return Err(Error::from_thread()),
                0 => {
                    PostQuitMessage(msg.wParam.0 as i32);
                    return Ok(WM_APP);
                }
                _ => (),
            }
            if msg.hwnd == hwnd {
                match msg.message {
                    READY => {
                        if !test {
                            let _ = KillTimer(Some(hwnd), TIMEOUT);
                        }
                        if let Some(host) = s.controller() {
                            if !test {
                                let _ = host.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                            }
                            #[cfg(test)]
                            if test {
                                drive(&host)?;
                            }
                        }
                    }

                    SAVED | LAUNCH | WM_APP => return Ok(msg.message),
                    FAILED | WM_TIMER if msg.message == FAILED || msg.wParam.0 == TIMEOUT => {
                        return Err(Error::from(E_FAIL))
                    }
                    RESIZE => {
                        if let Some(host) = s.controller() {
                            resize(&host, hwnd)?;
                        }
                    }
                    REFIT if !test => {
                        let r = bounds(Some(hwnd))?;
                        SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        )?;
                    }
                    _ => (),
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
unsafe fn drive(controller: &ICoreWebView2Controller) -> Result<()> {
    // Only compiled into the test harness. Use real DOM events and native IPC.
    let script = r#"
    (async()=>{

        const $=id=>document.getElementById(id);
        const wait=ms=>new Promise(r=>setTimeout(r,ms));
        const until=async id=>{while($(id).hidden)await wait(40);};
        $('stage').click();
        await until('name');
        $('name').value='Sky 🌌';
        $('name').dispatchEvent(new Event('input'));
        await wait(1100);
        if(!$('status').textContent.includes('Sky'))throw Error();
        $('go').click();
        await until('start');
        for (let id of ['start','win','auto'])$(id).click();
        await wait(690);
        $('go').click();
        await until('notify');
        $('notify').click();
        await wait(530);
        $('go').click();
        await until('finish');
        $('finish').click();
    })().catch(()=>window.chrome.webview.postMessage({kind:'failed'}));"#;
    controller
        .CoreWebView2()?
        .ExecuteScript(&HSTRING::from(script), None)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn landing_preserves_actual_pill_edges_on_every_display() {
        use crate::{
            model::{Layout, Mode},
            Screen,
        };
        for (left, top, w, h, dpi, apps) in [
            (0, 0, 2880, 1800, 192, 12),
            (-1122, -618, 1122, 618, 96, 8),
            (1920, -600, 1080, 1920, 144, 29),
            (0, 0, 3840, 1080, 120, 37),
        ] {
            let frame = RECT {
                left,
                top,
                right: left + w,
                bottom: top + h,
            };
            for raised in [false, true] {
                let screen = Screen::fit(frame, frame, frame.bottom, dpi, raised);
                let r = screen.window_rect();
                let pill = Layout::new(screen.width(), 807., Mode::Bar)
                    .with_pins(apps)
                    .media;
                let k = screen.scale;
                let dst = Destination::new(frame, r, k, pill, String::new(), true);
                assert!(dst.motion);
                let first_y = top as f32 + (dst.y - dst.lead) * h as f32;
                let expected_y = r.top as f32 + k * (pill.y + pill.h * 0.5 - crate::paint::LEAD);
                assert!((first_y - expected_y).abs() < 0.005);
                let x = left as f32 + (dst.x - dst.w / 2.) * w as f32;
                let bottom = top as f32 + (dst.y + dst.h / 2.) * h as f32;
                assert!((x - (r.left as f32 + k * pill.x)).abs() < 0.005);
                assert!((bottom - (r.top as f32 + k * (pill.y + pill.h))).abs() < 0.005);
                assert!((dst.w * w as f32 - k * pill.w).abs() < 0.005);
            }
        }
    }
    #[test]
    fn arrival_frame_is_a_fixed_opaque_color_field() {
        let data = [17, 32, 88, 0].repeat(SKY_BYTES / 4);
        let sky = decode_sky(&BASE64.encode(&data)).unwrap();
        assert_eq!(&sky.data[..4], &[88, 32, 17, 255]);
        assert!(decode_sky(&BASE64.encode(&data[4..])).is_none());
        assert!(decode_sky(&"?".repeat(SKY_BYTES * 4 / 3)).is_none());
        assert!(decode_sky("").is_none());
    }
    #[test]
    fn offline_document_is_bounded_and_names_are_data_only() {
        let name = "</script><b>untrusted</b>".to_string();
        let doc = page(&Initial {
            choices: Choices {
                name: name.clone(),
                ..Default::default()
            },
            granted: false,
            denied: false,
        })
        .unwrap();
        assert!(!doc.contains(&name));
        assert!(!doc.contains("DATA_"));
        assert!(!doc.contains("http:") && !doc.contains("https:"));
        assert!(doc.encode_utf16().count() * 2 < 2 * 1024 * 1024);
        assert!(doc.contains("connect-src 'none'"));
        for id in ["start", "win", "auto", "notify", "skip", "finish", "name"] {
            assert!(doc.contains(&format!("id=\"{id}\"")));
        }
    }
    #[test]
    #[ignore = "needs a desktop with the WebView2 Runtime"]
    fn live_setup_in_an_isolated_profile() {
        use windows::{core::BOOL, Win32::System::WinRT::*};
        unsafe {
            RoInitialize(RO_INIT_SINGLETHREADED).unwrap();
            let path =
                std::env::temp_dir().join(format!("Glint-setup-{}-offscreen", std::process::id()));
            fs::create_dir(&path).unwrap();
            let store = Store::sandbox(path.clone());
            let initial = store.initial(notifications::Access::Ask);
            let outcome = run(store, initial, true).unwrap();
            assert!(outcome.saved && outcome.prompt);
            let window = outcome.window.unwrap();
            assert!(is_topmost(window.0) && IsWindowVisible(window.0).as_bool());
            let prior = GetForegroundWindow();
            set_priority(window.0, false).unwrap();
            assert!(!is_topmost(window.0));
            set_priority(window.0, true).unwrap();
            assert!(is_topmost(window.0));
            assert_ne!(GetForegroundWindow(), window.0);
            assert_ne!(prior, window.0);
            // Exercise the native DWM bridge on the same STA, with a second
            // offscreen, non-activating window and no real taskbar changes.
            let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as _,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })
            .unwrap();
            let frame = window.frame().unwrap();
            let dock = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!("Glint setup landing test"),
                WS_POPUP,
                frame.left,
                frame.top,
                1,
                1,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let mut state = crate::model::State::new(true, true);
            state.welcome = true;
            state.name = "Sky 🌌".into();
            let screen = crate::Screen::fit(frame, frame, frame.bottom, 96, false);
            let mut view = crate::View::new(dock, &state, screen).unwrap();
            let landed = window
                .land(|rect| {
                    assert_eq!(rect, frame);
                    Ok(Destination::new(
                        rect,
                        screen.window_rect(),
                        screen.scale,
                        view.layout.media,
                        crate::ui::greeting(&state),
                        true,
                    ))
                })
                .unwrap();
            assert!(window.1.launching.get());
            let mut motion = TRUE;
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut motion as *mut BOOL).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            if motion.as_bool() {
                assert!(landed.is_some(), "missing setup sky");
            }
            if let Some((rect, picture)) = landed {
                assert_eq!(picture.data.len(), SKY_BYTES);
                window.cover_dock(dock);
                assert!(IsWindowVisible(dock).as_bool());
                assert_eq!(GetWindow(dock, GW_HWNDPREV).unwrap(), window.0);
                view.reveal_sides(rect, &picture);
                assert!(
                    view.arrival.as_ref().is_some_and(|a| a.has_sky()),
                    "the native sliding tracks or fading surface were not created"
                );
                let mut actual = RECT::default();
                GetWindowRect(dock, &mut actual).unwrap();
                assert_eq!(actual, screen.window_rect());
                let root = view.media.node.Parent().unwrap();
                let left = view.status.node.Parent().unwrap();
                let right = view.cpu.node.Parent().unwrap();
                assert_ne!(left, root);
                assert_ne!(right, root);
                assert_ne!(left, right);
                assert_eq!(left, view.date.base.node.Parent().unwrap());
                assert_eq!(right, view.desk.node.Parent().unwrap());
                // Orbit keeps the apps and their icons under Today while
                // the two side groups slide out from behind the center.
                assert_eq!(root, view.apps.node.Parent().unwrap());
                assert!(view
                    .icons
                    .iter()
                    .all(|icon| icon.node.Parent().unwrap() == root));
                // Only the stationary center pill accepts input during arrival.
                crate::HIT.with_borrow(|(_, hit)| {
                    assert_eq!(hit.as_slice(), &[(view.layout.media, 21.)]);
                });
                view.cancel(crate::ARRIVED);
                view.finish_arrival();
                assert_eq!(view.apps.node.Parent().unwrap(), root);
                assert_eq!(view.date.base.node.Parent().unwrap(), root);
                assert_eq!(view.cpu.node.Parent().unwrap(), root);
                assert_eq!(view.desk.node.Parent().unwrap(), root);
                assert!(view
                    .icons
                    .iter()
                    .all(|icon| icon.node.Parent().unwrap() == root));
                assert_eq!(crate::HIT.with_borrow(|(_, hit)| hit.len()), 6);
                view.retire_greeting(&state).unwrap();
                assert!(view.outgoing_banner.is_some());
                view.finish_banner().unwrap();
                assert!(view.outgoing_banner.is_none());
            }
            drop(window);
            view.scene.detach().unwrap();
            drop(view);
            DestroyWindow(dock).unwrap();
            drop(queue);
            let store = Store::sandbox(path.clone());
            let saved = store.initial(notifications::Access::Ask).choices;
            assert_eq!(
                saved,
                Choices {
                    name: "Sky 🌌".into(),
                    start: true,
                    auto: true,
                    win: false,
                    notify: true
                }
            );
            store
                .save(Choices {
                    start: false,
                    ..saved
                })
                .unwrap();
            assert!(!path.join("Glint.lnk").exists());
            RoUninitialize();
            for _ in 0..30 {
                if fs::remove_dir_all(&path).is_ok() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            eprintln!("WebView2 is still closing the temporary test profile");
        }
    }
}
