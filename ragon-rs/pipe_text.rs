//! What a Windows command writes to a pipe, as UTF-8 (tracker #6424). Codex's core compiles this file
//! (patch 0104) and reads the output of a command without a terminal through it, so the live output,
//! the model's result and the final receipt all show the same text.
//!
//! A pipe does not say how its bytes are encoded: a console program uses the console's code page, which
//! `chcp` changes inside the child, others the system's, and `cmd /u` UTF-16. So each line is taken for
//! UTF-8 if it is that, for UTF-16 if it reads as that, and otherwise for the system's console (OEM) or
//! Windows (ANSI) code page, whichever gives the more plausible text.

use std::time::Duration;
use tokio::sync::mpsc;

type Output = mpsc::Receiver<Vec<u8>>;

/// How long a line whose encoding is not clear yet waits for its end.
const QUIET: Duration = Duration::from_millis(100);
/// A longer line is decoded in parts.
const LONGEST: usize = 64 * 1024;

/// The output of a command with every chunk in UTF-8. `together`: all of it comes from the first receiver.
pub(super) fn decoded(stdout: Output, stderr: Output, together: bool) -> (Output, Output) {
    let (stdout_tx, stdout_rx) = mpsc::channel(128);
    let (stderr_tx, stderr_rx) = mpsc::channel(128);
    decode(stderr, if together { stdout_tx.clone() } else { stderr_tx });
    decode(stdout, stdout_tx);
    (stdout_rx, stderr_rx)
}

fn decode(mut raw: Output, text_tx: mpsc::Sender<Vec<u8>>) {
    tokio::spawn(async move {
        let mut decoder = Decoder::new(system_pages());
        loop {
            let received = if decoder.held.is_empty() {
                Ok(raw.recv().await)
            } else {
                tokio::time::timeout(QUIET, raw.recv()).await
            };
            let text = match &received {
                Ok(Some(chunk)) => decoder.push(chunk),
                Ok(None) => decoder.rest(/*ended*/ true),
                Err(_) => decoder.rest(/*ended*/ false),
            };
            if (!text.is_empty() && text_tx.send(text).await.is_err()) || matches!(received, Ok(None)) {
                break;
            }
            if received.is_err() && !decoder.held.is_empty() {
                // Half a character: only more output can complete it.
                match raw.recv().await {
                    Some(chunk) => {
                        let text = decoder.push(&chunk);
                        if !text.is_empty() && text_tx.send(text).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        let _ = text_tx.send(decoder.rest(/*ended*/ true)).await;
                        break;
                    }
                }
            }
        }
    });
}

struct Decoder {
    /// The console (OEM) and the Windows (ANSI) code page.
    pages: (u32, u32),
    /// The start of a line that is not clearly UTF-8.
    held: Vec<u8>,
    /// The last line that had to be told apart was ANSI: a line that could be both is taken for the same.
    ansi: bool,
    /// The last line was UTF-16: the start of the next one may look like UTF-8.
    wide: bool,
}

