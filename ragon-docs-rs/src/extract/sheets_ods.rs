//! OpenDocument preflight. Calamine expands ODS ranges when it opens the workbook.

use std::io::{self, BufRead, BufReader, Cursor, Read};
use std::ops::Range;

use anyhow::Result;
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

use super::{MAX_CELLS, MAX_ROWS, TOO_LARGE, UNREADABLE};

const MIME: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet";
const CONTENT: &str = "content.xml";

#[derive(Default)]
struct Sheet {
    name: String,
    start: u64,
    rows: usize,
    row_repeat: usize,
    columns: usize,
    row_stored: usize,
    row_has_value: bool,
    occupied_rows: usize,
    stored_cells: usize,
    malformed: bool,
    widest: usize,
    last_used_row: usize,
}

fn repeat(element: &BytesStart<'_>, attribute: &str) -> Result<usize> {
    let Some(value) = element.try_get_attribute(attribute)? else {
        return Ok(1);
    };
    let count = value.value.parse()?;
    anyhow::ensure!(count > 0, "repeat count must be positive");
    Ok(count)
}

type Notices = Vec<(String, &'static str)>;

struct SkippedSheet {
    name: String,
    content: Range<u64>,
    notice: &'static str,
}

/// Locate skipped sheets without expanding repeated cells.
fn oversized(reader: impl BufRead) -> Result<Vec<SkippedSheet>> {
    let mut reader = Reader::from_reader(reader);
    reader.config_mut().expand_empty_elements = true;
    let mut buffer = Vec::new();
    let mut sheet = None::<Sheet>;
    let mut skips = Vec::new();
    let mut table_depth = 0;
    let mut retained_cells = 0usize;
    loop {
        let start = reader.buffer_position();
        match reader.read_event_into(&mut buffer)? {
            Event::Start(ref event) => match event.name().as_ref() {
                "table:table" => {
                    table_depth += 1;
                    if table_depth == 1 {
                        let Some(name) = event.try_get_attribute("table:name")? else {
                            buffer.clear();
                            continue;
                        };
                        sheet = Some(Sheet {
                            name: quick_xml::escape::unescape(&name.value)?.into_owned(),
                            start: reader.buffer_position(),
                            ..Sheet::default()
                        });
                    }
                }
                "table:table-row" if table_depth == 1 => {
                    if let Some(sheet) = sheet.as_mut() {
                        match repeat(event, "table:number-rows-repeated") {
                            Ok(count) => sheet.row_repeat = count,
                            Err(_) => sheet.malformed = true,
                        }
                        sheet.columns = 0;
                        sheet.row_stored = 0;
                        sheet.row_has_value = false;
                    }
                }
                "table:table-cell" | "table:covered-table-cell" if table_depth == 1 => {
                    if let Some(sheet) = sheet.as_mut() {
                        if count_cell(sheet, event).is_err() {
                            sheet.malformed = true;
                        }
                    }
                }
                _ => {}
            },
            Event::End(ref event) => match event.name().as_ref() {
                "table:table-row" if table_depth == 1 => {
                    if let Some(sheet) = sheet.as_mut() {
                        if sheet.row_has_value {
                            sheet.occupied_rows =
                                sheet.occupied_rows.saturating_add(sheet.row_repeat);
                        }
                        sheet.rows = sheet.rows.saturating_add(sheet.row_repeat);
                        sheet.stored_cells = sheet.stored_cells.saturating_add(sheet.row_stored);
                        sheet.row_repeat = 0;
                    }
                }
                "table:table" => {
                    table_depth -= 1;
                    if let Some(sheet) = (table_depth == 0).then(|| sheet.take()).flatten() {
                        // Calamine retains both value and formula ranges for every sheet.
                        let cells = sheet
                            .stored_cells
                            .max(sheet.last_used_row.saturating_mul(sheet.widest));
                        let notice = if sheet.malformed {
                            UNREADABLE
                        } else if sheet.occupied_rows > MAX_ROWS + 1
                            || cells > MAX_CELLS - retained_cells
                        {
                            TOO_LARGE
                        } else {
                            retained_cells += cells;
                            buffer.clear();
                            continue;
                        };
                        skips.push(SkippedSheet {
                            name: sheet.name,
                            content: sheet.start..start,
                            notice,
                        });
                    }
                }
                _ => {}
            },
            Event::Eof => return Ok(skips),
            _ => {}
        }
        buffer.clear();
    }
}

fn count_cell(sheet: &mut Sheet, event: &BytesStart<'_>) -> Result<()> {
    // A following cell makes the preceding empty columns part of the parsed row.
    sheet.row_stored = sheet.columns;
    sheet.columns = sheet
        .columns
        .saturating_add(repeat(event, "table:number-columns-repeated")?);
    if event.attributes().any(|attribute| {
        attribute.is_ok_and(|attribute| {
            matches!(
                attribute.key.as_ref(),
                "office:value-type"
                    | "office:value"
                    | "office:string-value"
                    | "office:date-value"
                    | "office:time-value"
                    | "office:boolean-value"
                    | "table:formula"
            )
        })
    }) {
        sheet.row_stored = sheet.columns;
        sheet.row_has_value = true;
        sheet.widest = sheet.widest.max(sheet.columns);
        sheet.last_used_row = sheet.rows.saturating_add(sheet.row_repeat);
    }
    Ok(())
}

/// Keep oversized sheets as empty placeholders so Calamine still sees their original order and names.
pub(super) fn without_oversized_sheets(bytes: &[u8]) -> Result<Option<(Vec<u8>, Notices)>> {
    let Ok(mut zip) = ZipArchive::new(Cursor::new(bytes)) else {
        return Ok(None);
    };
    {
        let Ok(mut mime) = zip.by_name("mimetype") else {
            return Ok(None);
        };
        let mut value = [0; MIME.len()];
        if mime.read_exact(&mut value).is_err() || value.as_slice() != MIME {
            return Ok(None);
        }
    }

    let skips = oversized(BufReader::new(zip.by_name(CONTENT)?))?;
    if skips.is_empty() {
        return Ok(None);
    }

    let mut bounded = ZipWriter::new(Cursor::new(Vec::new()));
    bounded.raw_copy_file(zip.by_name("mimetype")?)?;
    if let Ok(manifest) = zip.by_name("META-INF/manifest.xml") {
        bounded.raw_copy_file(manifest)?;
    }
    bounded.start_file(
        CONTENT,
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
    )?;
    let mut content = zip.by_name(CONTENT)?;
    let mut position = 0;
    for skip in &skips {
        let range = &skip.content;
        io::copy(
            &mut (&mut content).take(range.start - position),
            &mut bounded,
        )?;
        io::copy(
            &mut (&mut content).take(range.end - range.start),
            &mut io::sink(),
        )?;
        position = range.end;
    }
    io::copy(&mut content, &mut bounded)?;
    Ok(Some((
        bounded.finish()?.into_inner(),
        skips
            .into_iter()
            .map(|skip| (skip.name, skip.notice))
            .collect(),
    )))
}
