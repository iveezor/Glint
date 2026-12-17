//! Single-use pairing over a local WebSocket. The high-entropy key stays in
//! the QR fragment. The initial HTML is HTTP, so use a trusted LAN only.
use super::{network, random};
use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305, XNonce};
use serde::Deserialize;
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tungstenite::{
    handshake::server::{create_response, write_response, Request},
    protocol::{Role, WebSocketConfig},
    Error, Message, WebSocket,
};

pub const CHUNK: usize = 256 * 1024;
pub const WINDOW: u64 = (CHUNK * 12) as u64;
pub const JSON_LIMIT: usize = 4096;
const FRAME: usize = CHUNK + 5 + 16;
const TIMEOUT: Duration = Duration::from_secs(4);

fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn page(path: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match path {
        "/" => (
            "text/html; charset=utf-8",
            include_bytes!("../../phone-web/page.html"),
        ),
        "/app.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../../phone-web/app.js"),
        ),
        "/worker.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../../phone-web/worker.js"),
        ),
        "/vendor.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../../phone-web/vendor.js"),
        ),
        "/style.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../../phone-web/style.css"),
        ),
        "/glint.png" => ("image/png", include_bytes!("../../docs/glint.png")),
        _ => return None,
    })
}

#[derive(Deserialize)]
struct Hello {
    client: String,
    device: String,
}

pub struct Peer {
    pub client: [u8; 16],
    pub device: &'static str,
    socket: WebSocket<TcpStream>,
    cipher: XChaCha20Poly1305,
    aad: [u8; 32],
    tx: u64,
    rx: u64,
    stop: Arc<AtomicBool>,
}

fn nonce(prefix: &[u8], n: u64) -> XNonce {
    let mut nonce = XNonce::default();
    nonce[..16].copy_from_slice(prefix);
    nonce[16..].copy_from_slice(&n.to_le_bytes());
    nonce
}

impl Peer {
    pub fn stream(&self) -> &TcpStream {
        self.socket.get_ref()
    }

    fn open(&mut self, mut bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        let nonce = nonce(&self.aad[16..], self.rx);
        self.rx = self.rx.checked_add(1).ok_or_else(bad)?;
        self.cipher
            .decrypt_in_place(&nonce, &self.aad, &mut bytes)
            .map_err(|_| bad())?;
        Ok(bytes)
    }
    pub fn read(&mut self) -> io::Result<Option<Vec<u8>>> {
        // Yield to cancel, disconnect and expiry checks even if a faulty
        // peer continuously sends WebSocket control frames.
        for _ in 0..16 {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            match self.socket.read() {
                Ok(Message::Binary(bytes)) => return self.open(bytes.into()).map(Some),
                Ok(Message::Ping(_) | Message::Pong(_)) => continue,
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                _ => return Err(bad()),
            }
        }
        Ok(None)
    }
    pub fn json(&mut self, value: serde_json::Value) -> io::Result<()> {
        let mut data = vec![0];
        serde_json::to_writer(&mut data, &value).map_err(|_| bad())?;
        self.send(data)
    }
    pub fn send(&mut self, mut bytes: Vec<u8>) -> io::Result<()> {
        let nonce = nonce(&self.aad[..16], self.tx);
        self.tx = self.tx.checked_add(1).ok_or_else(bad)?;
        self.cipher
            .encrypt_in_place(&nonce, &self.aad, &mut bytes)
            .map_err(|_| bad())?;
        let mut next = self.socket.send(Message::Binary(bytes.into()));
        let start = Instant::now();
        loop {
            match next {
                Ok(()) => return Ok(()),
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Tungstenite already owns the frame. Flush it once the
                    // socket is writable, never repeat the nonce or the frame.
                    if self.stop.load(Ordering::Relaxed)
                        || start.elapsed() >= TIMEOUT
                        || !network::wait(&mut [network::poll(self.stream(), true)], 60)
                    {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    next = self.socket.flush();
                }
                _ => return Err(bad()),
            }
        }
    }
}

