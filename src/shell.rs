//! Local shell integration. The launcher key handler is isolated in winkey.rs.
use super::paint::{Box2, Picture};
use std::{env, fs, path::PathBuf, sync::mpsc};
use windows::{
    core::*,
    Storage::Streams::*,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*, Imaging::*},
        System::{
            Com::*, Power::*, ProcessStatus::*, SystemInformation::*, Threading::*, WinRT::*,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

mod media;
pub use media::{control, Music};

pub const READY: u32 = WM_APP + 1;
pub static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[derive(Clone)]
pub struct Item {
    pub name: String,
    pub path: String,
    pub image: Picture,
}
impl Item {
    pub fn new(name: &str, path: &str) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            image: Picture::default(),
        }
    }
    pub fn matches(&self, win: &Window) -> bool {
        let app = self.name.to_lowercase();
        let exe = &win.exe;
        let key = match app.as_str() {
            "chatgpt" if self.path.contains(".Codex_") => "codex",
            "windows clock" | "clock" => "time",
            "whatsapp" => "whatsapp.root",
            "file explorer" => "explorer",
            "google chrome" => "chrome",
            "visual studio code" | "microsoft visual studio code" => "code",
            "microsoft edge" => "msedge",
            "terminal" | "windows terminal" => "windowsterminal",
            "terminal preview" | "windows terminal preview" => "windowsterminalpreview",
            "settings" => "systemsettings",
            "microsoft word" | "word" => "winword",
            "paint" => "mspaint",
            "calculator" => "calculatorapp",
            "microsoft store" => "winstore.app",
            "windows powershell" => "powershell",
            "firefox" => "firefox",
            _ => &app,
        };
        exe == key
            || app.replace(' ', "") == *exe
            || (exe.is_empty() && win.name.to_lowercase().ends_with(&format!(" - {app}")))
    }
}
unsafe fn string(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0.cast()));
    s
}
pub fn folder(id: &GUID) -> String {
    unsafe {
        SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .map(|p| string(p))
            .unwrap_or_default()
    }
}
pub fn data_file(name: &str) -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(folder(&FOLDERID_LocalAppData)));
    base.join("Glint").join(name)
}
pub fn save(name: &str, v: &[String]) -> bool {
    let path = data_file(name);
    let Some(parent) = path.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let mut nonce = [0u8; 8];
    let _ = getrandom::fill(&mut nonce);
    let suffix = u64::from_le_bytes(nonce);
    let tmp = parent.join(format!("{name}.{}.{suffix:016x}.tmp", std::process::id()));
    if fs::write(&tmp, v.join("\n")).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, &path).is_ok() {
        return true;
    }
    let ok = fs::write(&path, v.join("\n")).is_ok();
    let _ = fs::remove_file(&tmp);
    ok
}
pub fn load(name: &str) -> Vec<String> {
    fs::read_to_string(data_file(name))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

unsafe fn icon(item: &IShellItem) -> Result<Picture> {
    let image: IShellItemImageFactory = item.cast()?;
    // Ask for the largest available source. Do not let GDI stretch a small
    // icon to an arbitrary intermediate size (which destroys contour detail).
    let flags = SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK;
    let bmp = image
        .GetImage(SIZE { cx: 256, cy: 256 }, flags)
        .or_else(|_| image.GetImage(SIZE { cx: 128, cy: 128 }, SIIGBF_ICONONLY))?;
    let mut bm = BITMAP::default();
    GetObjectW(
        bmp.into(),
        size_of::<BITMAP>() as i32,
        Some((&mut bm as *mut BITMAP).cast()),
    );
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    let mut pic = Picture::default();
    if w > 0 && h > 0 && w <= 512 && h <= 512 {
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut data = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        if !dc.is_invalid() {
            let lines = GetDIBits(
                dc,
                bmp,
                0,
                h as u32,
                Some(data.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, dc);
            if lines > 0 {
                if bm.bmBitsPixel < 32 {
                    for p in data.as_chunks_mut::<4>().0 {
                        p[3] = 255;
                    }
                }
                pic = Picture {
                    data,
                    w: w as _,
                    h: h as _,
                };
            }
        }
    }
    let _ = DeleteObject(bmp.into());
    let dpi = windows::Win32::UI::HiDpi::GetDpiForSystem();
    Ok(pic.icon_ready(match dpi {
        0..=192 => 128,
        193..=288 => 192,
        _ => 256,
    }))
}
pub fn path_icon(path: &str) -> Picture {
    unsafe {
        let item: Result<IShellItem> = SHCreateItemFromParsingName(&HSTRING::from(path), None);
        item.and_then(|i| icon(&i)).unwrap_or_default()
    }
}
const ORDER: &[&str] = &[
    "File Explorer",
    "Google Chrome",
    "Spotify",
    "Visual Studio Code",
    "Notion",
    "ChatGPT",
    "Claude",
    "Discord",
    "WhatsApp",
    "Photos",
    "Settings",
    "Microsoft Store",
    "Calculator",
    "Paint",
    "Notepad",
    "Terminal",
    "Clock",
    "Camera",
    "Microsoft Edge",
    "Firefox",
    "Snipping Tool",
    "Word",
    "Excel",
    "PowerPoint",
    "Outlook",
    "OneNote",
    "Copilot",
    "Codex",
    "Windows Media Player",
    "Media Player",
    "Microsoft Teams",
    "Maps",
    "Windows Security",
    "Task Manager",
    "Windows PowerShell",
];
fn rank(name: &str) -> usize {
    ORDER
        .iter()
        .position(|s| name.eq_ignore_ascii_case(s))
        .unwrap_or(ORDER.len())
}
pub fn fallback() -> Vec<Item> {
    let mut a = Vec::new();
    for (n, p) in [
        ("File Explorer", "explorer.exe"),
        ("Settings", "ms-settings:"),
        ("Calculator", "calc.exe"),
        ("Paint", "mspaint.exe"),
        ("Notepad", "notepad.exe"),
        ("Task Manager", "taskmgr.exe"),
    ] {
        a.push(Item::new(n, p));
    }
    a
}
unsafe fn installed() -> Result<Vec<(Item, IShellItem)>> {
    let root: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
    let list: IEnumShellItems = root.BindToHandler(None, &BHID_EnumItems)?;
    let mut result = Vec::new();
    loop {
        let mut batch = [None];
        if list.Next(&mut batch, None).is_err() {
            break;
        }
        let Some(obj) = batch[0].take() else { break };
        let Ok(n) = obj.GetDisplayName(SIGDN_NORMALDISPLAY) else {
            continue;
        };
        let name = string(n);
        let Ok(p) = obj.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) else {
            continue;
        };
        let id = string(p);
        if name.is_empty() || id.is_empty() {
            continue;
        }
        let path = format!(r"shell:AppsFolder\{id}");
        result.push((Item::new(&name, &path), obj));
    }
    result.sort_by_cached_key(|(it, _)| (rank(&it.name), it.name.to_lowercase()));
    result.dedup_by(|a, b| a.0.name == b.0.name);
    Ok(result)
}
fn recent_document(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    !lower.is_empty()
        && ![
            "ms-photos",
            "ms-screenclip",
            "ms-settings",
            "ms-windows-store",
            "microsoft-edge:",
            "shell:",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}
#[test]
fn recent_documents_are_readable() {
    assert!(!recent_document("ms-photospareprocess"));
    assert!(!recent_document("ms-settings"));
    assert!(recent_document("First draft.docx"));
    assert!(recent_document("Holiday photos"));
}
pub fn recent(demo: bool) -> Vec<Item> {
    let mut files = vec![];
    if !demo {
        if let Ok(paths) = fs::read_dir(folder(&FOLDERID_Recent)) {
            let mut entries: Vec<_> = paths
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    if !path.extension()?.eq_ignore_ascii_case("lnk") {
                        return None;
                    }
                    // Shell protocol hand-offs and app-internal jump-list links
                    // have no user-facing document name.
                    if !recent_document(path.file_stem()?.to_str()?) {
                        return None;
                    }
                    let stamp = entry.metadata().ok()?.modified().ok()?;
                    Some((stamp, path))
                })
                .collect();
            entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (_, p) in entries.into_iter().take(24) {
                if let (Some(n), Some(path)) = (p.file_stem(), p.to_str()) {
                    files.push(Item::new(&n.to_string_lossy(), path));
                }
            }
        }
    }
    for (name, dir) in [
        ("Downloads", FOLDERID_Downloads),
        ("Documents", FOLDERID_Documents),
        ("Pictures", FOLDERID_Pictures),
        ("Music", FOLDERID_Music),
        ("Videos", FOLDERID_Videos),
        ("Desktop", FOLDERID_Desktop),
    ] {
        let path = folder(&dir);
        if !path.is_empty() {
            files.push(Item::new(name, &path));
        }
    }
    files
}
pub enum Update {
    Apps(Vec<Item>, Vec<Item>),
    Music(Music),
    Toast(crate::notifications::Notice),
    Withdraw(crate::notifications::Stamp),
    Access(crate::notifications::Access),
    Icons(Vec<(usize, Picture)>),
    Extra(String, Picture),
}
pub enum Request {
    Catalog(Vec<usize>),
    File(String),
}
pub type IconRequest = mpsc::Sender<Request>;
pub fn workers(
    hwnd: HWND,
    demo: bool,
    alerts: bool,
) -> (
    mpsc::Receiver<Update>,
    IconRequest,
    Option<crate::notifications::Client>,
) {
    let (request, needed) = mpsc::channel::<Request>();
    let (tx, rx) = mpsc::channel();
    let h = hwnd.0 as usize;
    let listener = (!demo).then(|| crate::notifications::listen(h, tx.clone(), alerts));
    let apps = tx.clone();
    std::thread::spawn(move || unsafe {
        let init = RoInitialize(RO_INIT_SINGLETHREADED).is_ok();
        let mut items = Vec::new();
        // Keep the actual AppsFolder shell items in their owning COM apartment.
        // An AppUserModelID can launch successfully yet fail to resolve for icons
        // when parsed as a filesystem path. Never send COM interfaces to the UI.
        let mut sources = Vec::new();
        if let Ok(list) = installed() {
            let pinned = if demo { vec![] } else { load("dock.txt") };
            for (i, (mut item, shell)) in list.into_iter().enumerate() {
                if i < 20 || pinned.contains(&item.name) {
                    item.image = icon(&shell).unwrap_or_default();
                }
                sources.push(shell);
                items.push(item);
            }
        }
        if items.is_empty() {
            items = fallback();
        }
        let mut files = recent(demo);
        for f in files.iter_mut().take(6) {
            if !f
                .path
                .get(f.path.len().saturating_sub(4)..)
                .is_some_and(|s| s.eq_ignore_ascii_case(".lnk"))
            {
                f.image = path_icon(&f.path);
            }
        }
        if apps.send(Update::Apps(items, files)).is_ok() {
            let _ = PostMessageW(Some(HWND(h as _)), READY, WPARAM(0), LPARAM(0));
        }
        // This thread owns shell image extraction; input and drawing never wait for disk.
        while let Ok(job) = needed.recv() {
            let batch = match job {
                Request::Catalog(v) => v,
                Request::File(path) => {
                    let picture = path_icon(&path);
                    if picture.w > 0 && apps.send(Update::Extra(path, picture)).is_ok() {
                        let _ = PostMessageW(Some(HWND(h as _)), READY, WPARAM(0), LPARAM(0));
                    }
                    continue;
                }
            };
            for ids in batch.chunks(9) {
                let images = ids
                    .iter()
                    .filter_map(|&i| {
                        let picture = icon(sources.get(i)?).ok()?;
                        (picture.w > 0).then_some((i, picture))
                    })
                    .collect::<Vec<_>>();
                if !images.is_empty() {
                    if apps.send(Update::Icons(images)).is_err() {
                        break;
                    }
                    let _ = PostMessageW(Some(HWND(h as _)), READY, WPARAM(0), LPARAM(0));
                }
            }
        }
        drop(sources);
        if init {
            RoUninitialize();
        }
    });
    if !demo {
        std::thread::spawn(move || unsafe {
            if RoInitialize(RO_INIT_MULTITHREADED).is_ok() {
                media::run(h, tx);
                RoUninitialize();
            }
        });
    }
    (rx, request, listener)
}
pub unsafe fn read_art(reference: &IRandomAccessStreamReference) -> Result<Picture> {
    read_art_at(reference, 128)
}
unsafe fn read_art_at(reference: &IRandomAccessStreamReference, size: u32) -> Result<Picture> {
    let stream = reference.OpenReadAsync()?.join()?;
    let n = stream.Size()?;
    if n == 0 || n > 6 * 1024 * 1024 {
        return Ok(Picture::default());
    }
    let buf = Buffer::Create(n as u32)?;
    let bytes = stream
        .ReadAsync(&buf, n as u32, InputStreamOptions::None)?
        .join()?;
    let mut data = vec![0u8; bytes.Length()? as usize];
    DataReader::FromBuffer(&bytes)?.ReadBytes(&mut data)?;
    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let src = factory.CreateStream()?;
    src.InitializeFromMemory(&data)?;
    let decoder =
        factory.CreateDecoderFromStream(&src, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
    let frame = decoder.GetFrame(0)?;
    let scale = factory.CreateBitmapScaler()?;
    let (mut w, mut h) = (0, 0);
    frame.GetSize(&mut w, &mut h)?;
    // Crop rectangular player art before resizing. This keeps circular favicons
    // and cover details in proportion on both the pill and the Today page.
    let side = w.min(h);
    if side == 0 || w.max(h) > 16384 {
        return Ok(Picture::default());
    }
    let crop = factory.CreateBitmapClipper()?;
    crop.Initialize(
        &frame,
        &WICRect {
            X: ((w - side) / 2) as i32,
            Y: ((h - side) / 2) as i32,
            Width: side as i32,
            Height: side as i32,
        },
    )?;
    scale.Initialize(&crop, size, size, WICBitmapInterpolationModeFant)?;
    let conv = factory.CreateFormatConverter()?;
    conv.Initialize(
        &scale,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.,
        WICBitmapPaletteTypeCustom,
    )?;
    let mut pic = Picture {
        w: size,
        h: size,
        data: vec![0u8; (size * size * 4) as usize],
    };
    conv.CopyPixels(std::ptr::null(), size * 4, &mut pic.data)?;
    Ok(pic)
}
pub fn launch(path: &str) -> bool {
    unsafe {
        if path.is_empty() {
            return false;
        }
        ShellExecuteW(
            None,
            PCWSTR::null(),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
        .0 as usize
            > 32
    }
}
pub fn desktop() {
    unsafe {
        if let Ok(s) = CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_ALL) {
            let _ = s.ToggleDesktop();
        }
    }
}
#[derive(Clone)]
pub struct Window {
    pub hwnd: HWND,
    pub name: String,
    pub exe: String,
    pub path: String,
    pub pid: u32,
}
impl Window {
    pub fn alive(&self) -> bool {
        let mut current = 0;
        unsafe {
            GetWindowThreadProcessId(self.hwnd, Some(&mut current));
        }
        current != 0 && current == self.pid
    }
    pub fn fallback(&self) -> Item {
        let label = match self.exe.as_str() {
            "windowsterminal" => "Terminal",
            "conhost" | "openconsole" => "Console",
            "pwsh" => "PowerShell",
            _ => self
                .path
                .rsplit('\\')
                .next()
                .unwrap_or("")
                .rsplit_once('.')
                .map(|x| x.0)
                .filter(|x| !x.is_empty())
                .unwrap_or(&self.name),
        };
        Item::new(label, &self.path)
    }
}
// UWP windows can share the same frame process. Use the hosted app
// identity for grouping but keep the outer HWND for activation.
struct Hosted {
    frame_pid: u32,
    app_pid: u32,
}
unsafe extern "system" fn hosted(child: HWND, data: LPARAM) -> BOOL {
    let mut class = [0u16; 96];
    let n = GetClassNameW(child, &mut class) as usize;
    if String::from_utf16_lossy(&class[..n]) == "Windows.UI.Core.CoreWindow" {
        let state = &mut *(data.0 as *mut Hosted);
        let mut child_pid = 0;
        GetWindowThreadProcessId(child, Some(&mut child_pid));
        if child_pid != 0 && child_pid != state.frame_pid {
            state.app_pid = child_pid;
            return FALSE;
        }
    }
    TRUE
}
pub fn windows() -> Vec<Window> {
    unsafe {
        unsafe extern "system" fn collect(h: HWND, data: LPARAM) -> BOOL {
            let out = &mut *(data.0 as *mut Vec<Window>);
            if !IsWindowVisible(h).as_bool() || h == GetShellWindow() {
                return TRUE;
            }
            let flags = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if flags & WS_EX_APPWINDOW.0 == 0
                && (GetWindow(h, GW_OWNER).is_ok()
                    || flags & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0)
            {
                return TRUE;
            }
            let mut title = [0u16; 512];
            let count = GetWindowTextW(h, &mut title);
            if count == 0 && flags & WS_EX_APPWINDOW.0 == 0 {
                return TRUE;
            }
            let mut cloak = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloak as *mut u32).cast(), 4);
            if cloak != 0 {
                return TRUE;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == std::process::id() {
                return TRUE;
            }
            let mut name = String::from_utf16_lossy(&title[..count as usize]);
            if name == "Program Manager" || name == "Glint backdrop" {
                return TRUE;
            }
            let mut path = String::new();
            let mut image_pid = pid;
            let mut class = [0u16; 96];
            let size = GetClassNameW(h, &mut class) as usize;
            let class = String::from_utf16_lossy(&class[..size]);
            if matches!(
                class.as_str(),
                "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
            ) || class.starts_with("Glint.")
            {
                return TRUE;
            }
            if class == "ApplicationFrameWindow" {
                let mut state = Hosted {
                    frame_pid: pid,
                    app_pid: pid,
                };
                let _ = EnumChildWindows(
                    Some(h),
                    Some(hosted),
                    LPARAM((&mut state as *mut Hosted) as isize),
                );
                image_pid = state.app_pid;
            }
            if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, image_pid) {
                let mut file = [0u16; 1024];
                let mut n = file.len() as u32;
                if QueryFullProcessImageNameW(
                    process,
                    PROCESS_NAME_WIN32,
                    PWSTR(file.as_mut_ptr()),
                    &mut n,
                )
                .is_ok()
                {
                    path = String::from_utf16_lossy(&file[..n as usize]);
                }
                let _ = CloseHandle(process);
            }
            let mut exe: String = path
                .rsplit('\\')
                .next()
                .unwrap_or("")
                .to_lowercase()
                .trim_end_matches(".exe")
                .into();
            if class == "CASCADIA_HOSTING_WINDOW_CLASS" && exe.is_empty() {
                exe = "windowsterminal".into();
            }
            if name.is_empty() {
                name = if exe.is_empty() {
                    "Window".into()
                } else {
                    exe.clone()
                };
            }
            out.push(Window {
                hwnd: h,
                name,
                exe,
                path,
                pid,
            });
            TRUE
        }
        let mut result: Vec<Window> = Vec::new();
        let _ = EnumWindows(
            Some(collect),
            LPARAM((&mut result as *mut Vec<Window>) as _),
        );
        result
    }
}
pub fn foreground(dock: HWND, previous: HWND) -> HWND {
    unsafe {
        let own = std::process::id();
        let ready = |w: HWND| -> bool {
            if w.0.is_null() || !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() {
                return false;
            }
            let mut cloak = 0u32;
            let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, (&mut cloak as *mut u32).cast(), 4);
            cloak == 0
        };
        let external = |h: HWND| -> Option<HWND> {
            if h.0.is_null() || h == dock || !IsWindow(Some(h)).as_bool() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == 0 || pid == own {
                return None;
            }
            let root = GetAncestor(h, GA_ROOTOWNER);
            if !root.0.is_null() && ready(root) {
                return Some(root);
            }
            ready(h).then_some(h)
        };
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return HWND::default();
        }
        if fg == dock {
            return external(previous).unwrap_or_default();
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == own {
            return external(previous).unwrap_or_default();
        }
        external(fg).unwrap_or_default()
    }
}
pub fn minimize_active(dock: HWND, previous: HWND, target: HWND) -> bool {
    unsafe {
        let focus = GetForegroundWindow();
        let active = if focus == dock { previous } else { focus };
        active == target
            && !IsIconic(target).as_bool()
            && (GetWindowLongW(target, GWL_STYLE) as u32 & WS_MINIMIZEBOX.0) != 0
            && PostMessageW(
                Some(target),
                WM_SYSCOMMAND,
                WPARAM(SC_MINIMIZE as usize),
                LPARAM(0),
            )
            .is_ok()
    }
}
pub fn activate(h: HWND) {
    unsafe {
        let target = GetLastActivePopup(h);
        let h = if !target.is_invalid() && IsWindowVisible(target).as_bool() {
            target
        } else {
            h
        };
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
    }
}
pub struct Thumb {
    id: isize,
    source: (i32, i32),
    visible: bool,
}
impl Drop for Thumb {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.id);
        }
    }
}
impl Thumb {
    pub fn new(host: HWND, source: HWND) -> Result<Self> {
        unsafe {
            let mut t = Self {
                id: DwmRegisterThumbnail(host, source)?,
                source: (1, 1),
                visible: false,
            };
            let sz = DwmQueryThumbnailSourceSize(t.id)?;
            t.source = (sz.cx.max(1), sz.cy.max(1));
            Ok(t)
        }
    }
    pub fn refresh_size(&mut self) {
        unsafe {
            if let Ok(sz) = DwmQueryThumbnailSourceSize(self.id) {
                self.source = (sz.cx.max(1), sz.cy.max(1));
            }
        }
    }
    // DWM lives outside the Composition visual tree. Apply the same native
    // crop to both rectangles, so a clipped edge never squashes a window.
    pub fn place(&mut self, cell: Box2, clip: Box2, scale: f32, opacity: u8) -> Result<()> {
        let projection = crate::preview::projection(self.source, cell, clip, scale);
        let props = if let Some((src, dst)) = projection.filter(|_| opacity > 0) {
            DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_VISIBLE
                    | DWM_TNP_RECTDESTINATION
                    | DWM_TNP_RECTSOURCE
                    | DWM_TNP_OPACITY,
                rcDestination: dst,
                rcSource: src,
                opacity,
                fVisible: TRUE,
                ..Default::default()
            }
        } else if self.visible {
            DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_VISIBLE,
                fVisible: FALSE,
                ..Default::default()
            }
        } else {
            return Ok(());
        };
        unsafe { DwmUpdateThumbnailProperties(self.id, &props)? };
        self.visible = props.fVisible.as_bool();
        Ok(())
    }
}
#[derive(Default)]
pub struct Stats {
    prev: Option<(u64, u64)>,
    pub cpu: u32,
    pub mem: u32,
    pub used: f64,
    pub total: f64,
    pub own: f64,
    pub history: [u32; 26],
    pub samples: usize,
    pub battery: u8,
    pub ac: bool,
}
impl Stats {
    pub fn demo() -> Self {
        let history = [
            14, 16, 15, 18, 22, 20, 19, 24, 29, 27, 23, 21, 25, 31, 34, 28, 24, 22, 26, 30, 27, 23,
            20, 22, 24, 21,
        ];
        Self {
            prev: None,
            cpu: 21,
            mem: 48,
            used: 15.4,
            total: 32.0,
            own: 34.2,
            history,
            samples: history.len(),
            battery: 82,
            ac: true,
        }
    }
    pub fn peak_cpu(&self) -> u32 {
        let start = self.history.len().saturating_sub(self.samples);
        self.history[start..]
            .iter()
            .copied()
            .max()
            .unwrap_or(self.cpu)
    }
    pub fn sample(&mut self) {
        unsafe {
            let mut i = FILETIME::default();
            let mut k = i;
            let mut u = i;
            if GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).is_ok() {
                let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) + t.dwLowDateTime as u64;
                let (tick, idle) = (f(k) + f(u), f(i));
                if let Some((pt, pi)) = self.prev {
                    let delta = tick.saturating_sub(pt);
                    if let Some(pct) = delta
                        .saturating_sub(idle.saturating_sub(pi))
                        .saturating_mul(100)
                        .checked_div(delta)
                    {
                        self.cpu = pct as u32;
                        self.prev = Some((tick, idle));
                        self.history.rotate_left(1);
                        self.history[25] = self.cpu;
                        self.samples = (self.samples + 1).min(26);
                    }
                } else {
                    self.prev = Some((tick, idle));
                }
            }
            let mut ram = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as _,
                ..Default::default()
            };
            if GlobalMemoryStatusEx(&mut ram).is_ok() {
                self.mem = ram.dwMemoryLoad;
                self.total = ram.ullTotalPhys as f64 / 1073741824.;
                self.used = self.total - ram.ullAvailPhys as f64 / 1073741824.;
            }
            let mut p = PROCESS_MEMORY_COUNTERS {
                cb: size_of::<PROCESS_MEMORY_COUNTERS>() as _,
                ..Default::default()
            };
            if GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut p,
                size_of::<PROCESS_MEMORY_COUNTERS>() as _,
            )
            .is_ok()
            {
                self.own = p.WorkingSetSize as f64 / 1048576.;
            }
            let mut power = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut power).is_ok() {
                self.battery = power.BatteryLifePercent;
                self.ac = power.ACLineStatus == 1;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stats_peak_cpu_tracks_active_window_and_demo_curve() {
        let mut s = Stats {
            cpu: 17,
            ..Default::default()
        };
        assert_eq!(s.peak_cpu(), 17);
        s.samples = 3;
        s.history[23] = 12;
        s.history[24] = 68;
        s.history[25] = 24;
        s.history[0] = 99;
        assert_eq!(s.peak_cpu(), 68);
        let demo = Stats::demo();
        assert_eq!(demo.samples, 26);
        assert_eq!(demo.peak_cpu(), 34);
    }
}