impl Decoder {
    fn new(pages: (u32, u32)) -> Self {
        Decoder { pages, held: Vec::new(), ansi: false, wide: false }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(chunk);
        let held = std::mem::take(&mut self.held);
        let mut text = Vec::with_capacity(held.len());
        let mut rest = held.as_slice();
        while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
            // In UTF-16 the line feed has a second byte.
            let length = match rest.get(end + 1) {
                Some(0) if utf16(&rest[..end + 2]).is_some() => end + 2,
                None if end % 2 == 0 && wide(&rest[..end]).is_some() => break,
                _ => end + 1,
            };
            self.line(&rest[..length], &mut text);
            rest = &rest[length..];
        }
        if rest.len() > LONGEST {
            let even = rest.len() & !1;
            self.line(&rest[..even], &mut text);
            rest = &rest[even..];
        }
        // What is plain UTF-8 so far does not wait for the end of its line.
        let clear = match std::str::from_utf8(rest) {
            _ if self.wide || rest.iter().any(|byte| odd(u16::from(*byte))) => 0,
            Ok(_) => rest.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => 0,
        };
        text.extend_from_slice(&rest[..clear]);
        self.held = rest[clear..].to_vec();
        text
    }

    /// The held start of a line, when nothing more came for a while or the output ended.
    fn rest(&mut self, ended: bool) -> Vec<u8> {
        let held = std::mem::take(&mut self.held);
        let mut text = Vec::new();
        let half = if utf16(&held).is_some() {
            held.len() % 2
        } else {
            match std::str::from_utf8(&held) {
                Err(error) if error.error_len().is_none() => held.len() - error.valid_up_to(),
                _ => 0,
            }
        };
        let whole = if ended { held.len() } else { held.len() - half };
        self.held = held[whole..].to_vec();
        self.line(&held[..whole], &mut text);
        text
    }

    fn line(&mut self, line: &[u8], text: &mut Vec<u8>) {
        let read = if line.len() % 2 == 0 { utf16(line) } else { None };
        self.wide = read.is_some();
        if let Some(read) = read {
            text.extend_from_slice(read.as_bytes());
        } else if std::str::from_utf8(line).is_ok() {
            text.extend_from_slice(line);
        } else {
            match (in_page(line, self.pages.0), in_page(line, self.pages.1)) {
                (Some(oem), Some(ansi)) => {
                    match doubt(&ansi).cmp(&doubt(&oem)) {
                        std::cmp::Ordering::Less => self.ansi = true,
                        std::cmp::Ordering::Greater => self.ansi = false,
                        std::cmp::Ordering::Equal => {}
                    }
                    text.extend_from_slice(if self.ansi { ansi } else { oem }.as_bytes());
                }
                (Some(one), None) | (None, Some(one)) => text.extend_from_slice(one.as_bytes()),
                // As before: each reader marks what it cannot read.
                (None, None) => text.extend_from_slice(line),
            }
        }
    }
}

/// The code pages a line that is not Unicode may be in.
fn system_pages() -> (u32, u32) {
    // SAFETY: neither call takes an argument or fails.
    unsafe { (legacy(GetOEMCP(), OEM_OF_REGION), legacy(GetACP(), ANSI_OF_REGION)) }
}

fn legacy(page: u32, _of_region: u32) -> u32 {
    page
}

/// A control character that text does not have.
fn odd(unit: u16) -> bool {
    unit < 0x20 && !matches!(unit, 0x07..=0x0D | 0x1B)
}

/// `bytes` read as UTF-16LE, if that gives text with at least one ASCII character. A half character at
/// the end is left out.
fn wide(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    if !units.iter().any(|unit| *unit < 0x80) || units.iter().any(|unit| odd(*unit)) {
        return None;
    }
    String::from_utf16(&units).ok()
}

/// The same where it is a whole line or mostly ASCII: names with a NUL after each are not UTF-16.
fn utf16(bytes: &[u8]) -> Option<String> {
    let text = wide(bytes)?;
    let ascii = text.chars().filter(char::is_ascii).count();
    let line = bytes.len() % 2 == 0 && bytes.ends_with(b"\n\0");
    (line || ascii * 2 >= text.chars().count()).then_some(text)
}

/// `bytes` read in a code page; nothing if they are not valid in it.
fn in_page(bytes: &[u8], page: u32) -> Option<String> {
    let length = i32::try_from(bytes.len()).ok()?;
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both pointers go with the length of their own live buffer, and no code page gives more
    // UTF-16 units than it has bytes.
    let written =
        unsafe { MultiByteToWideChar(page, MB_ERR_INVALID_CHARS, bytes.as_ptr(), length, wide.as_mut_ptr(), length) };
    wide.truncate(usize::try_from(written).ok().filter(|written| *written > 0)?);
    String::from_utf16(&wide).ok()
}

