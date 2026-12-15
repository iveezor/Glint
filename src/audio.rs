//! Core Audio endpoints and application playback sessions. All COM objects
//! stay on the audio worker. The microphone is never opened for recording.
use std::{path::Path, ptr::null};
use windows::{
    core::*,
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, E_FAIL, S_OK},
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::{Com::*, Threading::*},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Output,
    Mic,
    App(usize),
    Brightness,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Level(u8),
    Mute(bool),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub id: String,
    pub name: String,
    pub level: u8,
    pub muted: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sound {
    pub output: Option<Line>,
    pub mic: Option<Line>,
    pub apps: Vec<Line>,
}
impl Sound {
    pub fn line(&self, channel: Channel) -> Option<&Line> {
        match channel {
            Channel::Mic => self.mic.as_ref(),
            Channel::Output => self.output.as_ref(),
            Channel::App(i) => self.apps.get(i),
            Channel::Brightness => None,
        }
    }
    pub fn edit(&mut self, channel: Channel, edit: Edit) -> Option<String> {
        let line = match channel {
            Channel::Mic => self.mic.as_mut(),
            Channel::Output => self.output.as_mut(),
            Channel::App(i) => self.apps.get_mut(i),
            Channel::Brightness => None,
        }?;
        match edit {
            Edit::Level(level) => line.level = level.min(100),
            Edit::Mute(mute) => line.muted = mute,
        }
        Some(line.id.clone())
    }
}

fn percent(f: f32) -> u8 {
    (f.clamp(0., 1.) * 100.).round() as u8
}
unsafe fn string(p: PWSTR) -> Result<String> {
    if p.is_null() {
        return Err(E_FAIL.into());
    }
    let text = p.to_string().map_err(|_| Error::from(E_FAIL));
    CoTaskMemFree(Some(p.0.cast()));
    text
}
unsafe fn device(flow: EDataFlow) -> Result<IMMDevice> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    devices.GetDefaultAudioEndpoint(flow, eMultimedia)
}
unsafe fn endpoint(flow: EDataFlow) -> Result<Line> {
    let dev = device(flow)?;
    let volume: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None)?;
    let name = dev
        .OpenPropertyStore(STGM_READ)
        .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
        .and_then(|v| BSTR::try_from(&v))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| {
            if flow == eRender {
                "Speakers"
            } else {
                "Microphone"
            }
            .into()
        });
    Ok(Line {
        id: string(dev.GetId()?)?,
        name,
        level: percent(volume.GetMasterVolumeLevelScalar()?),
        muted: volume.GetMute()?.as_bool(),
    })
}
unsafe fn app_name(ctrl: &IAudioSessionControl2) -> String {
    if ctrl.IsSystemSoundsSession() == S_OK {
        return "System sounds".into();
    }
    if let Ok(name) = ctrl.GetDisplayName().and_then(|p| string(p)) {
        if !name.is_empty() && !name.starts_with('@') {
            return name;
        }
    }
    let pid = ctrl.GetProcessId().unwrap_or(0);
    if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n)
            .is_ok();
        let _ = CloseHandle(h);
        if ok {
            let path = String::from_utf16_lossy(&buf[..n as usize]);
            if let Some(name) = Path::new(&path).file_stem().and_then(|s| s.to_str()) {
                let mut it = name.chars();
                if let Some(first) = it.next() {
                    return format!("{}{}", first.to_uppercase(), it.as_str());
                }
            }
        }
    }
    format!("Application {pid}")
}
unsafe fn sessions() -> Result<Vec<(String, IAudioSessionControl2, ISimpleAudioVolume)>> {
    let manager: IAudioSessionManager2 = device(eRender)?.Activate(CLSCTX_ALL, None)?;
    let list = manager.GetSessionEnumerator()?;
    let mut out = Vec::new();
    for i in 0..list.GetCount()? {
        let Ok(s) = list.GetSession(i) else { continue };
        if s.GetState().ok() == Some(AudioSessionStateExpired) {
            continue;
        }
        if let (Ok(ctrl), Ok(v)) = (
            s.cast::<IAudioSessionControl2>(),
            s.cast::<ISimpleAudioVolume>(),
        ) {
            if let Ok(id) = ctrl.GetSessionInstanceIdentifier().and_then(|p| string(p)) {
                out.push((id, ctrl, v));
            }
        }
    }
    Ok(out)
}
pub fn read(full: bool, mixer: bool) -> Sound {
    unsafe {
        let mut s = Sound {
            output: endpoint(eRender).ok(),
            mic: if full { endpoint(eCapture).ok() } else { None },
            apps: vec![],
        };
        if mixer {
            for (id, ctrl, v) in sessions().unwrap_or_default() {
                if let (Ok(level), Ok(mute)) = (v.GetMasterVolume(), v.GetMute()) {
                    s.apps.push(Line {
                        id,
                        name: app_name(&ctrl),
                        level: percent(level),
                        muted: mute.as_bool(),
                    });
                }
            }
            s.apps
                .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            for group in s.apps.chunk_by_mut(|a, b| a.name == b.name) {
                if group.len() > 1 {
                    for (index, line) in group.iter_mut().enumerate() {
                        line.name.push_str(&format!(" · {}", index + 1));
                    }
                }
            }
        }
        s
    }
}
// Never apply a delayed drag to a new default device or to the session
// that happens to have taken a closed application's position in the list.
pub fn apply(channel: Channel, id: &str, edit: Edit) -> Result<()> {
    unsafe {
        if matches!(channel, Channel::App(_)) {
            let (_, _, v) = sessions()?
                .into_iter()
                .find(|(key, _, _)| key == id)
                .ok_or(E_FAIL)?;
            return match edit {
                Edit::Level(n) => v.SetMasterVolume(n.min(100) as f32 / 100., null()),
                Edit::Mute(m) => v.SetMute(m, null()),
            };
        }
        let flow = match channel {
            Channel::Output => eRender,
            Channel::Mic => eCapture,
            _ => return Err(E_FAIL.into()),
        };
        let d = device(flow)?;
        if string(d.GetId()?)? != id {
            return Err(E_FAIL.into());
        }
        let v: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None)?;
        match edit {
            Edit::Level(n) => v.SetMasterVolumeLevelScalar(n.min(100) as f32 / 100., null()),
            Edit::Mute(m) => v.SetMute(m, null()),
        }
    }
}
