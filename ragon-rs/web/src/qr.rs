//! QR codes for pairing a device (specs/DREAMFERENCE_RAGON_ASK.md §4.3), drawn here: as SVG for
//! the Devices page and as text for `ragon web pair` in a terminal. No QR service is ever asked; the
//! encoder is `qrcodegen`, a dependency-free crate.
//!
//! A code encodes `https://<certified-name>:<port>/pair?code=<eight digits>`: where the device reaches this
//! server, and a pairing code that works once, for ten minutes. Nothing longer-lived goes in it:
//! never the owner token, a session or a device cookie.

use qrcodegen::QrCode;
use qrcodegen::QrCodeEcc;

/// The light border every reader expects around a code, in modules.
const QUIET_ZONE: i32 = 4;

/// The link a code carries for the node's certificate-covered HTTPS origin.
pub fn pairing_link(lan_https: &str, code: &str) -> String {
    format!("{lan_https}/pair?code={code}")
}

/// The link an invite or a reset carries for a server on `name:port`: the one-time token only, no
/// account, role or password, in the fragment, which a browser sends to no server, over HTTPS, as a password is set behind it. The QR code and the page's link both show this text.
pub fn invite_link(name: &str, port: u16, token: &str) -> String {
    let host = if name.contains(':') && !name.starts_with('[') { format!("[{name}]") } else { name.to_string() };
    format!("https://{host}:{port}/invite#token={token}")
}

fn encode(text: &str) -> Option<QrCode> {
    QrCode::encode_text(text, QrCodeEcc::Medium).ok()
}

/// The code as an SVG image, dark modules on a white ground whatever the page's theme, so every
/// camera reads it.
pub fn svg(text: &str) -> Option<String> {
    let qr = encode(text)?;
    let size = qr.size();
    let full = size + 2 * QUIET_ZONE;
    let mut path = String::new();
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + QUIET_ZONE, y + QUIET_ZONE));
            }
        }
    }
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {full} {full}\" shape-rendering=\"crispEdges\" role=\"img\" aria-label=\"QR code\">\
<rect width=\"{full}\" height=\"{full}\" fill=\"#ffffff\"/><path d=\"{path}\" fill=\"#000000\"/></svg>"
    ))
}

/// The code as text for a terminal: two rows of modules per line in half blocks, black on white
/// set explicitly, so it reads on a dark terminal and a light one alike.
pub fn terminal(text: &str) -> Option<String> {
    let qr = encode(text)?;
    let size = qr.size();
    let dark = |x: i32, y: i32| x >= 0 && y >= 0 && x < size && y < size && qr.get_module(x, y);
    let mut out = String::new();
    let mut y = -QUIET_ZONE;
    while y < size + QUIET_ZONE {
        out.push_str("\x1b[30;47m");
        for x in -QUIET_ZONE..size + QUIET_ZONE {
            out.push(match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
        y += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invite_link_carries_the_token_and_nothing_else() {
        assert_eq!(invite_link("node.local", 3100, "abc_-9"), "https://node.local:3100/invite#token=abc_-9");
        assert_eq!(invite_link("fd00::1", 3100, "t"), "https://[fd00::1]:3100/invite#token=t");
        assert!(svg(&invite_link("node.local", 3100, "abc")).is_some());
    }

    #[test]
    fn the_svg_is_a_whole_code_on_white() {
        let image = svg("https://fixture.local:3100/pair?code=01234567").unwrap();
        assert!(image.starts_with("<svg") && image.ends_with("</svg>"));
        assert!(image.contains("fill=\"#ffffff\"") && image.contains("M4,4h1v1h-1z"), "the finder pattern starts inside the quiet zone");
        // The same text, the same image: nothing random goes in.
        assert_eq!(image, svg("https://fixture.local:3100/pair?code=01234567").unwrap());
    }

    #[test]
    fn the_terminal_code_is_square_in_modules() {
        let text = "https://fixture.local:3100/pair?code=01234567";
        let qr = encode(text).unwrap();
        let drawn = terminal(text).unwrap();
        let lines: Vec<&str> = drawn.lines().collect();
        let width = (qr.size() + 2 * QUIET_ZONE) as usize;
        assert_eq!(lines.len(), width.div_ceil(2));
        for line in lines {
            assert_eq!(line.trim_start_matches("\x1b[30;47m").trim_end_matches("\x1b[0m").chars().count(), width);
        }
    }
}
