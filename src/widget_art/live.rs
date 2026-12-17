//! Desktop controls read the same snapshots as the dock. Keep image decoding,
//! storage queries, audio enumeration and device discovery off the paint path.
use crate::{audio::Channel, model::State, paint::*, panel, radios::Switch, ui};

const ICE: u32 = 0xffafdbff;
const PALE: u32 = 0xffc7d9ee;
const AZURE: u32 = 0xff88bcff;
const MINT: u32 = 0xff95eacf;
const PEACH: u32 = 0xffffbb92;
const INK: u32 = 0xff162337;

pub(super) fn draw(c: &Canvas, s: &State, id: usize) {
    match id {
        12 => player(c, s),
        13 => slider(c, s, Channel::Output),
        14 => slider(c, s, Channel::Brightness),
        15 => mixer(c, s),
        16 => battery(c, s),
        17 => cpu(c, s),
        18 => memory(c, s),
        19 => storage(c, s.widgets.disk),
        20 => wifi(c, s),
        21 => bluetooth(c, s),
        22 => workspace(c, s),
        23 => phone(c, s),
        _ => {}
    }
}

fn tint(c: &Canvas, hue: u32) {
    c.reflection(
        b(1., 1., c.w - 2., c.h - 2.),
        25.,
        (c.w * 0.1, -8.),
        (c.w * 0.9, c.h * 1.15),
        (hue & 0xffffff) | 0x24000000,
    );
}
fn disc(x: f32, y: f32, r: f32) -> Box2 {
    b(x - r, y - r, r * 2., r * 2.)
}
fn title(c: &Canvas, label: &str) {
    c.bold(label, b(21., 14., 158., 31.), 19, WHITE);
}
fn bar(c: &Canvas, rect: Box2, p: f32, col: u32) {
    let h = rect.h;
    c.fill(rect, h * 0.5, 0x2ce0edff);
    let width = rect.w * p.clamp(0., 1.);
    if width > 0. {
        c.fill(b(rect.x, rect.y, width, h), width.min(h) * 0.5, col);
    }
}
fn duration(n: i64) -> String {
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{}:{:02}", n / 60, n % 60)
    }
}

fn player(c: &Canvas, s: &State) {
    let song = &s.song;
    if song.title.is_empty() {
        tint(c, AZURE);
        c.fill(disc(51., 74., 28.), 28., 0x21a6d5ff);
        c.sym("\u{e8d6}", disc(51., 74., 28.), 24, ICE);
        c.bold("Nothing playing", b(94., 42., 199., 33.), 19, WHITE);
        c.text("Play music or a video", b(94., 78., 199., 24.), 14, DIM);
        return;
    }
    let r = b(0., 0., c.w, c.h);
    if song.backdrop.w > 0 {
        c.cover_image(&song.backdrop, r, 26.);
    } else {
        tint(c, ICE);
    }
    c.gradient(r, 26., &[(0., 0x07131b29), (1., 0x710a101f)]);
    let x = if song.art.w > 0 {
        c.rounded_image(&song.art, b(18., 14., 48., 48.), 9.);
        c.border(b(18.4, 14.4, 47.2, 47.2), 8.6, 0x31ffffff, 0.8);
        78.
    } else {
        18.
    };
    let caption = if !song.artist.is_empty() {
        &song.artist
    } else if song.playing {
        "Now playing"
    } else {
        "Paused"
    };
    c.bold(&song.title, b(x, 13., 292. - x, 27.), 18, WHITE);
    c.text(caption, b(x, 39., 292. - x, 22.), 14, 0xffe4e8f4);
    if song.len > 0 {
        let pos = song.pos.clamp(0, song.len);
        let ratio = pos as f32 / song.len as f32;
        bar(c, b(18., 73., 274., 5.), ratio, ICE);
        c.fill(disc(18. + ratio * 274., 75.5, 4.), 4., WHITE);
        c.text(&duration(pos), b(18., 81., 109., 19.), 11, 0xffeff4ff);
        c.right(&duration(song.len), b(183., 81., 109., 19.), 11, 0xffeff4ff);
    } else {
        c.line(18., 75., 292., 75., 0x31ffffff, 1.);
        c.text(
            if song.playing { "Playing" } else { "Paused" },
            b(18., 81., 274., 19.),
            12,
            PALE,
        );
    }
    for (i, glyph) in [
        "\u{e892}",
        if song.playing { "\u{e769}" } else { "\u{e768}" },
        "\u{e893}",
    ]
    .iter()
    .enumerate()
    {
        let x = 98. + i as f32 * 57.;
        c.sym(
            glyph,
            disc(x, 123., 20.),
            if i == 1 { 22 } else { 17 },
            WHITE,
        );
    }
}

