//! What a Windows command writes to a pipe, as UTF-8 (tracker #6424). Codex's core compiles this file
//! (patch 0104) and reads the output of a command without a terminal through it, so the live output,
//! the model's result and the final receipt all show the same text.
//!
//! A pipe does not say how its bytes are encoded: a console program uses the console's code page, which
//! `chcp` changes inside the child, others the system's, and `cmd /u` UTF-16. So each line is taken for
//! UTF-8 if it is that, for UTF-16 if it reads as that, and otherwise for the system's console (OEM) or
//! Windows (ANSI) code page, whichever gives the more plausible text. A page that only the command itself
//! knows, because it set another one than these two, is not recognised.

use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

type Output = mpsc::Receiver<Vec<u8>>;

/// How long a line whose encoding is not clear yet waits for its end.
const QUIET: Duration = Duration::from_millis(100);
/// The same where it may be UTF-16 but could also be names with a NUL after each.
const UNSURE: Duration = Duration::from_millis(500);
/// From this length on, printable ASCII is not taken for UTF-16 that has no ASCII in it.
const SHORT: usize = 16;
/// A longer line is decoded in parts.
const LONGEST: usize = 64 * 1024;

/// The output of a command with every chunk in UTF-8. Each stream keeps its own order, and what one of them
/// still holds goes out before what the other gives later. Of two chunks that are both ready, either may
/// come first, as in Codex itself: two pipes do not say which was written first.
/// `together`: all of it comes from the first receiver, since two receivers keep no order.
pub(super) fn decoded(stdout: Output, stderr: Output, together: bool) -> (Output, Output) {
    let (stdout_tx, stdout_rx) = mpsc::channel(128);
    let (stderr_tx, stderr_rx) = mpsc::channel(128);
    let stderr_tx = if together { stdout_tx.clone() } else { stderr_tx };
    tokio::spawn(async move {
        let pages = system_pages();
        let mut out = Stream { raw: Some(stdout), text: stdout_tx, decoder: Decoder::new(pages), until: None };
        let mut err = Stream { raw: Some(stderr), text: stderr_tx, decoder: Decoder::new(pages), until: None };
        while out.raw.is_some() || err.raw.is_some() {
            let until = [out.until, err.until].into_iter().flatten().min();
            let sent = tokio::select! {
                chunk = next(&mut out.raw) => out.take(chunk, &mut err).await,
                chunk = next(&mut err.raw) => err.take(chunk, &mut out).await,
                () = tokio::time::sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => {
                    let due = if out.until == until { &mut out } else { &mut err };
                    due.let_go().await
                }
            };
            if sent.is_err() {
                break;
            }
        }
    });
    (stdout_rx, stderr_rx)
}

async fn next(raw: &mut Option<Output>) -> Option<Vec<u8>> {
    match raw {
        Some(raw) => raw.recv().await,
        None => std::future::pending().await,
    }
}

type Sent = Result<(), mpsc::error::SendError<Vec<u8>>>;

struct Stream {
    /// Nothing once it has ended.
    raw: Option<Output>,
    text: mpsc::Sender<Vec<u8>>,
    decoder: Decoder,
    /// When what the decoder holds is passed on although its line has no end yet.
    until: Option<Instant>,
}

impl Stream {
    async fn take(&mut self, chunk: Option<Vec<u8>>, other: &mut Stream) -> Sent {
        let Some(chunk) = chunk else {
            self.raw = None;
            self.until = None;
            let text = self.decoder.rest(/*ended*/ true);
            return self.send(text).await;
        };
        // What the other stream still holds came first.
        other.let_go().await?;
        let text = self.decoder.push(&chunk);
        self.until = (!self.decoder.held.is_empty()).then(|| Instant::now() + self.decoder.patience());
        self.send(text).await
    }

    /// Half a character stays: only more output can complete it.
    async fn let_go(&mut self) -> Sent {
        self.until = None;
        let text = self.decoder.rest(/*ended*/ false);
        self.send(text).await
    }

    async fn send(&self, text: Vec<u8>) -> Sent {
        if text.is_empty() { Ok(()) } else { self.text.send(text).await }
    }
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
    /// Nothing was passed on yet: also what looks like UTF-8 may be the start of UTF-16.
    fresh: bool,
}

impl Decoder {
    fn new(pages: (u32, u32)) -> Self {
        Decoder { pages, held: Vec::new(), ansi: false, wide: false, fresh: true }
    }

    /// `bytes` read as UTF-16 where that is certain. What is valid UTF-8 stays as it is, NULs too, unless
    /// UTF-16 came before it or it ends as a line of UTF-16 does.
    fn utf16(&self, bytes: &[u8]) -> Option<String> {
        let text = utf16(bytes)?;
        let other = std::str::from_utf8(bytes).is_err_and(|error| error.error_len().is_some());
        (self.wide || other || bytes.ends_with(b"\r\0\n\0")).then_some(text)
    }

