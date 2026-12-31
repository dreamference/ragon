//! Preflight for BIFF workbooks. Calamine builds every XLS range in its constructor.

use anyhow::{anyhow, ensure, Context, Result};
use std::collections::HashSet;

use super::MAX_CELLS;

const CFB: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
const END: usize = 0xffff_fffe;
const FREE: usize = 0xffff_ffff;
const MINI_SIZE: usize = 64;
const MINI_CUTOFF: usize = 4096;

pub(super) fn without_oversized_sheets(bytes: &[u8]) -> Result<(Option<Vec<u8>>, Vec<usize>)> {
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
    let mut oversized = Vec::new();
    for (index, &(position, start)) in pointers.iter().enumerate() {
        ensure!(start >= cursor, "XLS sheet overlaps workbook metadata");
        let cost = sheet_cells(&book, start).context("could not inspect XLS sheet")?;
        if cost > MAX_CELLS - retained {
            oversized.push((index, position));
        } else {
            retained += cost;
        }
    }
    if oversized.is_empty() {
        return Ok((None, Vec::new()));
    }

    // Point skipped sheets to an empty BIFF substream. Metadata, names and the other
    // sheet offsets stay intact, and Calamine does not see their dimensions or cells.
    let mut bounded = bytes.to_vec();
    let eof = u32::try_from(globals_eof)?.to_le_bytes();
    for &(_, position) in &oversized {
        for (offset, byte) in eof.into_iter().enumerate() {
            bounded[stream.file_offset(position + offset)] = byte;
        }
    }
    Ok((
        Some(bounded),
        oversized.into_iter().map(|(index, _)| index).collect(),
    ))
}

fn sheet_cells(book: &[u8], mut cursor: usize) -> Option<usize> {
    let mut declared = 0;
    let mut records = 0usize;
    let (mut first_row, mut last_row) = (usize::MAX, 0);
    let (mut first_col, mut last_col) = (usize::MAX, 0);
    let mut before_bof = true;
    let mut depth = 0;
    loop {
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

struct Stream {
    offsets: Vec<usize>,
    block: usize,
    len: usize,
}

impl Stream {
    fn file_offset(&self, position: usize) -> usize {
        self.offsets[position / self.block] + position % self.block
    }

    fn read(&self, bytes: &[u8]) -> Vec<u8> {
        let mut contents = Vec::with_capacity(self.len);
        for &offset in &self.offsets {
            let count = (self.len - contents.len()).min(self.block);
            contents.extend_from_slice(&bytes[offset..offset + count]);
        }
        contents
    }
}

fn workbook_stream(bytes: &[u8]) -> Result<Option<Stream>> {
    let block = match u16_at(bytes, 30) {
        Some(9) => 512,
        Some(12) => 4096,
        _ => return Err(anyhow!("invalid compound-file sector size")),
    };
    let blocks = bytes.len() / block;
    let invalid = || anyhow!("invalid compound-file sector chain");
    let offset = |id: usize| id.checked_add(1).filter(|n| *n < blocks).map(|n| n * block);
    let sector = |id| {
        let start = offset(id).ok_or_else(invalid)?;
        Ok::<_, anyhow::Error>(&bytes[start..start + block])
    };
    let header = bytes.get(..512).ok_or_else(invalid)?;
    let fat_count = u32_at(header, 44).unwrap();
    ensure!(fat_count < blocks, "too many compound-file FAT sectors");
    let mut fat_ids: Vec<_> = words(&header[76..]).filter(|id| *id != FREE).collect();
    let mut dif = u32_at(header, 68).unwrap();
    for _ in 0..u32_at(header, 72).unwrap().min(blocks) {
        let part = sector(dif)?;
        fat_ids.extend(words(&part[..block - 4]).filter(|id| *id != FREE));
        dif = u32_at(part, block - 4).unwrap();
    }
    ensure!(
        fat_ids.len() == fat_count && (dif == END || dif == FREE),
        "invalid compound-file DIFAT"
    );
    let mut fat = Vec::new();
    let mut seen_fat = HashSet::new();
    for id in fat_ids {
        ensure!(seen_fat.insert(id), "repeated compound-file FAT sector");
        fat.extend(words(sector(id)?));
    }

    let mut root = None;
    let mut books = [None; 4];
    for id in chain(&fat, u32_at(header, 48).unwrap(), blocks)? {
        for entry in sector(id)?.chunks_exact(128) {
            let start = u32_at(entry, 116).unwrap();
            let len = if block == 512 {
                u32_at(entry, 120).unwrap()
            } else {
                usize::try_from(u64::from_le_bytes(entry[120..128].try_into().unwrap()))?
            };
            let name: Vec<_> = entry[..64]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|code| *code != 0)
                .collect();
            let name = String::from_utf16_lossy(&name);
            if name == "Root Entry" && root.is_none() {
                root = Some((start, len));
            }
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
    ensure!(len <= bytes.len(), "compound-file stream is too long");
    let regular = |start, len: usize| -> Result<Stream> {
        let sectors = chain(&fat, start, blocks)?;
        ensure!(
            sectors.len() >= len.div_ceil(block),
            "short compound-file stream"
        );
        let offsets = sectors
            .into_iter()
            .take(len.div_ceil(block))
            .map(|id| offset(id).ok_or_else(invalid))
            .collect::<Result<_>>()?;
        Ok(Stream {
            offsets,
            block,
            len,
        })
    };
    if len >= MINI_CUTOFF {
        return regular(start, len).map(Some);
    }
    let (root_start, root_len) = root.ok_or_else(invalid)?;
    ensure!(
        root_len <= bytes.len(),
        "compound-file mini stream is too long"
    );
    let root = regular(root_start, root_len)?;
    let mini_fat_count = u32_at(header, 64).unwrap();
    ensure!(
        mini_fat_count < blocks,
        "too many compound-file mini FAT sectors"
    );
    let mini_fat = regular(u32_at(header, 60).unwrap(), mini_fat_count * block)?.read(bytes);
    let mini_fat: Vec<_> = words(&mini_fat).collect();
    let count = len.div_ceil(MINI_SIZE);
    let ids = chain(&mini_fat, start, root_len / MINI_SIZE)?;
    ensure!(ids.len() >= count, "short compound-file mini stream");
    let offsets = ids
        .into_iter()
        .take(count)
        .map(|id| root.file_offset(id * MINI_SIZE))
        .collect();
    Ok(Some(Stream {
        offsets,
        block: MINI_SIZE,
        len,
    }))
}

fn chain(fat: &[usize], mut id: usize, limit: usize) -> Result<Vec<usize>> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    while id != END {
        ensure!(id < limit && seen.insert(id), "invalid compound-file chain");
        ids.push(id);
        id = *fat.get(id).context("missing compound-file FAT entry")?;
    }
    Ok(ids)
}

fn words(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    bytes
        .chunks_exact(4)
        .map(|value| u32::from_le_bytes(value.try_into().unwrap()) as usize)
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?) as usize)
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}