/// How unlikely `text` is as something a person or a program wrote: signs inside words, capitals after
/// small letters, another alphabet's letter in a word. Frames such as `tree` draws are likely.
fn doubt(text: &str) -> u32 {
    let chars: Vec<char> = text.chars().collect();
    let framed = |c: char| ('\u{2500}'..='\u{259F}').contains(&c);
    let mut sum = 0;
    for (at, &c) in chars.iter().enumerate().filter(|(_, c)| !c.is_ascii()) {
        let before = if at == 0 { ' ' } else { chars[at - 1] };
        let after = chars.get(at + 1).copied().unwrap_or(' ');
        let joins = |c: char| framed(c) || c.is_whitespace();
        sum += if c.is_control() {
            10
        } else if c.is_whitespace() {
            0
        } else if framed(c) {
            if joins(before) || joins(after) { 1 } else { 3 }
        } else if c.is_alphabetic() {
            let foreign = c > '\u{24F}' && (before.is_ascii_alphabetic() || after.is_ascii_alphabetic());
            if foreign || (c.is_uppercase() && (before.is_lowercase() || before == c)) { 3 } else { 0 }
        } else if before.is_alphabetic() && after.is_alphabetic() && c != '\u{2019}' {
            3
        } else {
            1
        };
    }
    sum
}