    /// The length of the first line of `rest`; nothing where more output has to show it. The byte of a line
    /// feed is also half of other UTF-16 characters, 0A 4E (上) or 2A 0A (ਪ).
    fn first_line(&self, rest: &[u8]) -> Option<usize> {
        let end = rest.iter().position(|byte| *byte == b'\n')?;
        // Where a line of UTF-16 from `start` ends.
        let wide_end = |start: usize| {
            let feed = rest[start..].chunks_exact(2).position(|pair| pair == b"\n\0")?;
            let to = start + (feed + 1) * 2;
            self.utf16(&rest[start..to]).map(|_| to)
        };
        let whole = wide_end(0);
        if whole == Some(end + 2) {
            return whole;
        }
        // Plain lines first and UTF-16 after them? Then that starts after the last plain line feed.
        let plain = rest.iter().position(|byte| odd(u16::from(*byte))).unwrap_or(rest.len());
        let after = |even: bool| {
            let to = whole.unwrap_or(rest.len()).min(plain);
            let last = rest[..to].iter().enumerate().rposition(|(at, byte)| *byte == b'\n' && (at % 2 == 1) == even)?;
            wide_end(last + 1)
        };
        if after(/*even*/ false).is_some_and(|to| whole.is_none_or(|whole| to < whole)) {
            return Some(end + 1);
        }
        if let Some(whole) = whole {
            let between = after(/*even*/ true).is_some() && !Self::indic(&rest[..whole]);
            return Some(if between { end + 1 } else { whole });
        }
        let fresh_aligned = self.fresh && end % 2 == 0;
        // A non-ASCII UTF-8 prefix can also be the start of an aligned UTF-16 line.
        let looks_utf8 = !self.wide
            && (!fresh_aligned || rest[..end].iter().any(u8::is_ascii))
            && utf8_not_ascii(&rest[..end]);
        let may_be_wide = if end > plain {
            wide(&rest[..rest.len() & !1]).is_some()
        } else if rest[..end].ends_with(b"\r") || looks_utf8 {
            false
        } else if let Some(next) = rest.get(end + 1).filter(|next| odd(u16::from(**next))) {
            *next != 0
        } else if self.wide || fresh_aligned {
            let no_ascii = !rest.contains(&0) && (rest.len() < SHORT || plain < rest.len());
            no_ascii || wide(&rest[..rest.len() & !1]).is_some()
        } else {
            false
        };
        (!may_be_wide).then_some(end + 1)
    }

    /// Whether UTF-16 in which a high byte is 0A is Gurmukhi or Gujarati rather than short plain lines
    /// with UTF-16 after them.
    fn indic(line: &[u8]) -> bool {
        let text = wide(line).unwrap_or_default();
        let letters = text.chars().filter(|c| ('\u{A00}'..='\u{AFF}').contains(c)).count();
        let others = text.chars().any(|c| !c.is_ascii() && !('\u{A01}'..='\u{AFF}').contains(&c) || c == '\u{A0D}');
        !others && letters > 1
    }

