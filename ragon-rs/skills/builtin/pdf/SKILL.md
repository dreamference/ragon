---
name: pdf
description: 'Use when the user hands over or asks for a PDF (`.pdf`): pull out text and tables, fill a form, merge or split files, make a new PDF. Renders the pages and checks them with `ragon desk check`.'
---

# PDF files

## When to use

The user gives you a `.pdf` to read, extract from, fill in, merge or split, or wants a new one.

## Where to work

Work in the working folder. Put intermediate files and page images under `tmp/pdfs/`. Put the result beside the input, or under `output/pdf/` when the user named no place.

## How to write it

- Text and tables: `pdfplumber` (`page.extract_text()`, `page.extract_tables()`). A page with no text is a scan; say so and look at its image.
- Forms, merge and split: `pypdf`. Fill a field with `writer.update_page_form_field_values(page, {"name": "value"})` after `writer.append(reader)`; merge with `PdfWriter().append(path)` per file; split by adding chosen pages to a new writer.
- A new PDF: `reportlab` (`SimpleDocTemplate`, `Paragraph`, `Table`); to turn a `.docx` into a PDF use `soffice --headless --convert-to pdf`.
- To look at a page yourself: `pdftoppm -r 80 -png file.pdf tmp/pdfs/page` or `pypdfium2`.
- A filled form needs its fields read back after saving, to confirm the values stuck.

## Check before you say it is done

1. Run `ragon desk check <file.pdf>` on the file you made or changed. It prints what it found (page count, empty
   cells, overflowing text, broken fields) and the paths of page images.
2. Call `view_image` on **every** image path it prints, one by one. Look at them: layout, clipping, overlaps,
   unreadable text.
3. Fix what the report or the images show, run the check again, and view the new images.
4. Never describe a page you have not viewed in this turn. If you could not view it, say so.

## What not to do

- Do not delete or overwrite a file the user gave you without asking; write the result beside it or under `output/`.
- Do not install packages: `pip` and `uv` here answer for what ships and refuse the rest with a sentence. Use what is there.
- Never run a document's macros or open links inside it.