fn slider(c: &Canvas, s: &State, ch: Channel) {
    let q = &s.quick;
    let brightness = ch == Channel::Brightness;
    let muted = !brightness && q.sound.output.as_ref().is_some_and(|l| l.muted);
    let Some(level) = q.level(ch) else {
        title(c, if brightness { "Brightness" } else { "Volume" });
        let loading = if brightness {
            !q.light_ready
        } else {
            !q.sound_ready
        };
        c.text(
            if loading {
                "Checking device…"
            } else if brightness {
                "Brightness unavailable"
            } else {
                "No audio output available"
            },
            b(22., 73., 267., 34.),
            16,
            DIM,
        );
        return;
    };
    let ratio = f32::from(level.min(100)) / 100.;
    if brightness {
        super::arc(c, (155., 118.), 98., 0.75, 0.5, 11., 0x334d6685);
        super::arc(c, (155., 118.), 98., 0.75, 0.5 * ratio, 11., ICE);
        for i in 1..48 {
            let (y, x) = (std::f32::consts::PI * i as f32 / 48.).sin_cos();
            let len = if i % 4 == 0 { 3.8 } else { 2.2 };
            let col = if i as f32 <= ratio * 48. {
                0x74ffffff
            } else {
                0x44cde4ff
            };
            c.line(
                155. - (98. - len) * x,
                118. - (98. - len) * y,
                155. - (98. + len) * x,
                118. - (98. + len) * y,
                col,
                1.1,
            );
        }
        c.sym("\u{e706}", b(134., 43., 42., 30.), 24, 0xffffdf95);
        c.mid(&format!("{level}%"), b(85., 73., 140., 43.), 35, WHITE);
        c.mid("Brightness", b(88., 114., 134., 23.), 14, PALE);
        return;
    }
    let accent = if muted { PEACH } else { ICE };
    c.sym(panel::sound_icon(q), b(19., 13., 29., 32.), 20, accent);
    c.bold("Volume", b(56., 13., 135., 32.), 19, WHITE);
    if muted {
        c.right("Muted", b(198., 13., 90., 32.), 14, PEACH);
    }
    c.bold(&format!("{level}%"), b(19., 44., 209., 53.), 42, WHITE);
    // Keep the slider thumb fully visible even at the two extreme levels.
    let x = 22. + ratio * 266.;
    let track = b(11., 105., 288., 22.);
    c.fill(track, 11., 0x74081324);
    c.fill(b(11., 105., x, 22.), 11., accent);
    c.fill(disc(x, 117., 12.), 12., 0x43202e40);
    c.fill(disc(x, 116., 11.), 11., WHITE);
}

