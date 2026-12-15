//! Display topology is refreshed on system notifications. Edge checks only
//! consult this cache, even when the displays have different origins or scales.
use windows::{
    core::{BOOL, PCWSTR},
    Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::*,
        UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI},
    },
};

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: String,
    pub name: String,
    pub bounds: RECT,
    pub work: RECT,
    pub dpi: u32,
    pub hz: u32,
    pub primary: bool,
}

impl Monitor {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let a = self.bounds;
        (a.left..a.right).contains(&x) && (a.top..a.bottom).contains(&y)
    }
    pub fn detail(&self) -> String {
        let a = self.bounds;
        let mut text = format!(
            "{} × {}   ·   {}%",
            a.right - a.left,
            a.bottom - a.top,
            (self.dpi * 100 + 48) / 96
        );
        if self.hz > 1 {
            text.push_str(&format!("   ·   {} Hz", self.hz));
        }
        text
    }
}
fn wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|v| *v == 0).unwrap_or(buf.len())])
}
pub fn discover() -> Vec<Monitor> {
    unsafe extern "system" fn visit(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<Monitor>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as _;
        if !GetMonitorInfoW(m, &mut info.monitorInfo).as_bool() {
            return BOOL(1);
        }
        let display = PCWSTR(info.szDevice.as_ptr());
        let mut dx = 0;
        let mut dy = 0;
        if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() || dx == 0 {
            dx = GetDpiForSystem();
        }
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as _,
            ..Default::default()
        };
        let _ = EnumDisplaySettingsW(display, ENUM_CURRENT_SETTINGS, &mut mode);
        let mut d = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as _,
            ..Default::default()
        };
        let _ = EnumDisplayDevicesW(display, 0, &mut d, 1);
        let mut id = wide(&d.DeviceID);
        if id.is_empty() {
            id = wide(&info.szDevice);
        }
        let name = wide(&d.DeviceString);
        out.push(Monitor {
            id,
            name,
            bounds: info.monitorInfo.rcMonitor,
            work: info.monitorInfo.rcWork,
            dpi: dx,
            hz: mode.dmDisplayFrequency,
            primary: info.monitorInfo.dwFlags & 1 != 0,
        });
        BOOL(1)
    }
    let mut out: Vec<Monitor> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(visit),
            LPARAM((&mut out as *mut Vec<Monitor>) as isize),
        );
    }
    out.sort_by_key(|d| (!d.primary, d.bounds.left, d.bounds.top));
    out
}

pub fn preferred(list: &[Monitor], pin: &str, last: &str) -> usize {
    let target = if pin.is_empty() { last } else { pin };
    list.iter().position(|d| d.id == target).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    pub fn monitor(id: &str, left: i32, top: i32, dpi: u32) -> Monitor {
        let rect = RECT {
            left,
            top,
            right: left + 1920,
            bottom: top + 1080,
        };
        Monitor {
            id: id.into(),
            name: String::new(),
            bounds: rect,
            work: rect,
            dpi,
            hz: 120,
            primary: left == 0,
        }
    }
    #[test]
    fn handles_negative_and_offset_origins_and_disconnects() {
        let v = [
            monitor("a", 0, 0, 96),
            monitor("b", -1920, -280, 120),
            monitor("c", 0, 1080, 144),
        ];
        assert!(v[1].contains(-1, 799));
        assert!(!v[1].contains(0, 799));
        assert!(!v[0].contains(0, 1080));
        assert!(v[2].contains(0, 1080));
        assert_eq!(preferred(&v, "", "b"), 1);
        assert_eq!(preferred(&v, "c", "b"), 2);
        assert_eq!(preferred(&v[..2], "c", "b"), 0);
        assert_eq!(v[1].detail(), "1920 × 1080   ·   125%   ·   120 Hz");
    }

    #[test]
    fn mixed_dpi_and_portrait_layouts_fit_each_work_area() {
        use crate::{model::Mode, Screen};
        for (w, h, dx, dy, dpi, reserved) in [
            (2880, 1800, 0, 0, 192, 2),
            (1920, 1080, -1920, 100, 120, 48),
            (1080, 1920, 2880, -120, 144, 60),
            (1366, 768, 0, -768, 96, 0),
            (3840, 2160, -3840, -2160, 192, 64),
            (3440, 1440, 0, 1800, 120, 0),
        ] {
            let mut m = monitor("a", dx, dy, dpi);
            m.bounds.right = dx + w;
            m.bounds.bottom = dy + h;
            m.work = m.bounds;
            m.work.bottom -= reserved;
            for lifted in [false, true] {
                let scr = Screen::on_display(&m, lifted, true);
                assert_eq!(scr.edge_bottom, dy + h);
                assert_eq!(
                    Screen::on_display(&m, lifted, false).edge_bottom,
                    dy + h - reserved
                );
                assert!(scr.r.bottom - (818. * scr.scale).floor() as i32 >= dy);
                assert!(scr.width() >= 1419.9);
                for mode in [Mode::Bar, Mode::Home, Mode::All, Mode::Day, Mode::Search] {
                    let layout = scr.layout(mode).with_pins(17);
                    for a in [
                        layout.date,
                        layout.main,
                        layout.apps,
                        layout.cpu,
                        layout.status,
                        layout.desk,
                    ] {
                        assert!(a.x >= 0. && a.y >= 0.);
                        assert!(a.x + a.w <= scr.width() && a.y + a.h <= 818.);
                    }
                }
            }
        }
    }
}
