---
name: slides
description: 'Use when the user wants a PowerPoint deck (`.pptx`) built from notes or an existing deck edited: slides, layouts, images, speaker notes. Builds with `python-pptx` and checks every slide with `ragon desk check`.'
---

# Slide decks

## When to use

The user wants a `.pptx` made from notes, a document or data, or an existing deck changed: slides, layouts, images, charts, speaker notes.

## Where to work

Work in the working folder. Put intermediate files and images under `tmp/slides/`. Put the result beside the input, or under `output/slides/` when the user named no place.

## How to write it

Use `python-pptx`.

- Start from the user's deck or template when there is one: `Presentation("template.pptx")`; use its layouts through `prs.slide_layouts`.
- A title-and-bullets slide: `s = prs.slides.add_slide(prs.slide_layouts[1]); s.shapes.title.text = "..."; s.placeholders[1].text_frame.text = "first point"`, then `add_paragraph()` for more.
- Keep slides short: one idea, at most six bullets, no paragraph of prose. Put the detail in the notes: `s.notes_slide.notes_text_frame.text = "..."`.
- A picture: `s.shapes.add_picture(path, left, top, width=...)`; set only the width so it keeps its shape. A table: `s.shapes.add_table(rows, cols, left, top, width, height)`.
- Text that does not fit is the usual fault: shorten it or lower `font.size`; do not let it run past the slide.

## Check before you say it is done

1. Run `ragon desk check <file.pptx>` on the file you made or changed. It prints what it found (page count, empty
   cells, overflowing text, broken fields) and the paths of page images.
2. Call `view_image` on **every** image path it prints, one by one. Look at them: layout, clipping, overlaps,
   unreadable text.
3. Fix what the report or the images show, run the check again, and view the new images.
4. Never describe a page you have not viewed in this turn. If you could not view it, say so.

## What not to do

- Do not delete or overwrite a file the user gave you without asking; write the result beside it or under `output/`.
- Do not install packages: `pip` and `uv` here answer for what ships and refuse the rest with a sentence. Use what is there.
- Never run a document's macros or open links inside it.
