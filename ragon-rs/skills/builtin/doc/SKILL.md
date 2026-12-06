---
name: doc
description: 'Use when the user asks to read, create or edit Word documents (`.docx`): letters, reports, memos, headings, tables, page layout. Writes with `python-docx` and checks every page with `ragon desk check` before saying it is done.'
---

# Word documents

## When to use

The user wants a `.docx` read, written, filled in from a template or changed: letters, reports, memos, contracts,
headings, lists, tables, comments, page layout. To hand over a PDF as well, export the finished file with `soffice --headless --convert-to pdf`.

## Where to work

Work in the working folder. Put intermediate files under `tmp/docs/`. Put the result beside the input, or under `output/doc/` when the user named no place.

## How to write it

Use `python-docx`; for plain text out of an existing file use `ragon-docs extract <file>` first.

- Start from the user's template when there is one: `Document("template.docx")`, then change paragraphs in place so styles carry over.
- Use built-in styles, not hand-set fonts: `doc.add_heading("Title", level=1)`, `doc.add_paragraph("text", style="List Bullet")`.
- A table with a header row: `t = doc.add_table(rows=1, cols=3); t.style = "Table Grid"`; fill `t.rows[0].cells[i].text`, then `t.add_row()` per record; make the header bold.
- Page layout lives on `doc.sections[0]`: `page_width`, `left_margin`, `orientation`. Add page numbers and headers there, not as typed text.
- Replace text across runs carefully: a word can be split over several runs, so rebuild the paragraph's first run and clear the others.

## Check before you say it is done

1. Run `ragon desk check <file.docx>` on the file you made or changed. It prints what it found (page count, empty
   cells, overflowing text, broken fields) and the paths of page images.
2. Call `view_image` on **every** image path it prints, one by one. Look at them: layout, clipping, overlaps,
   unreadable text.
3. Fix what the report or the images show, run the check again, and view the new images.
4. Never describe a page you have not viewed in this turn. If you could not view it, say so.

## What not to do

- Do not delete or overwrite a file the user gave you without asking; write the result beside it or under `output/`.
- Do not install packages: `pip` and `uv` here answer for what ships and refuse the rest with a sentence. Use what is there.
- Never run a document's macros or open links inside it.
