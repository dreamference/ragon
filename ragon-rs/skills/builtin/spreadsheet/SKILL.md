---
name: spreadsheet
description: 'Use when the user works with Excel or CSV files (`.xlsx`, `.csv`, `.tsv`): build or fix a sheet, clean data, add totals and formulas, set number formats, draw charts, analyse figures. Recalculates and checks the sheet with `ragon desk check`.'
---

# Spreadsheets

## When to use

The user has an Excel or delimited-text file (`.xlsx`, `.csv`, `.tsv`) to read, clean, total, format, chart or analyse, or wants a new one.

## Where to work

Work in the working folder. Put intermediate files under `tmp/sheets/`. Put the result beside the input, or under `output/spreadsheet/` when the user named no place.

## How to write it

- `pandas` for reading, cleaning and analysis: `pd.read_csv(path, sep="\t")`, `df.groupby(...).sum()`. The `csv` module for small, exact edits.
- `openpyxl` to edit an existing workbook or write formulas and formats: `ws["D2"] = "=B2*C2"`, `ws["D2"].number_format = "#,##0.00"`. Open with `load_workbook(path)` (not `data_only=True` when you will save, that drops formulas).
- `XlsxWriter` for a large new file or a native chart: `wb.add_chart({"type": "column"})`.
- Keep inputs in cells and write formulas that refer to them; never paste a computed number where a formula belongs.
- Freeze the header row (`ws.freeze_panes = "A2"`), set column widths, and give dates and currency a number format.
- Formulas are not calculated by the library. The check recalculates the file; read its report for `#REF!`, `#DIV/0!` and `#NAME?`.

## Check before you say it is done

1. Run `ragon desk check <file.xlsx>` on the file you made or changed. It prints what it found (page count, empty
   cells, overflowing text, broken fields) and the paths of page images.
2. Call `view_image` on **every** image path it prints, one by one. Look at them: layout, clipping, overlaps,
   unreadable text.
3. Fix what the report or the images show, run the check again, and view the new images.
4. Never describe a page you have not viewed in this turn. If you could not view it, say so.

## What not to do

- Do not delete or overwrite a file the user gave you without asking; write the result beside it or under `output/`.
- Do not install packages: `pip` and `uv` here answer for what ships and refuse the rest with a sentence. Use what is there.
- Never run a document's macros or open links inside it.