fn mixer(c: &Canvas, s: &State) {
    title(c, "Mixer");
    let apps = &s.quick.sound.apps;
    if apps.is_empty() {
        c.sym("\u{e9e9}", b(22., 72., 266., 44.), 30, ICE);
        c.mid(
            if s.quick.mixer_ready {
                "No active audio sessions"
            } else {
                "Checking apps…"
            },
            b(22., 119., 266., 28.),
            15,
            DIM,
        );
        return;
    }
    if apps.len() > 3 {
        c.right(
            &format!("+{} more", apps.len() - 3),
            b(178., 15., 109., 28.),
            13,
            ICE,
        );
    }
    for (i, line) in apps.iter().take(3).enumerate() {
        let x = 63. + i as f32 * 92.;
        let y = 153. - 93. * f32::from(line.level.min(100)) / 100.;
        let col = if line.muted { FAINT } else { ICE };
        c.fill(b(x - 4.5, 55.5, 9., 102.), 4.5, 0x2ed1e7ff);
        c.fill(b(x - 4.5, y - 4.5, 9., 162. - y), 4.5, col);
        c.fill(disc(x, y + 1., 9.), 9., 0x4f0a1831);
        c.fill(disc(x, y, 8.), 8., WHITE);
        if line.muted {
            c.sym("\u{e74f}", disc(x, y, 8.), 10, INK);
        }
        c.mid(
            &line.name,
            b(x - 43., 166., 86., 25.),
            14,
            if line.muted { DIM } else { WHITE },
        );
    }
}

fn battery(c: &Canvas, s: &State) {
    let (level, ac) = (s.stats.battery, s.stats.ac);
    if level > 100 {
        c.sym("\u{e7f8}", b(15., 25., 142., 58.), 34, ICE);
        c.mid("Power", b(10., 86., 152., 27.), 19, WHITE);
        c.mid(
            if ac {
                "Plugged in"
            } else {
                "Level unavailable"
            },
            b(8., 116., 156., 24.),
            13,
            DIM,
        );
        return;
    }
    let accent = if ac {
        MINT
    } else if level <= 20 {
        PEACH
    } else {
        ICE
    };
    c.reflection(
        b(0., 0., c.w, c.h),
        26.,
        (84., 44.),
        (110., 84.),
        (accent & 0xffffff) | 0x3b000000,
    );
    c.fill(b(136., 36., 5., 17.), 2.5, accent);
    let face = b(33., 21., 99., 47.);
    c.gradient(face, 12., &[(0., 0xff172e40), (1., 0xff0c2231)]);
    c.border(face, 12., accent, 2.4);
    // Five independent cells preserve the meter at both 0 and 100 percent.
    for cell in 0..5 {
        let x = 38.5 + cell as f32 * 18.;
        let fill = (f32::from(level) - cell as f32 * 20.).clamp(0., 20.) * 0.8;
        c.fill(b(x, 26.5, 16., 36.), 4., 0x2ed6ebff);
        if fill > 0. {
            c.gradient(
                b(x, 26.5, fill, 36.),
                4f32.min(fill * 0.5),
                &[(0., accent), (1., accent & 0xffffff | 0xc8000000)],
            );
        }
    }
    if ac {
        c.fill(disc(82.5, 44.5, 12.), 12., 0xff102d39);
        for (x, y, u, v) in [
            (84., 37., 78.5, 45.),
            (78.5, 45., 86.5, 44.),
            (86.5, 44., 81., 52.),
        ] {
            c.line(x, y, u, v, MINT, 2.6);
            c.fill(disc(x, y, 1.3), 1.3, MINT);
            c.fill(disc(u, v, 1.3), 1.3, MINT);
        }
    }
    c.mid(&format!("{level}%"), b(8., 74., 156., 53.), 39, WHITE);
    let caption = if ac && level == 100 {
        "Fully charged"
    } else if ac {
        "Plugged in"
    } else if level <= 20 {
        "Low battery"
    } else {
        "On battery"
    };
    c.mid(caption, b(9., 126., 154., 27.), 15, accent);
}

