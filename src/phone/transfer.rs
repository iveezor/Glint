use super::{
    clipboard::{self, Command},
    files::{Incoming, Offer, MAX_FILES},
    wire::{Peer, CHUNK, JSON_LIMIT, WINDOW},
    Progress, Snapshot,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Packet {
    Put { id: u32, name: String, size: u64 },
    Get { id: u32, offset: u64 },
    Ack { id: u32, offset: u64 },
    Cancel { id: u32 },
    Clip { text: String },
    Revoke,
    Ping,
    Bye,
}

pub struct Transfer {
    pub state: Snapshot,
    dir: PathBuf,
    files: Vec<Offer>,
    next_id: u32,
    incoming: Option<Incoming>,
    receipts: VecDeque<(u32, String)>,
    stopped_uploads: VecDeque<u32>,
    // Sent and acknowledged positions are distinct. A slow browser can
    // never cause Glint to buffer a whole download.
    sent: u64,
    credit: bool,
    sample: (Instant, u64),
    pub last_activity: Instant,
}
impl Transfer {
    pub fn new(dir: PathBuf, state: Snapshot) -> Self {
        Self {
            dir,
            state,
            files: vec![],
            next_id: 1,
            incoming: None,
            receipts: VecDeque::new(),
            stopped_uploads: VecDeque::new(),
            sent: 0,
            credit: false,
            sample: (Instant::now(), 0),
            last_activity: Instant::now(),
        }
    }
    pub fn files(&mut self, paths: Result<Vec<PathBuf>, &'static str>) {
        self.last_activity = Instant::now();
        let paths = match paths {
            Err(e) => {
                self.state.message = e.into();
                return;
            }
            Ok(p) => p,
        };
        if paths.is_empty() {
            return;
        }
        if self.files.len() + paths.len() > MAX_FILES {
            self.state.message = "Up to 32 files can be shared at once.".into();
            return;
        }
        let mut failed = 0;
        for path in paths {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            if let Ok(file) = Offer::open(id, &path) {
                self.state.offers.push((id, file.name.clone(), file.size));
                self.files.push(file);
            } else {
                failed += 1;
            }
        }
        self.state.message = if failed == 0 {
            "Tap a file on your phone to save it.".into()
        } else {
            format!("Couldn't read {failed} selected file(s).")
        };
    }
    pub fn list(&self, peer: &mut Peer) -> io::Result<()> {
        peer.json(json!({"op":"list","files":self.state.offers}))
    }
    pub fn pause(&mut self) {
        self.revoke_text();
        self.credit = false;
        self.state.online = false;
        if let Some(p) = self.state.progress.as_mut() {
            p.rate = 0;
        }
    }
    pub fn connected(&mut self, peer: &mut Peer) -> io::Result<()> {
        self.revoke_text();
        self.state.connection = clipboard::next_id();
        self.state.online = true;
        self.credit = false;
        peer.json(
            json!({"op":"ready","active":self.state.progress.as_ref().map(|p|p.id),
            "chunk":CHUNK,"window":WINDOW}),
        )?;
        self.list(peer)
    }
    pub fn revoke_text(&mut self) {
        if self.state.text_enabled {
            self.state.message = "Clipboard sharing off.".into();
        }
        self.state.text_enabled = false;
        if let Some(offer) = self.state.text_offer.take() {
            offer.withdraw();
        }
    }
    pub fn text_command(&mut self, peer: &mut Peer, cmd: Command) -> io::Result<()> {
        match cmd {
            Command::Enable => {
                self.state.text_enabled = true;
                self.state.message = "Paste text on your phone or send from Phone Bridge.".into();
                peer.json(json!({"op":"bridge","enabled":true}))?;
            }
            Command::Revoke => {
                self.revoke_text();
                peer.json(json!({"op":"bridge","enabled":false}))?;
            }
            Command::Send(text) if self.state.text_enabled => {
                peer.json(json!({"op":"clip","text":text}))?;
                self.state.message = "Text sent. Copy it on your phone within 60 seconds.".into();
            }
            Command::Dismiss(id) if self.state.text_offer.as_ref().is_some_and(|o| o.id == id) => {
                self.state.text_offer.take().unwrap().withdraw();
                self.state.message.clear();
                peer.json(json!({"op":"clipstatus","message":"Text offer closed."}))?;
            }
            _ => return Ok(()),
        }
        self.last_activity = Instant::now();
        Ok(())
    }
    fn accept_offer(&mut self, text: String) -> &'static str {
        if !self.state.text_enabled {
            return "Enable text in Phone Bridge on your PC first.";
        }
        if self.state.text_offer.is_some() {
            return "Review the previous offer on your PC first.";
        }
        match clipboard::Offer::new(text) {
            Err(e) => e,
            Ok(offer) => {
                self.state.text_offer = Some(offer);
                self.last_activity = Instant::now();
                self.state.message = "Review incoming text in Phone Bridge.".into();
                "Approve in Phone Bridge on your PC within 60 seconds."
            }
        }
    }
    fn contains(&self, id: u32) -> bool {
        self.state.progress.as_ref().is_some_and(|p| p.id == id)
    }
    fn begin(&mut self, id: u32, name: String, size: u64, done: u64, receiving: bool) {
        self.last_activity = Instant::now();
        self.sample = (self.last_activity, done);
        self.state.message.clear();
        self.state.progress = Some(Progress {
            id,
            name,
            size,
            done,
            rate: 0,
            receiving,
        });
    }
    fn advance(&mut self, done: u64) {
        self.last_activity = Instant::now();
        if let Some(p) = self.state.progress.as_mut() {
            p.done = done;
            let elapsed = self.last_activity.duration_since(self.sample.0);
            if elapsed >= Duration::from_millis(250) {
                let rate =
                    (done.saturating_sub(self.sample.1) as f64 / elapsed.as_secs_f64()) as u64;
                p.rate = if p.rate == 0 {
                    rate
                } else {
                    (2 * p.rate + rate) / 3
                };
                self.sample = (self.last_activity, done);
            }
        }
    }
    fn stop_upload(&mut self, id: u32) {
        if !self.stopped_uploads.contains(&id) {
            self.stopped_uploads.push_back(id);
            if self.stopped_uploads.len() > 48 {
                self.stopped_uploads.pop_front();
            }
        }
    }
    pub fn cancel(&mut self, id: u32) -> bool {
        if !self.contains(id) {
            return false;
        }
        if self.incoming.take().is_some() {
            // An approval can outlive a network hiccup. Never resurrect a
            // file the user cancelled on the PC while the phone was offline.
            self.stop_upload(id);
        }
        self.credit = false;
        self.state.progress = None;
        self.state.message = "Transfer cancelled.".into();
        true
    }
    pub fn remove(&mut self, id: u32) -> bool {
        let active = self.incoming.is_none() && self.cancel(id);
        self.files.retain(|f| f.id != id);
        self.state.offers.retain(|(i, _, _)| *i != id);
        active
    }
    fn failed(&mut self, peer: &mut Peer, id: u32, reason: &str) -> io::Result<()> {
        self.cancel(id);
        self.state.message = reason.into();
        peer.json(json!({"op":"error","id":id,"message":reason}))
    }
    fn upload(&mut self, peer: &mut Peer, id: u32, name: String, size: u64) -> io::Result<()> {
        if self.stopped_uploads.contains(&id) {
            return peer.json(cancelled(id));
        }
        if let Some((_, saved)) = self.receipts.iter().find(|(n, _)| *n == id) {
            return peer.json(json!({"op":"saved","id":id,"name":saved}));
        }
        if let Some(p) = &self.state.progress {
            if p.id != id || !p.receiving || p.size != size {
                return peer.json(
                    json!({"op":"error","id":id,"message":"Finish the other transfer first."}),
                );
            }
        }
        if self.incoming.is_none() {
            self.incoming = match Incoming::start(&self.dir, id, &name, size) {
                Ok(file) => Some(file),
                Err(e) => return self.failed(peer, id, e),
            };
        }
        let Some(file) = &self.incoming else {
            return Ok(());
        };
        let done = file.written;
        self.begin(id, file.name.clone(), size, done, true);
        if done == size {
            return self.finish_upload(peer);
        }
        peer.json(json!({"op":"put","id":id,"offset":done}))
    }
    fn finish_upload(&mut self, peer: &mut Peer) -> io::Result<()> {
        let Some(file) = self.incoming.take() else {
            return Ok(());
        };
        let id = file.id;
        match file.commit() {
            Err(e) => {
                self.stop_upload(id);
                self.failed(peer, id, e)
            }
            Ok(name) => {
                self.state.progress = None;
                self.state.received += 1;
                self.state.message = format!("Saved {} to Downloads", name);
                self.receipts.push_back((id, name.clone()));
                if self.receipts.len() > 48 {
                    self.receipts.pop_front();
                }
                peer.json(json!({"op":"saved","id":id,"name":name}))
            }
        }
    }
    fn chunk(&mut self, peer: &mut Peer, id: u32, data: &[u8]) -> io::Result<()> {
        // Drained chunks of a cancelled transfer are harmless.
        let Some(file) = self.incoming.as_mut().filter(|file| file.id == id) else {
            return Ok(());
        };
        if let Err(e) = file.push(data) {
            return self.failed(peer, id, e);
        }
        let done = file.written;
        let complete = done == file.size;
        self.advance(done);
        if complete {
            return self.finish_upload(peer);
        }
        peer.json(json!({"op":"ack","id":id,"offset":done}))
    }
    fn download(&mut self, peer: &mut Peer, id: u32, offset: u64) -> io::Result<()> {
        if self.state.progress.is_some() && (!self.contains(id) || self.incoming.is_some()) {
            return peer
                .json(json!({"op":"error","id":id,"message":"Finish the other transfer first."}));
        }
        let resume = if self.contains(id) { self.sent } else { 0 };
        let Some(f) = self.files.iter_mut().find(|f| f.id == id) else {
            return self.failed(peer, id, "This file is no longer shared.");
        };
        if offset > f.size || offset > resume || f.file.seek(SeekFrom::Start(offset)).is_err() {
            return self.failed(peer, id, "Couldn't resume this file. Try again.");
        }
        let size = f.size;
        let name = f.name.clone();
        self.begin(id, name.clone(), size, offset, false);
        self.credit = true;
        self.sent = offset;
        peer.json(json!({"op":"get","id":id,"name":name,"size":size,"offset":offset}))
    }
    fn ack(&mut self, peer: &mut Peer, id: u32, offset: u64) -> io::Result<()> {
        let Some(p) = &self.state.progress else {
            return Ok(());
        };
        if !self.credit || p.receiving || p.id != id || offset < p.done || offset > self.sent {
            return Ok(());
        }
        let complete = offset == p.size;
        self.advance(offset);
        if complete {
            self.state.progress = None;
            self.state.sent += 1;
            self.state.message = "Sent to phone.".into();
            self.credit = false;
            self.remove(id);
            self.list(peer)?;
        }
        Ok(())
    }
    pub fn pump(&mut self, peer: &mut Peer) -> io::Result<()> {
        while self.credit {
            let Some(p) = &self.state.progress else { break };
            if self.sent >= p.size || self.sent - p.done >= WINDOW {
                break;
            }
            let n = (p.size - self.sent).min(CHUNK as u64) as usize;
            let id = p.id;
            let Some(f) = self.files.iter_mut().find(|f| f.id == id) else {
                break;
            };
            let mut frame = Vec::with_capacity(n + 5 + 16);
            frame.push(1);
            frame.extend_from_slice(&id.to_le_bytes());
            frame.resize(n + 5, 0);
            if f.file.read_exact(&mut frame[5..]).is_err() {
                return self.failed(peer, id, "Couldn't read the selected file.");
            }
            peer.send(frame)?;
            self.sent += n as u64;
        }
        Ok(())
    }
    pub fn packet(&mut self, peer: &mut Peer, data: &[u8]) -> io::Result<bool> {
        if data.len() > 5 && data[0] == 1 && data.len() <= CHUNK + 5 {
            let id = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
            self.chunk(peer, id, &data[5..])?;
            return Ok(true);
        }
        // Up to 2 KiB of text can double in length after JSON escaping.
        // Keep the existing tighter handshake and file-control limit.
        let limit = if self.state.text_enabled {
            JSON_LIMIT + 64
        } else {
            JSON_LIMIT
        };
        if data.first() != Some(&0) || data.len() > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let packet: Packet =
            serde_json::from_slice(&data[1..]).map_err(|_| io::ErrorKind::InvalidData)?;
        match packet {
            Packet::Put { id, name, size } => self.upload(peer, id, name, size)?,
            Packet::Get { id, offset } => self.download(peer, id, offset)?,
            Packet::Ack { id, offset } => self.ack(peer, id, offset)?,
            Packet::Cancel { id } => {
                self.cancel(id);
                peer.json(cancelled(id))?;
            }
            Packet::Ping => peer.json(json!({"op":"pong"}))?,
            Packet::Clip { text } => {
                let message = self.accept_offer(text);
                peer.json(json!({"op":"clipstatus","message":message}))?;
            }
            Packet::Revoke => self.text_command(peer, Command::Revoke)?,
            Packet::Bye => return Ok(false),
        }
        Ok(true)
    }
}
pub fn cancelled(id: u32) -> Value {
    json!({"op":"cancel","id":id})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_approval_does_not_enable_text_and_disconnect_revokes_it() {
        let mut t = Transfer::new(
            PathBuf::new(),
            Snapshot {
                stage: super::super::Stage::Paired,
                online: true,
                ..Default::default()
            },
        );
        t.accept_offer("first".into());
        assert!(t.state.text_offer.is_none());
        t.state.text_enabled = true;
        t.accept_offer("second".into());
        let id = t.state.text_offer.as_ref().unwrap().id;
        t.accept_offer("replacement".into());
        assert_eq!(t.state.text_offer.as_ref().unwrap().id, id);
        t.pause();
        assert!(t.state.text_offer.is_none() && !t.state.text_enabled);
    }
}
