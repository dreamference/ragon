//! Spreadsheets (spec §7.1, Phase 3): `.xlsx`, `.xlsm`, `.xlsb`, `.xls` and `.ods`, through
//! `calamine` (pure Rust; the cells' stored values, a formula's last result).
//!
//! Each worksheet is read like a CSV file (csv.rs, Phase 0's form): its first non-empty row is
//! the header, every other row is written `column: value, column: value`, 20 rows a unit, the
//! header row being line 1 of the sheet's first unit. Gaps within a unit keep their empty lines;
//! entirely blank units are skipped. Locators use the worksheet's own row numbers
//! (`sheet Budget, rows 2-21`); `read` takes `sheet Budget` or `sheet Budget, rows 5-9`.
//! Dates are written `2025-03-14` (with the time when it has one), whole numbers without a
//! decimal point. Each sheet is chunked apart from the others. At most [`super::csv::MAX_ROWS`] rows are read in a file.

use std::collections::BTreeMap;
use std::io::Cursor;

#[path = "sheets_ods.rs"]
mod ods;
#[path = "sheets_xls.rs"]
mod xls;

use anyhow::{anyhow, Result};
use calamine::{Data, DataRef, Reader, SheetType, Sheets};

use super::csv::{MAX_ROWS, ROWS_PER_UNIT};
use super::Unit;