fn cpu(c: &Canvas, s: &State) {
    c.bold("CPU", b(21., 11., 107., 29.), 18, PALE);
    let n = s.stats.samples.min(26);
    if n == 0 {
        c.text("Collecting samples…", b(22., 72., 266., 31.), 15, DIM);
        return;
    }
    let readings = &s.stats.history[26 - n..];
    let peak = readings.iter().max().copied().unwrap_or_default();
    c.right(
        &format!("{}%", s.stats.cpu),
        b(184., 8., 104., 36.),
        23,
        WHITE,
    );
    for row in 0..=4 {
        let y = 48. + row as f32 * 17.;
        c.line(22., y, 288., y, 0x26e6f0ff, 0.8);
    }
    // Monotone interpolation passes through every sample without inventing peaks.
    let mut path = [(0., 0.); 151];
    for (i, pair) in readings.windows(2).enumerate() {
        for j in 0..6 {
            let t = j as f32 / 6.;
            let y = pair[0] as f32 + (pair[1] as f32 - pair[0] as f32) * t * t * (3. - 2. * t);
            path[i * 6 + j] = (
                22. + 264. * (i as f32 + t) / (n - 1) as f32,
                116. - 0.68 * y,
            );
        }
    }
    let last = (n - 1) * 6;
    path[last] = (286., 116. - 0.68 * readings[n - 1] as f32);
    c.sparkline(&path[..=last], 116., ICE, 2.2, true);
    c.text(&format!("Peak {peak}%"), b(21., 121., 199., 21.), 12, DIM);
}

fn memory(c: &Canvas, s: &State) {
    c.mid("Memory", b(11., 7., 150., 24.), 15, PALE);
    if s.stats.total <= 0. {
        c.mid("Unavailable", b(11., 71., 150., 34.), 15, DIM);
        return;
    }
    let percent = s.stats.mem.min(100);
    c.border(disc(86., 82., 41.), 41., 0x39aad7ff, 9.);
    super::arc(c, (86., 82.), 41., 0., percent as f32 / 100., 9., ICE);
    for i in 0..12 {
        let (x, y) = (std::f32::consts::TAU * i as f32 / 12.).sin_cos();
        c.line(
            86. + x * 34.,
            82. - y * 34.,
            86. + x * 48.,
            82. - y * 48.,
            0xff193049,
            2.4,
        );
    }
    c.mid(&format!("{percent}%"), b(47., 61., 78., 42.), 22, WHITE);
    c.mid(
        &format!("{:.1} / {:.1} GiB", s.stats.used, s.stats.total),
        b(9., 132., 154., 24.),
        13,
        PALE,
    );
}

fn capacity(bytes: u64) -> String {
    let gib = bytes as f64 / 1_073_741_824.;
    if gib >= 1024. {
        format!("{:.2} TiB", gib / 1024.)
    } else if gib < 1. {
        format!("{:.0} MiB", gib * 1024.)
    } else {
        format!("{gib:.1} GiB")
    }
}
fn storage(c: &Canvas, disk: Option<(u64, u64)>) {
    c.sym("\u{eda2}", b(18., 11., 25., 29.), 17, ICE);
    c.bold("Storage", b(48., 11., 120., 29.), 17, PALE);
    let Some((free, total)) = disk.filter(|(a, b)| *b > 0 && a <= b) else {
        c.text("Space unavailable", b(22., 69., 266., 36.), 16, DIM);
        return;
    };
    let used = 1. - free as f64 / total as f64;
    let col = if used >= 0.9 { PEACH } else { ICE };
    c.right(
        &format!("{:.0}% used", used * 100.),
        b(180., 11., 108., 29.),
        14,
        col,
    );
    c.text(&capacity(free), b(19., 41., 270., 45.), 36, WHITE);
    c.text(
        &format!("Free of {}", capacity(total)),
        b(22., 85., 266., 24.),
        15,
        PALE,
    );
    bar(c, b(22., 121., 266., 10.), used as f32, col);
    for i in 1..4 {
        let x = 22. + i as f32 * 66.5;
        c.line(x, 121., x, 131., 0xff1b354a, 1.4);
    }
}