    /// How long what is held waits for more.
    fn patience(&self) -> Duration {
        if utf16(&self.held).is_some() && self.utf16(&self.held).is_none() { UNSURE } else { QUIET }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(chunk);
        let held = std::mem::take(&mut self.held);
        let mut text = Vec::with_capacity(held.len());
        let mut rest = held.as_slice();
        while let Some(length) = self.first_line(rest) {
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
            _ if self.fresh || self.wide || rest.iter().any(|byte| odd(u16::from(*byte))) => 0,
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
        let half = if self.utf16(&held).is_some() || (self.wide && held.len() == 1 && held != b"\n") {
            held.len() % 2
        } else {
            match std::str::from_utf8(&held) {
                Err(error) if error.error_len().is_none() => held.len() - error.valid_up_to(),
                _ => 0,
            }
        };
        let whole = if ended { held.len() } else { held.len() - half };
        self.held = held[whole..].to_vec();
        if whole > 0 {
            self.line(&held[..whole], &mut text);
        }
        text
    }

    fn line(&mut self, line: &[u8], text: &mut Vec<u8>) {
        let read = if line.len() % 2 == 0 { self.utf16(line) } else { None };
        self.wide = read.is_some();
        self.fresh = false;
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

/// `page`, or where the whole system is set to UTF-8 the one programs of the user's region still write in.
fn legacy(page: u32, of_region: u32) -> u32 {
    let mut number = 0u32;
    if page == UTF8 {
        // SAFETY: no name means the user's region, and a number takes the room of two UTF-16 units.
        unsafe { GetLocaleInfoEx(std::ptr::null(), of_region | AS_NUMBER, (&raw mut number).cast(), 2) };
    }
    if number == 0 { page } else { number }
}

/// Text that is hardly anything but UTF-8.
fn utf8_not_ascii(bytes: &[u8]) -> bool {
    !bytes.is_ascii() && std::str::from_utf8(bytes).is_ok()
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
const AS_NUMBER: u32 = 0x2000_0000;
const OEM_OF_REGION: u32 = 0x0B;
const ANSI_OF_REGION: u32 = 0x1004;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetACP() -> u32;
    fn GetOEMCP() -> u32;
    fn GetLocaleInfoEx(region: *const u16, kind: u32, to: *mut u16, room: i32) -> i32;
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

    /// A line feed's byte is also half of other characters: 上 is 0A 4E, Ċ is 0A 01, Gurmukhi is xx 0A.
    #[test]
    fn a_line_feed_byte_inside_a_character_ends_no_line() {
        for text in ["Ċabc\r\n", "上海\r\n", "ab Ċ 上\r\n", "中上海\r\n上\r\n", "ਪੰਜਾਬ\r\n"] {
            let wide = utf16(text);
            assert_eq!(read(&[&wide]).concat(), text);
            let after_plain = [b"plain\r\n".as_slice(), &wide, b"plain again\r\n"].concat();
            assert_eq!(read(&[&after_plain]).concat(), format!("plain\r\n{text}plain again\r\n"));
        }
        for text in ["Ċabc\r\n", "上海\r\n", "ab Ċ 上\r\n", "Zoë\r\n上海\r\nĊ\r\n", "Zoë\r\n这上\r\n", "a这上\r\n", "Zoë\r\nਪੰਜਾਬ\r\n"] {
            let wide = utf16(text);
            for at in 1..wide.len() {
                assert_eq!(read(&[&wide[..at], &wide[at..]]).concat(), text, "split at {at}");
            }
        }
    }

    #[test]
    fn the_first_utf16_line_waits_across_every_byte_split() {
        let text = "这上\r\n";
        let wide = utf16(text);
        for at in 1..wide.len() {
            assert_eq!(read(&[&wide[..at], &wide[at..]]), ["", text, ""], "split at {at}");
        }
    }

    /// Plain lines before and after UTF-16 stay lines of their own, whatever their length.
    #[test]
    fn plain_lines_beside_utf16_are_not_drawn_into_it() {
        for plain in ["\n", "5\n", "ab\n", "\r\n", "a\r\nb\r\n", "one\ntwo\n", "a longer plain line\n"] {
            let mixed = [plain.as_bytes(), &utf16("Zoë\r\n"), plain.as_bytes(), &utf16("Hi\r\n")].concat();
            assert_eq!(read(&[&mixed]).concat(), format!("{plain}Zoë\r\n{plain}Hi\r\n"));
        }
        // A long plain line after UTF-16 does not wait, and a short one not for more output.
        let mut decoder = Decoder::new(system_pages());
        assert_eq!(decoder.push(&utf16("Hi\r\n")), b"Hi\r\n");
        assert_eq!(decoder.push(b"a longer plain line\nx\n"), b"a longer plain line\nx\n");
        assert_eq!(decoder.push(&utf16("Hi\r\n")), b"Hi\r\n");
        assert_eq!([decoder.push(b"\n"), decoder.rest(/*ended*/ false)].concat(), b"\n");
    }

    /// Two pipes carry no common clock: when both have output ready either may come first, as in Codex's
    /// own `combine_output_receivers`. Every byte arrives, and each stream keeps its own order.
    #[tokio::test]
    async fn each_stream_keeps_its_order_in_any_schedule() {
        for together in [true, false] {
            for _ in 0..50 {
                let (stdout_tx, stdout_rx) = mpsc::channel::<Vec<u8>>(8);
                let (stderr_tx, stderr_rx) = mpsc::channel::<Vec<u8>>(8);
                for at in 0..6 {
                    stdout_tx.send(format!("o{at}\r\n").into_bytes()).await.expect("stdout");
                    stderr_tx.send(format!("e{at}\r\n").into_bytes()).await.expect("stderr");
                }
                drop((stdout_tx, stderr_tx));
                let (mut one, mut two) = decoded(stdout_rx, stderr_rx, together);
                let mut seen = (Vec::new(), Vec::new());
                let (first, second) = tokio::join!(
                    async { while let Some(part) = one.recv().await { seen.0.extend(part) } seen.0 },
                    async { while let Some(part) = two.recv().await { seen.1.extend(part) } seen.1 },
                );
                let of = |bytes: &[u8], start: char| -> String {
                    let text = String::from_utf8_lossy(bytes).into_owned();
                    text.lines().filter(|line| line.starts_with(start)).collect()
                };
                let all = [first.clone(), second.clone()].concat();
                assert_eq!((of(&all, 'o'), of(&all, 'e')), ("o0o1o2o3o4o5".into(), "e0e1e2e3e4e5".into()));
                assert_eq!(all.len(), 48);
                assert_eq!(second.is_empty(), together);
            }
        }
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

    #[test]
    fn a_child_selected_oem_page_outside_the_two_candidates_is_unknown() {
        // E3 is Ò in CP850 and π in CP437. A pipe carries no page number, so the same bytes
        // get the guessed system OEM decoding even if the child chose the other OEM page.
        let line = b"\xE3\r\n";
        assert_eq!(read_in((850, 1252), &[line]).concat(), "Ò\r\n");
        assert_eq!(read_in((437, 1252), &[line]).concat(), "π\r\n");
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
