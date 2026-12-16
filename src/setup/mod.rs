//! Full-screen first run. The web surface is local, short-lived and has no file,
//! network, shell or general-purpose native bridge. The dock remains native.
mod preferences;
use crate::notifications;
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

const TIMEOUT: usize = 1;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Message {
    Ready,
    Save(Choices),
    Skip,
    Done,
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
        )
        .replace(
            "DATA_LAKE",
            &image("jpeg", include_bytes!("../../setup/lake.jpg")),
        )
        .replace(
            "DATA_DOCK",
            &image("png", include_bytes!("../../setup/dock.png")),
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
}
impl Session {
    fn controller(&self) -> Option<ICoreWebView2Controller> {
        let host = self.host.take();
        self.host.set(host.clone());
        host
    }
}
struct Window(HWND, Rc<Session>);
impl Drop for Window {
    fn drop(&mut self) {
        self.1.alive.set(false);
        unsafe {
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

            if payload.len() > 2048 {
                return Ok(());
            }
            let Ok(message) = serde_json::from_str::<Message>(&payload) else {
                return Ok(());
            };
            match message {
                Message::Ready if !s.ready.replace(true) => post(hwnd, READY),
                Message::Failed => post(hwnd, FAILED),
                Message::Done if s.saved.get() => post(hwnd, WM_APP),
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
                    web.PostWebMessageAsJson(&HSTRING::from(response.to_string()))?;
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

#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    pub saved: bool,
    pub prompt: bool,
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
    let r = bounds(None)?;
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
            WS_EX_APPWINDOW,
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
    let _window = Window(hwnd, s.clone());
    let _ = ShowWindow(hwnd, if test { SW_SHOWNOACTIVATE } else { SW_SHOW });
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
    let mut msg = MSG::default();
    loop {
        match GetMessageW(&mut msg, None, 0, 0).0 {
            -1 => return Err(Error::from_thread()),
            0 => {
                PostQuitMessage(msg.wParam.0 as i32);
                break;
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

                WM_APP => break,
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
    Ok(Outcome {
        saved: s.saved.get(),
        prompt: s.prompt.get(),
    })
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
        use windows::Win32::System::WinRT::*;
        unsafe {
            RoInitialize(RO_INIT_SINGLETHREADED).unwrap();
            let path =
                std::env::temp_dir().join(format!("Glint-setup-{}-offscreen", std::process::id()));
            fs::create_dir(&path).unwrap();
            let store = Store::sandbox(path.clone());
            let initial = store.initial(notifications::Access::Ask);
            let outcome = run(store, initial, true).unwrap();
            assert!(outcome.saved && outcome.prompt);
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