/// A cell as text.
fn cell(data: &Data) -> String {
    match data {
        Data::Empty => String::new(),
        Data::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        Data::Float(f) => format!("{f}"),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Data::DateTime(d) if d.is_duration() => {
            let seconds = (d.as_f64() * 86_400.0).round() as i64;
            format!(
                "{}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        }
        Data::DateTime(d) => {
            let (y, m, day, h, min, s, _) = d.to_ymd_hms_milli();
            if (h, min, s) == (0, 0, 0) {
                format!("{y:04}-{m:02}-{day:02}")
            } else {
                format!("{y:04}-{m:02}-{day:02} {h:02}:{min:02}")
            }
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        Data::Error(e) => format!("#{e:?}"),
    }
}

const MAX_CELLS: usize = 1_000_000;
const TOO_LARGE: &str = "is too large to index";
const UNREADABLE: &str = "could not be read, so it is not indexed";

/// A workbook's worksheets as located units.
pub fn sheets(bytes: &[u8]) -> Result<Vec<Unit>> {
    let bounded_ods = ods::without_oversized_sheets(bytes)?;
    let (bounded_xls, skipped_xls) = xls::without_oversized_sheets(bytes)?;
    let source = bounded_ods
        .as_ref()
        .map_or(bounded_xls.as_deref().unwrap_or(bytes), |(zip, _)| {
            zip.as_slice()
        });
    let mut workbook = calamine::open_workbook_auto_from_rs(Cursor::new(source))
        .map_err(|e| anyhow!("not a readable spreadsheet: {e}"))?;
    let names: Vec<_> = workbook
        .sheets_metadata()
        .iter()
        .enumerate()
        .filter(|(_, s)| s.typ == SheetType::WorkSheet)
        .map(|(index, s)| (index, s.name.clone()))
        .collect();
    let mut units = Vec::new();
    let mut line = 1u32;
    let mut read = 0usize;
    for (number, (index, name)) in names.into_iter().enumerate() {
        let group = number as u32 + 1;
        if let Some((_, notice)) = skipped_xls.iter().find(|(sheet, _)| *sheet == index) {
            units.push(sheet_notice(&name, group, &mut line, notice));
            continue;
        }
        if let Some((_, notice)) = bounded_ods
            .as_ref()
            .and_then(|(_, skipped)| skipped.iter().find(|(sheet, _)| sheet == &name))
        {
            units.push(sheet_notice(&name, group, &mut line, notice));
            continue;
        }
        let mut sheet = SheetUnits::new(&name, group, line, read);
        let result = match &mut workbook {
            Sheets::Xlsx(book) => book
                .worksheet_cells_reader(&name)
                .map_err(anyhow::Error::from)
                .and_then(|mut cells| {
                    sheet.read_cells(|| Ok(cells.next_cell()?.map(formatted_cell)))
                }),
            Sheets::Xlsb(book) => book
                .worksheet_cells_reader(&name)
                .map_err(anyhow::Error::from)
                .and_then(|mut cells| {
                    sheet.read_cells(|| Ok(cells.next_cell()?.map(formatted_cell)))
                }),
            _ => workbook
                .worksheet_range(&name)
                .map_err(anyhow::Error::from)
                .and_then(|range| {
                    let (first_row, first_col) = range.start().unwrap_or_default();
                    let mut cells = range.used_cells();
                    sheet.read_cells(|| {
                        Ok(cells.next().map(|(row, col, value)| {
                            (
                                (first_row + row as u32, first_col + col as u32),
                                cell(value),
                            )
                        }))
                    })
                }),
        };
        match result {
            Ok(cut) => {
                if cut {
                    sheet.partial();
                }
                sheet.flush();
                line = sheet.line;
                read = sheet.read;
                units.extend(sheet.units);
                if cut {
                    break;
                }
            }
            Err(_) => units.push(sheet_notice(&name, group, &mut line, UNREADABLE)),
        }
    }
    Ok(units)
}

fn formatted_cell(entry: calamine::Cell<DataRef<'_>>) -> ((u32, u32), String) {
    let value = match entry.get_value() {
        DataRef::SharedString(value) => value.split_whitespace().collect::<Vec<_>>().join(" "),
        value => cell(&Data::from(value.clone())),
    };
    (entry.get_position(), value)
}

type SheetCell = ((u32, u32), String);

struct SheetUnits<'a> {
    name: &'a str,
    group: u32,
    line: u32,
    read: usize,
    header: BTreeMap<u32, String>,
    heading: String,
    first_data_row: u32,
    unit_start: u32,
    lines: Vec<String>,
    units: Vec<Unit>,
}

impl<'a> SheetUnits<'a> {
    fn new(name: &'a str, group: u32, line: u32, read: usize) -> Self {
        Self {
            name,
            group,
            line,
            read,
            header: BTreeMap::new(),
            heading: String::new(),
            first_data_row: 0,
            unit_start: 0,
            lines: Vec::new(),
            units: Vec::new(),
        }
    }

    fn read_cells(&mut self, mut next: impl FnMut() -> Result<Option<SheetCell>>) -> Result<bool> {
        let mut row = 0;
        let mut values = BTreeMap::new();
        while let Some(((r, column), value)) = next()? {
            let r = r
                .checked_add(1)
                .filter(|r| *r <= 1_048_576)
                .ok_or_else(|| anyhow!("worksheet row is out of range"))?;
            if r < row {
                anyhow::bail!("worksheet rows are out of order");
            }
            if r != row && !values.is_empty() {
                self.write_row(row, std::mem::take(&mut values));
            }
            row = r;
            if !value.is_empty() {
                if self.first_data_row != 0 && self.read == MAX_ROWS {
                    return Ok(true);
                }
                values.insert(column, value);
            }
        }
        if !values.is_empty() {
            self.write_row(row, values);
        }
        Ok(false)
    }

    fn write_row(&mut self, row: u32, values: BTreeMap<u32, String>) {
        if self.first_data_row == 0 {
            let columns = values
                .values()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            self.heading = format!("{} > {columns}", self.name);
            self.header = values;
            self.first_data_row = row + 1;
            self.unit_start = row;
            self.lines.push(columns);
            return;
        }

        self.read += 1;
        let width = ROWS_PER_UNIT as u32;
        let start = self.first_data_row + (row - self.first_data_row) / width * width;
        if start > self.unit_start && start != self.first_data_row {
            let end = if self.unit_start < self.first_data_row {
                self.first_data_row + width
            } else {
                self.unit_start + width
            };
            self.lines
                .resize((end - self.unit_start) as usize, String::new());
            self.flush();
            self.unit_start = start;
        }
        self.lines
            .resize((row - self.unit_start) as usize, String::new());
        let fields = values
            .into_iter()
            .map(|(column, value)| match self.header.get(&column) {
                Some(label) => format!("{label}: {value}"),
                None => value,
            })
            .collect::<Vec<_>>();
        self.lines.push(fields.join(", "));
    }

    fn partial(&mut self) {
        if self.lines.len() == ROWS_PER_UNIT + usize::from(self.unit_start < self.first_data_row) {
            let next = self.unit_start + self.lines.len() as u32;
            self.flush();
            self.unit_start = next;
        }
        self.lines.push(format!(
            "[the rows after the first {MAX_ROWS} of this file are not indexed]"
        ));
    }

    fn flush(&mut self) {
        if !self.lines.is_empty() {
            let last = self.unit_start + self.lines.len() as u32 - 1;
            self.units.push(unit(
                self.name,
                self.group,
                self.unit_start,
                last,
                &self.heading,
                &self.lines,
                &mut self.line,
            ));
            self.lines.clear();
        }
    }
}

fn sheet_notice(sheet: &str, group: u32, line: &mut u32, notice: &str) -> Unit {
    let unit = Unit {
        loc: format!("sheet {sheet}"),
        page: None,
        line_first: Some(*line),
        line_last: Some(*line),
        heading: sheet.to_string(),
        group: Some(group),
        text: format!("[sheet {sheet} {notice}]"),
    };
    *line += 1;
    unit
}

fn unit(
    sheet: &str,
    group: u32,
    first: u32,
    last: u32,
    heading: &str,
    lines: &[String],
    line: &mut u32,
) -> Unit {
    let count = lines.len() as u32;
    let unit = Unit {
        loc: format!("sheet {sheet}, rows {first}-{last}"),
        page: None,
        line_first: Some(*line),
        line_last: Some(*line + count - 1),
        heading: heading.to_string(),
        // A sheet is chunked apart from the others.
        group: Some(group),
        text: lines.join("\n"),
    };
    *line += count;
    unit
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::extract::office::tests::zip_of;

    /// A small XLSX: two sheets, shared strings, a number, a date (style 1 is a date format) and
    /// an empty row in the middle.
    pub fn sample_xlsx() -> Vec<u8> {
        xlsx_with(None)
    }

    /// [`sample_xlsx`], its second sheet's XML replaced when `staff` is given (left out when empty).
    fn xlsx_with(staff: Option<&str>) -> Vec<u8> {
        let workbook = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/><sheet name="Staff" sheetId="2" r:id="rId2"/></sheets></workbook>"#;
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
        let strings = r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Item</t></si><si><t>Cost</t></si><si><t>Due</t></si><si><t>Servo batch</t></si><si><t>Name</t></si><si><t>Ingrid Berg</t></si></sst>"#;
        let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#;
        let sheet1 = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
            <row r="2"><c r="B2" t="s"><v>0</v></c><c r="C2" t="s"><v>1</v></c><c r="D2" t="s"><v>2</v></c></row>
            <row r="3"><c r="B3" t="s"><v>3</v></c><c r="C3"><v>1490</v></c><c r="D3" s="1"><v>45730</v></c></row>
            <row r="5"><c r="B5" t="inlineStr"><is><t>Gripper</t></is></c><c r="C5"><v>12.5</v></c></row>
            </sheetData></worksheet>"#;
        let sheet2 = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>4</v></c></row><row r="2"><c r="A2" t="s"><v>5</v></c></row></sheetData></worksheet>"#;
        let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#;
        let root_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
        let parts = [
            ("[Content_Types].xml", types),
            ("_rels/.rels", root_rels),
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/sharedStrings.xml", strings),
            ("xl/styles.xml", styles),
            ("xl/worksheets/sheet1.xml", sheet1),
            ("xl/worksheets/sheet2.xml", staff.unwrap_or(sheet2)),
        ];
        // An empty part is left out of the archive.
        let parts: Vec<_> = parts
            .into_iter()
            .filter(|(_, xml)| !xml.is_empty())
            .collect();
        zip_of(&parts)
    }

    #[test]
    fn a_sheet_that_cannot_be_read_is_said_so() {
        // The workbook names a sheet whose part is missing from the archive.
        let staff = "";
        let units = sheets(&xlsx_with(Some(staff))).unwrap();
        assert_eq!(units.len(), 2, "{units:#?}");
        assert_eq!(units[1].loc, "sheet Staff");
        assert!(
            units[1].text.starts_with("[sheet Staff could not be read"),
            "{}",
            units[1].text
        );
        assert_eq!(
            (units[1].line_first, units[1].line_last),
            (Some(5), Some(5))
        );
    }

    #[test]
    fn each_sheet_is_read_like_a_table_in_its_own_rows() {
        let units = sheets(&sample_xlsx()).unwrap();
        let got: Vec<(&str, &str)> = units
            .iter()
            .map(|u| (u.loc.as_str(), u.heading.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("sheet Budget, rows 2-5", "Budget > Item, Cost, Due"),
                ("sheet Staff, rows 1-2", "Staff > Name")
            ],
            "{units:#?}"
        );
        let lines: Vec<&str> = units[0].text.split('\n').collect();
        assert_eq!(
            lines,
            [
                "Item, Cost, Due",
                "Item: Servo batch, Cost: 1490, Due: 2025-03-14",
                "",
                "Item: Gripper, Cost: 12.5"
            ]
        );
        assert_eq!(
            (units[1].line_first, units[1].line_last),
            (Some(5), Some(6)),
            "one line numbering across sheets"
        );
        assert!(sheets(b"PK\x03\x04 not a workbook").is_err());
    }
}
