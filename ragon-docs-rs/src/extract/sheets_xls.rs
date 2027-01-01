//! Preflight for BIFF workbooks. Calamine builds every XLS range in its constructor.
//! The preflight must not refuse what Calamine opens: it follows the container as Calamine does,
//! short last sector included, and a sheet it cannot measure is skipped alone.

use anyhow::{anyhow, ensure, Context, Result};
use std::collections::HashSet;

use super::{MAX_CELLS, TOO_LARGE, UNREADABLE};

const CFB: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
const END: usize = 0xffff_fffe;
/// Sector numbers from here up are markers, not sectors.
const RESERVED: usize = 0xffff_fffa;
const DIF_SECTOR: usize = 0xffff_fffc;
const MINI_SIZE: usize = 64;
const MINI_CUTOFF: usize = 4096;

/// The bytes without the sheets that are not to be read, and each of those sheets' place in the
/// workbook with the notice that says why.
type Bounded = (Option<Vec<u8>>, Vec<(usize, &'static str)>);

pub(super) fn without_oversized_sheets(bytes: &[u8]) -> Result<Bounded> {
    if !bytes.starts_with(CFB) {
        return Ok((None, Vec::new()));
    }
    let Some(stream) = workbook_stream(bytes).context("could not inspect XLS workbook stream")?
    else {
        return Ok((None, Vec::new()));
    };
    let book = stream.read(bytes);
    let mut pointers = Vec::new();
    let mut cursor = 0;
    let globals_eof = loop {
        let start = cursor;
        let (kind, body) = record(&book, &mut cursor).context("invalid XLS workbook record")?;
        match kind {
            0x002f if u16_at(body, 0) != Some(0) => {
                return Err(anyhow!("password-protected XLS workbook"))
            }
            0x0085 => pointers.push((
                start + 4,
                u32_at(body, 0).context("invalid XLS sheet pointer")?,
            )),
            0x000a => break start,
            _ => {}
        }
    };

    let mut retained = 0;
    let mut skipped = Vec::new();
    let mut positions = Vec::new();
    for (index, &(position, start)) in pointers.iter().enumerate() {
        let notice = match sheet_cells(&book, start) {
            Some(cost) if cost <= MAX_CELLS - retained => {
                retained += cost;
                continue;
            }
            Some(_) => TOO_LARGE,
            None => UNREADABLE,
        };
        skipped.push((index, notice));
        positions.push(position);
    }
    if skipped.is_empty() {
        return Ok((None, Vec::new()));
    }

    // Point skipped sheets to an empty BIFF substream. Metadata, names and the other
    // sheet offsets stay intact, and Calamine does not see their dimensions or cells.
    let mut bounded = bytes.to_vec();
    let eof = u32::try_from(globals_eof)?.to_le_bytes();
    for &position in &positions {
        for (offset, byte) in eof.into_iter().enumerate() {
            bounded[stream.file_offset(position + offset)] = byte;
        }
    }
    Ok((Some(bounded), skipped))
}

fn sheet_cells(book: &[u8], mut cursor: usize) -> Option<usize> {
    let mut declared = 0;
    let mut records = 0usize;
    let (mut first_row, mut last_row) = (usize::MAX, 0);
    let (mut first_col, mut last_col) = (usize::MAX, 0);
    let mut before_bof = true;
    let mut depth = 0;
    // A stream may end without an EOF record; Calamine then keeps what it has read.
    while cursor != book.len() {
        let (kind, body) = record(book, &mut cursor)?;
        match kind {
            0x0809 if before_bof => before_bof = false,
            0x0809 => depth += 1,
            0x000a if depth == 0 => break,
            0x000a => depth -= 1,
            0x0200 if depth == 0 => {
                let (row, end, col, right) = match body.len() {
                    10 => (
                        u16_at(body, 0)?,
                        u16_at(body, 2)?,
                        u16_at(body, 4)?,
                        u16_at(body, 6)?,
                    ),
                    14 | 16 => (
                        u32_at(body, 0)?,
                        u32_at(body, 4)?,
                        u16_at(body, 8)?,
                        u16_at(body, 10)?,
                    ),
                    _ => return None,
                };
                let col = if col > 255 || right < col { 0 } else { col };
                let (rows, cols) = if end == 0 || right == 0 {
                    (1, 1)
                } else {
                    (end.checked_sub(row)?.max(1), right - col)
                };
                declared = declared.max(rows.saturating_mul(cols));
            }
            0x0203 | 0x0204 | 0x00d6 | 0x0205 | 0x027e | 0x00fd | 0x00bd | 0x0006 if depth == 0 => {
                let row = u16_at(body, 0)?;
                let col = u16_at(body, 2)?;
                let count = if kind == 0x00bd {
                    body.len().checked_sub(6)? / 6
                } else {
                    1
                };
                records = records.saturating_add(count);
                first_row = first_row.min(row);
                last_row = last_row.max(row);
                first_col = first_col.min(col);
                last_col = last_col.max(col + count.saturating_sub(1));
            }
            _ => (),
        }
    }
    let dense = if first_row == usize::MAX {
        0
    } else {
        (last_row - first_row + 1).saturating_mul(last_col - first_col + 1)
    };
    Some(declared.max(dense).max(records))
}

fn record<'a>(book: &'a [u8], cursor: &mut usize) -> Option<(usize, &'a [u8])> {
    let kind = u16_at(book, *cursor)?;
    let len = u16_at(book, *cursor + 2)?;
    let start = *cursor + 4;
    *cursor = start + len;
    Some((kind, book.get(start..*cursor)?))
}

/// A stream of the compound file as the runs of file bytes that hold it. A run is shorter than
/// its sector where the file ends early.
struct Stream {
    /// Where each run starts in the stream, where in the file, and how long it is.
    runs: Vec<(usize, usize, usize)>,
    len: usize,
}

impl Stream {
    fn new() -> Self {
        Self {
            runs: Vec::new(),
            len: 0,
        }
    }

    fn push(&mut self, offset: usize, count: usize) {
        if count > 0 {
            self.runs.push((self.len, offset, count));
            self.len += count;
        }
    }

    fn file_offset(&self, position: usize) -> usize {
        let run = self.runs.partition_point(|run| run.0 <= position) - 1;
        let (start, offset, _) = self.runs[run];
        offset + position - start
    }

    fn read(&self, bytes: &[u8]) -> Vec<u8> {
        let mut contents = Vec::with_capacity(self.len);
        for &(_, offset, count) in &self.runs {
            contents.extend_from_slice(&bytes[offset..offset + count]);
        }
        contents
    }

    /// The part of this stream from `from`, at most `count` bytes, appended to `to`.
    fn copy_runs(&self, mut from: usize, count: usize, to: &mut Stream) {
        let end = self.len.min(from.saturating_add(count));
        while from < end {
            let run = self.runs.partition_point(|run| run.0 <= from) - 1;
            let (start, offset, length) = self.runs[run];
            let part = (start + length).min(end) - from;
            to.push(offset + from - start, part);
            from += part;
        }
    }
}

fn workbook_stream(bytes: &[u8]) -> Result<Option<Stream>> {
    let block = match u16_at(bytes, 30) {
        Some(9) => 512,
        Some(12) => 4096,
        _ => return Err(anyhow!("invalid compound-file sector size")),
    };
    let last = bytes.len() / block;
    let invalid = || anyhow!("invalid compound-file sector chain");
    // Where a sector starts in the file and how much of it the file holds, maybe nothing.
    let extent = |id: usize| -> Result<(usize, usize)> {
        ensure!(id <= last, "invalid compound-file sector chain");
        let start = id
            .checked_add(1)
            .and_then(|n| n.checked_mul(block))
            .ok_or_else(invalid)?
            .min(bytes.len());
        Ok((start, block.min(bytes.len() - start)))
    };
    let sector = |id| {
        let (start, count) = extent(id)?;
        Ok::<_, anyhow::Error>(&bytes[start..start + count])
    };
    let header = bytes.get(..512).ok_or_else(invalid)?;
    let mut fat_ids: Vec<_> = words(&header[76..]).collect();
    let mut dif = u32_at(header, 68).unwrap();
    let mut seen_dif = HashSet::new();
    while dif < RESERVED {
        ensure!(seen_dif.insert(dif), "invalid compound-file DIFAT");
        let mut part: Vec<_> = words(sector(dif)?).collect();
        dif = part.pop().ok_or_else(invalid)?;
        fat_ids.extend(part);
    }
    let mut fat = Vec::new();
    let mut seen_fat = HashSet::new();
    for id in fat_ids.into_iter().filter(|id| *id < DIF_SECTOR) {
        ensure!(seen_fat.insert(id), "repeated compound-file FAT sector");
        fat.extend(words(sector(id)?));
    }
    // A chain is followed only until the stream has its length, as Calamine does.
    let regular = |start, len: usize| -> Result<Stream> {
        let mut stream = Stream::new();
        for id in chain(&fat, start) {
            let (offset, count) = extent(id?)?;
            stream.push(offset, count.min(len - stream.len));
            if stream.len >= len {
                break;
            }
        }
        Ok(stream)
    };

    let mut root = None;
    let mut books = [None; 4];
    for id in chain(&fat, u32_at(header, 48).unwrap()) {
        for entry in sector(id?)?.as_chunks::<128>().0 {
            let start = u32_at(entry, 116).unwrap();
            let len = if block == 512 {
                u32_at(entry, 120).unwrap()
            } else {
                usize::try_from(u64::from_le_bytes(entry[120..128].try_into().unwrap()))?
            };
            let name: Vec<_> = entry[..64]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .take_while(|code| *code != 0)
                .collect();
            let name = String::from_utf16_lossy(&name);
            // The first entry is the root, whatever its name.
            root.get_or_insert((start, len));
            // Calamine tries these spellings in this order.
            if let Some(index) = ["Workbook", "Book", "WORKBOOK", "BOOK"]
                .iter()
                .position(|candidate| *candidate == name)
            {
                books[index].get_or_insert((start, len));
            }
        }
    }
    let Some((start, len)) = books.into_iter().flatten().next() else {
        return Ok(None);
    };
    if len >= MINI_CUTOFF {
        return regular(start, len).map(Some);
    }
    let (root_start, root_len) = root.ok_or_else(invalid)?;
    let root = regular(root_start, root_len)?;
    let mini_fat_len = u32_at(header, 64).unwrap().saturating_mul(block);
    let mini_fat = regular(u32_at(header, 60).unwrap(), mini_fat_len)?.read(bytes);
    let mini_fat: Vec<_> = words(&mini_fat).collect();
    let mut stream = Stream::new();
    for id in chain(&mini_fat, start) {
        root.copy_runs(
            id?.saturating_mul(MINI_SIZE),
            MINI_SIZE.min(len - stream.len),
            &mut stream,
        );
        if stream.len >= len {
            break;
        }
    }
    Ok(Some(stream))
}

/// The sector numbers of the chain that starts at `id`; a chain that loops is an error.
fn chain(fat: &[usize], id: usize) -> impl Iterator<Item = Result<usize>> + '_ {
    let mut seen = HashSet::new();
    let mut next = Some(id);
    std::iter::from_fn(move || {
        let id = next.take().filter(|id| *id != END)?;
        if !seen.insert(id) {
            return Some(Err(anyhow!("invalid compound-file chain")));
        }
        next = fat.get(id).copied();
        Some(Ok(id))
    })
}

fn words(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|value| u32::from_le_bytes(*value) as usize)
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?) as usize)
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}