// Never serve paths from disk or redirect to another origin.
pub fn connect(
    mut stream: TcpStream,
    host: &str,
    key: &[u8; 32],
    stop: Arc<AtomicBool>,
) -> io::Result<Option<Peer>> {
    stream.set_nodelay(true)?;
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let start = Instant::now();
    let mut raw = [0u8; 8192];
    let mut len = 0;
    loop {
        if len == raw.len() || stop.load(Ordering::Acquire) {
            return Err(bad());
        }
        let remaining = TIMEOUT
            .checked_sub(start.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(bad)?;
        stream.set_read_timeout(Some(remaining.min(Duration::from_millis(100))))?;
        let n = match stream.read(&mut raw[len..]) {
            Ok(0) => return Err(bad()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        len += n;
        if let Some(pos) = raw[..len].windows(4).position(|w| w == b"\r\n\r\n") {
            if pos + 4 != len {
                return Err(bad());
            }
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    if !matches!(request.parse(&raw[..len]),Ok(httparse::Status::Complete(n)) if n==len)
        || request.method != Some("GET")
        || request.version != Some(1)
    {
        return Err(bad());
    }
    let header = |name: &str| -> Option<&[u8]> {
        let mut matches = request
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        let h = matches.next()?;
        if matches.next().is_some() {
            None
        } else {
            Some(h.value)
        }
    };
    if header("host") != Some(host.as_bytes()) {
        stream.write_all(
            b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )?;
        return Ok(None);
    }
    let path = request.path.ok_or_else(bad)?;
    if path != "/wire" {
        let Some((mime, content)) = page(path) else {
            stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )?;
            return Ok(None);
        };
        let size = content.len();
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\n\
            Cache-Control: no-store\r\nConnection: close\r\nReferrer-Policy: no-referrer\r\n\
            X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
            Cross-Origin-Resource-Policy: same-origin\r\n\
            Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
            worker-src 'self'; connect-src ws://{host}; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\r\n")?;
        stream.write_all(content)?;
        return Ok(None);
    }
    if header("origin") != Some(format!("http://{host}").as_bytes()) {
        stream.write_all(
            b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )?;
        return Ok(None);
    }
    let mut req = Request::builder().uri("/wire");
    for h in request.headers.iter() {
        req = req.header(h.name, h.value);
    }
    let response = create_response(&req.body(()).map_err(|_| bad())?).map_err(|_| bad())?;
    write_response(&mut stream, &response).map_err(|_| bad())?;
    let config = WebSocketConfig::default()
        .read_buffer_size(32 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * FRAME)
        .max_frame_size(Some(JSON_LIMIT))
        .max_message_size(Some(JSON_LIMIT));
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, Some(config));
    let mut challenge = random::<16>()?;
    challenge[0] |= 128;
    ws.send(Message::Binary(challenge.to_vec().into()))
        .map_err(|_| bad())?;
    // Use one deadline for the whole proof, including fragmented frames.
    ws.get_ref().set_nonblocking(true)?;
    let mut controls = 0u8;
    let first = loop {
        if start.elapsed() >= TIMEOUT || stop.load(Ordering::Acquire) {
            return Err(bad());
        }
        match ws.read() {
            Ok(Message::Binary(bytes)) => break bytes,
            Ok(Message::Ping(_) | Message::Pong(_)) => {
                controls += 1;
                if controls > 16 {
                    return Err(bad());
                }
            }
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                if !network::wait(&mut [network::poll(ws.get_ref(), false)], 100) {
                    return Err(bad());
                }
            }
            _ => return Err(bad()),
        }
    };
    if first.len() <= 32 || first[0] & 128 != 0 || start.elapsed() >= TIMEOUT {
        return Err(bad());
    }
    let mut aad = [0u8; 32];
    aad[..16].copy_from_slice(&challenge);
    aad[16..].copy_from_slice(&first[..16]);
    let mut peer = Peer {
        client: [0; 16],
        device: "Phone",
        socket: ws,
        cipher: XChaCha20Poly1305::new(key.into()),
        aad,
        tx: 0,
        rx: 0,
        stop,
    };
    // Each connection binds both random direction-specific prefixes into
    // every tag, including the first proof of possession of the QR secret.
    let hello = peer.open(first[16..].to_vec())?;
    let hello: Hello = serde_json::from_slice(&hello).map_err(|_| bad())?;
    peer.client = data_encoding::BASE64URL_NOPAD
        .decode(hello.client.as_bytes())
        .map_err(|_| bad())?
        .try_into()
        .map_err(|_| bad())?;
    peer.device = match hello.device.as_str() {
        "iPhone" => "iPhone",
        "iPad" => "iPad",
        "Android" => "Android",
        _ => "Phone",
    };
    peer.socket.set_config(|c| {
        c.max_message_size = Some(FRAME);
        c.max_frame_size = Some(FRAME);
    });
    peer.stream().set_read_timeout(None)?;
    Ok(Some(peer))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_paths_are_never_routes() {
        for p in [
            "/downloads",
            "/../Cargo.toml",
            "/C:/Windows",
            "/wire",
            "/?key",
            "/favicon.ico",
        ] {
            assert!(page(p).is_none());
        }
    }
    #[test]
    fn proof_is_connection_and_direction_specific() {
        let key = [91; 32];
        let cipher = XChaCha20Poly1305::new(&key.into());
        let mut aad = [0; 32];
        aad[0] = 0x80;
        let mut data = b"test".to_vec();
        let n = nonce(&aad[16..], 0);
        cipher.encrypt_in_place(&n, &aad, &mut data).unwrap();
        assert!(cipher
            .decrypt_in_place(&nonce(&aad[..16], 0), &aad, &mut data.clone())
            .is_err());
        assert!(cipher
            .decrypt_in_place(&nonce(&aad[16..], 1), &aad, &mut data.clone())
            .is_err());
        aad[1] = 1;
        assert!(cipher
            .decrypt_in_place(&n, &aad, &mut data.clone())
            .is_err());
        aad[1] = 0;
        cipher.decrypt_in_place(&n, &aad, &mut data).unwrap();
        assert_eq!(data, b"test");
    }
}