fn wifi(c: &Canvas, s: &State) {
    let radio = &s.quick.wireless;
    let connected =
        !radio.connected.is_empty() && !matches!(radio.wifi, Switch::Off | Switch::Locked);
    c.border(disc(65., 77., 62.), 62., 0x16a8ddff, 1.);
    super::arc(c, (65., 77.), 76., 0.064, 0.372, 1., 0x17bcdfff);
    let bars = if connected {
        radio.bars.unwrap_or(5)
    } else {
        0
    };
    for (radius, threshold) in [(22., 1), (37., 2), (52., 4)] {
        let col = if bars >= threshold { ICE } else { 0x43c5e4ff };
        super::arc(c, (65., 103.), radius, -0.125, 0.25, 5., col);
    }
    c.fill(
        disc(65., 103., 5.5),
        5.5,
        if connected { ICE } else { FAINT },
    );
    let (name, status, color) = if connected {
        if radio.internet {
            (radio.connected.as_str(), "Connected", MINT)
        } else {
            (radio.connected.as_str(), "No internet", PEACH)
        }
    } else if radio.wifi == Switch::On {
        ("Not connected", "View networks", ICE)
    } else {
        (radio.wifi.text(), "Wi-Fi settings", DIM)
    };
    c.text("Wi-Fi", b(151., 27., 141., 27.), 16, ICE);
    c.bold(
        name,
        b(150., 55., 144., 34.),
        if name.chars().count() > 10 { 17 } else { 20 },
        WHITE,
    );
    c.fill(disc(155., 107., 3.6), 3.6, color);
    c.text(status, b(167., 92., 129., 30.), 14, PALE);
}

fn device_glyph(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("mouse") {
        "\u{e962}"
    } else if n.contains("keyboard") {
        "\u{e765}"
    } else if ["headphone", "headset", "pods", "buds", "earphone"]
        .iter()
        .any(|word| n.contains(*word))
    {
        "\u{e7f6}"
    } else if n.contains("speaker") {
        "\u{e767}"
    } else if n.contains("phone") {
        "\u{e8ea}"
    } else {
        "\u{e702}"
    }
}

fn bluetooth(c: &Canvas, s: &State) {
    title(c, "Bluetooth");
    let radio = &s.quick.wireless;
    let on = radio.bluetooth == Switch::On;
    let devices = radio.devices.as_deref().filter(|_| on).unwrap_or_default();
    if radio.bluetooth.available() {
        c.fill(
            b(244., 19., 43., 23.),
            11.5,
            if on { 0xff6c96be } else { 0x35cedaf1 },
        );
        c.fill(
            disc(if on { 275.5 } else { 255.5 }, 30.5, 9.),
            9.,
            if on { ICE } else { DIM },
        );
    } else {
        c.right(radio.bluetooth.text(), b(164., 16., 123., 29.), 13, DIM);
    }
    if devices.len() > 2 {
        c.right(
            &format!("+{} more", devices.len() - 2),
            b(160., 16., 74., 29.),
            13,
            PALE,
        );
    }
    if devices.is_empty() {
        let caption = if !on {
            "Bluetooth settings"
        } else if !s.quick.devices_ready {
            "Checking devices…"
        } else if radio.devices.is_none() {
            "View devices in Windows"
        } else {
            "No devices connected"
        };
        c.sym("\u{e702}", b(19., 76., 30., 36.), 22, AZURE);
        c.text(caption, b(61., 76., 231., 36.), 15, PALE);
    } else {
        for (i, name) in devices.iter().take(2).enumerate() {
            let y = if devices.len() == 1 {
                77.
            } else {
                56. + 40. * i as f32
            };
            c.sym(device_glyph(name), b(19., y, 30., 35.), 19, ICE);
            c.text(name, b(60., y, 204., 35.), 16, WHITE);
            c.fill(disc(280., y + 17.5, 3.5), 3.5, MINT);
        }
    }
}