const MB_ERR_INVALID_CHARS: u32 = 8;
const UTF8: u32 = 65001;
const OEM_OF_REGION: u32 = 0x0B;
const ANSI_OF_REGION: u32 = 0x1004;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetACP() -> u32;
    fn GetOEMCP() -> u32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, length: i32, to: *mut u16, room: i32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::ANSI_OF_REGION;
    use super::Decoder;
    use super::OEM_OF_REGION;
    use super::UTF8;
    use super::decoded;
    use super::doubt;
    use super::legacy;
    use super::system_pages;
    use pretty_assertions::assert_eq;
    use std::time::Duration;
    use tokio::sync::mpsc;

    /// The chunks' text, each as it comes out, and what the end adds.
    fn read(chunks: &[&[u8]]) -> Vec<String> {
        read_in(system_pages(), chunks)
    }

    fn read_in(pages: (u32, u32), chunks: &[&[u8]]) -> Vec<String> {
        let mut decoder = Decoder::new(pages);
        let mut parts: Vec<Vec<u8>> = chunks.iter().map(|chunk| decoder.push(chunk)).collect();
        parts.push(decoder.rest(/*ended*/ true));
        parts.into_iter().map(|part| String::from_utf8(part).expect("UTF-8")).collect()
    }

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn utf8_is_passed_on_at_once_and_never_changed() {
        // Only the start of the first line may still turn out to be UTF-16.
        assert_eq!(read(&[b"1\r\n", "50 % ⠋".as_bytes(), b"\r\n"]), ["1\r\n", "50 % ⠋", "\r\n", ""]);
        assert_eq!(read(&[b"1\n", b"K\xC3", b"\xB6ln"]), ["1\n", "K", "öln", ""]);
        assert_eq!(read(&["│ ä\n".as_bytes()]), ["│ ä\n", ""]);
        // `git ls-files -z`, also where every name is one character, and `git log -z --format=%B`.
        for names in [b"A\0B\0".as_slice(), b"A\0", b"A\0B\0C", b"ab\n\0cd\n\0"] {
            assert_eq!(read(&[names]).concat().as_bytes(), names);
        }
        assert_eq!(read(&[b"a.txt\0b.txt\0"]), ["", "a.txt\0b.txt\0"]);
        assert_eq!(read(&[b"a.txt\0src/b.txt\0", b"c\0"]).concat(), "a.txt\0src/b.txt\0c\0");
    }

    #[test]
    fn utf16_is_read_across_any_split() {
        for text in ["Zoë\r\nЖук\r\n中文\r\n", "中文\r\nZoë\r\n", "abc\r\nd\r\n"] {
            let wide = utf16(text);
            for at in 1..wide.len() {
                assert_eq!(read(&[&wide[..at], &wide[at..]]).concat(), text, "split at {at}");
            }
        }
        let wide = utf16("Zoë\r\nЖук\r\n中文\r\n");
        let mixed = [b"plain\n".as_slice(), &wide, b"plain again\n"].concat();
        assert_eq!(read(&[&mixed]).concat(), "plain\nZoë\r\nЖук\r\n中文\r\nplain again\n");
    }

    #[test]
    fn a_quiet_command_is_not_kept_waiting() {
        // Without a line of UTF-16 before it this could as well be names with a NUL after each.
        let mut decoder = Decoder::new(system_pages());
        assert_eq!(decoder.push(&utf16("Hi\r\nName?")), b"Hi\r\n");
        assert_eq!(decoder.rest(/*ended*/ false), b"Name?");
        assert_eq!(decoder.push(b"Y"), b"");
        assert_eq!(decoder.rest(/*ended*/ false), b"");
        assert_eq!(decoder.push(b"\0e\0s\0\r\0\n\0"), b"Yes\r\n");
        let mut decoder = Decoder::new(system_pages());
        assert_eq!(decoder.push(b"K\xC3"), b"");
        assert_eq!(decoder.rest(/*ended*/ false), b"K");
        assert_eq!(decoder.push(b"\xB6ln"), "öln".as_bytes());
    }

    /// The console page 850, which most of Western Europe has, and the Windows page 1252.
    #[test]
    fn the_two_pages_it_is_given_are_told_apart() {
        for line in [b"Gr\x81\xE1e K\x94ln".as_slice(), b"Gr\xFC\xDFe K\xF6ln"] {
            assert_eq!(read_in((850, 1252), &[line]).concat(), "Grüße Köln");
        }
        // 437, the American console page, has a cent sign where 850 has this letter.
        assert_eq!(read_in((850, 1252), &[b"Sm\x9Brrebr\x9Bd\r\n"]).concat(), "Smørrebrød\r\n");
    }

    /// Needs a Western region, as the test that runs `cmd.exe` does.
    #[test]
    fn a_system_set_to_utf8_reads_the_pages_of_its_region() {
        let pages = (legacy(UTF8, OEM_OF_REGION), legacy(UTF8, ANSI_OF_REGION));
        for line in [b"Gr\x81\xE1e K\x94ln".as_slice(), b"Gr\xFC\xDFe K\xF6ln"] {
            assert_eq!(String::from_utf8_lossy(&read_bytes(pages, line)), "Grüße Köln");
        }
        assert_eq!(legacy(437, OEM_OF_REGION), 437);
    }

    fn read_bytes(pages: (u32, u32), line: &[u8]) -> Vec<u8> {
        let mut decoder = Decoder::new(pages);
        [decoder.push(line), decoder.rest(/*ended*/ true)].concat()
    }

    /// A line that waits for its end is not overtaken by what the other stream writes after it.
    #[tokio::test]
    async fn the_two_streams_stay_in_order() {
        let (stdout_tx, stdout_rx) = mpsc::channel::<Vec<u8>>(8);
        let (stderr_tx, stderr_rx) = mpsc::channel::<Vec<u8>>(8);
        let (mut all, mut nothing) = decoded(stdout_rx, stderr_rx, /*together*/ true);
        // Time for the decoder to read a part, far less than it waits for the end of a line.
        let pause = || tokio::time::sleep(Duration::from_millis(20));
        for _ in 0..3 {
            stdout_tx.send(b"K\xF6ln".to_vec()).await.expect("stdout");
            pause().await;
            stderr_tx.send(b"failed\r\n".to_vec()).await.expect("stderr");
            pause().await;
            stdout_tx.send(b" done\r\n".to_vec()).await.expect("stdout");
            pause().await;
        }
        drop((stdout_tx, stderr_tx));
        let mut seen = Vec::new();
        while let Some(part) = all.recv().await {
            seen.extend(part);
        }
        assert_eq!(String::from_utf8_lossy(&seen), "Kölnfailed\r\n done\r\n".repeat(3));
        assert_eq!(nothing.recv().await, None);
    }

    /// The same bytes read in the Windows page and in the console's.
    #[test]
    fn the_likelier_page_has_less_doubt() {
        for (right, wrong) in [
            ("Grüße Köln", "Gr³▀e K÷ln"),
            ("Grüße Köln", "Gr\u{81}áe K”ln"),
            ("café voilà", "cafΘ voilα"),
            ("├───src", "ÃÄÄÄsrc"),
            ("Привет", "╧ЁштхЄ"),
            ("Привет", "Џа\u{401}\u{45E}Ґв"),
            ("don’t", "donÆt"),
        ] {
            assert!(doubt(right) < doubt(wrong), "{right} {} {wrong} {}", doubt(right), doubt(wrong));
        }
    }
}
