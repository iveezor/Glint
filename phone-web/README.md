# Phone transfer

The application embeds the HTML, styles, JavaScript, icon and browser cipher bundle at compile time. Neither the phone nor Windows downloads libraries at run time. The [user guide](../docs/Guide.md#phone-transfer) describes pairing.

## Trust and lifetime

**Use a trusted local network.** The QR fragment carries 32 random bytes. The PC serves the initial browser client over local HTTP. Someone who can change that response can change the client and read the fragment. Application-layer encryption cannot address this initial page load. See [transport integrity](https://developer.mozilla.org/en-US/docs/Web/Security/Defenses/Transport_Layer_Security).

- Only **Show QR code** binds a socket. Glint picks one private IPv4 address and an ephemeral TCP port, filters peers to that subnet, checks the Host and WebSocket Origin, and serves an allowlist of embedded resources. It makes no firewall changes.
- The mobile tab removes the fragment from its address when browser storage permits. A random tab ID and the secret remain in session storage with a time limit for reconnection. Each WebSocket exchange has fresh random prefixes for each direction and a sequence number per direction. XChaCha20-Poly1305 authenticates both prefixes with each record. The PC waits for a six-digit comparison and explicit approval before accepting file traffic. Treat the QR code as private.
- Codes last three minutes. The same tab can retry a dropped connection. The server keeps state for up to 90 seconds offline and expires an idle pairing after 15 minutes. Mobile uploads resume from the PC's written offset. PC downloads resume from bytes received by the browser. Reloading the page can lose queued files.
- Each transfer uses 256 KiB payloads with up to 3 MiB of unacknowledged data. The browser worker rolls 4 MiB batches into Blobs. The phone still needs space for a complete download. A downloaded file is released from the PC share list after the browser acknowledges the final byte. The user may need to tap **Save** on the phone.
- The PC shares only files selected in the Windows picker or explicitly offered from Glint Pocket. Incoming files are written under the Windows Downloads known folder using a temporary name, assigned a Windows download marker, and renamed without overwriting an existing path. Cancelling or disconnecting drops pending file handles and removes incomplete uploads during normal shutdown.
- **Take a photo for Downloads** opens the phone's camera or image picker. The browser decides which options are available. Only the chosen image uses the existing file transfer. There is no background camera or SMS access.

## One-time clipboard exchange

Pair in Phone controls, then open **Phone Bridge** in Studio on the PC. Choose **Allow text offers for this connection** and confirm. The mobile page now shows a Clipboard section. Neither device watches clipboard contents for changes.

- **Phone to PC** — Paste up to 2 KiB of plain text into the form and tap **Offer text to PC**. On the PC confirm **Copy** or discard the offer. Glint marks imported text to exclude it from Windows clipboard history, monitoring and cloud sync.
- **PC to phone** — Copy plain text, check the contents and confirm **Send current PC text once**. On the phone choose **Copy text**. Long press and select Copy if required by the browser. Glint skips protected clipboard items and rejects a changed clipboard during confirmation.
- Avoid passwords, login codes and other secrets. Text offers expire after 60 seconds. Turning off text on either device clears pending offers. Reconnecting requires fresh clipboard approval. Revocation cannot erase copies a recipient already made.

## Rebuilding the browser bundle

The checked-in bundle lets a normal Cargo build work without Node. To regenerate it after a dependency update, run the following from this directory.

```powershell
npm ci --ignore-scripts
npm run build
..\packaging\notices.ps1
```

## Browser integration checks

The test uses a loopback listener in the Rust test binary and a new folder under `target/phone-test`. It uses disposable files. The signed-in user's Downloads folder, running dock, and real network are outside this test. Run this on Windows with Node, Rust and Playwright browsers available.

```powershell
npm install --no-save --package-lock=false --ignore-scripts playwright-core@1.66.0
.\node_modules\.bin\playwright-core.cmd install chromium webkit
node browser-test.cjs chromium
node browser-test.cjs webkit
```

To use an existing Chrome installation, set `GLINT_CHROME` to the path of chrome.exe. The default test checks incorrect approval, a competing tab, Unicode, duplicate names, empty files, cancellation, partial file cleanup, revocation and a 64 MiB hash-verified round trip with forced reconnects. Set `GLINT_RECONNECT=0` for an uninterrupted run. Loopback timings measure this computer and browser engine. A physical phone and Wi-Fi access point can give different results.