fn workspace(c: &Canvas, s: &State) {
    title(c, "Workspace");
    let n = s.wins.len();
    let groups = s.groups.iter().filter(|g| !g.wins.is_empty());
    let apps = groups.clone().count();
    if apps == 0 {
        c.sym("\u{e737}", b(18., 62., 274., 40.), 29, ICE);
        c.mid(
            if n == 0 {
                "No open windows"
            } else {
                "View open windows"
            },
            b(18., 106., 274., 27.),
            15,
            DIM,
        );
        return;
    }
    c.text(
        &format!("{n} window{}", if n == 1 { "" } else { "s" }),
        b(22., 43., 150., 23.),
        14,
        DIM,
    );
    if apps > 3 {
        c.right(
            &format!("+{} more", apps - 3),
            b(170., 43., 118., 23.),
            14,
            ICE,
        );
    }
    // Illustrate the actual running apps without capturing private windows.
    for (i, group) in groups.take(3).enumerate() {
        let x = 20. + i as f32 * 93.;
        let item = group.item(s);
        let frame = b(x, 75., 84., 56.);
        c.gradient(
            frame,
            7.,
            &[
                (0., [0xff3c5977, 0xff5c607d, 0xff395e69][i]),
                (1., 0xff172436),
            ],
        );
        c.border(frame, 7., 0x39deeaff, 0.85);
        c.line(x, 87., x + 84., 87., 0x3bcfeaff, 0.7);
        for dot in 0..3 {
            c.fill(disc(x + 8. + dot as f32 * 6., 81., 1.7), 1.7, 0x99deefff);
        }
        ui::icon(c, item, b(x + 28., 95., 28., 28.));
        if group.wins.len() > 1 {
            c.fill(disc(x + 74., 118., 8.), 8., ICE);
            let count = if group.wins.len() > 99 {
                "99+".into()
            } else {
                group.wins.len().to_string()
            };
            c.mid(&count, disc(x + 74., 118., 8.), 9, INK);
        }
        c.mid(&item.name, b(x - 2., 134., 88., 22.), 12, PALE);
    }
}

fn phone(c: &Canvas, s: &State) {
    let phone = &s.quick.phone;
    let status = phone.widget_status();
    let accent = match status {
        "Connected" | "Sending" | "Receiving" => MINT,
        "Offline" => PEACH,
        _ => ICE,
    };
    tint(c, accent);
    c.sym("\u{e8ea}", b(14., 15., 27., 30.), 21, ICE);
    c.bold("Phone", b(47., 15., 105., 30.), 18, WHITE);
    c.fill(disc(25., 64., 3.5), 3.5, accent);
    c.text(status, b(38., 50., 122., 28.), 15, PALE);
    if let Some((done, size)) = phone.widget_transfer().filter(|(_, size)| *size > 0) {
        let ratio = done.min(size) as f64 / size as f64;
        c.bold(
            &format!("{:.0}%", ratio * 100.),
            b(19., 85., 132., 36.),
            25,
            WHITE,
        );
        bar(c, b(21., 132., 130., 7.), ratio as f32, accent);
    } else {
        // Pairing and transfer actions remain inside the phone panel.
        c.border(b(25., 105., 50., 31.), 5., ICE, 1.8);
        c.line(20., 141., 80., 141., ICE, 2.5);
        c.border(b(124., 96., 23., 44.), 5., ICE, 1.8);
        c.line(132., 135., 139., 135., ICE, 1.5);
        for i in 0..3 {
            c.fill(disc(88. + i as f32 * 12., 119., 2.), 2., accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bluetooth_icons_fall_back_for_unclassified_names() {
        assert_eq!(device_glyph("Studio HEADPHONES"), "\u{e7f6}");
        assert_eq!(device_glyph("Travel mouse"), "\u{e962}");
        assert_eq!(device_glyph("Mystery model"), "\u{e702}");
    }
    #[test]
    fn widget_labels_use_clock_and_binary_size_units() {
        assert_eq!(duration(59), "0:59");
        assert_eq!(duration(3600), "1:00:00");
        assert_eq!(capacity(0), "0 MiB");
        assert_eq!(capacity(1 << 30), "1.0 GiB");
        assert_eq!(capacity(1 << 40), "1.00 TiB");
    }
}
