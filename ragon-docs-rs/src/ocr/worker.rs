//! `ragon-docs ocr-worker <jobs.jsonl> <out.jsonl>` (spec §20): the scanned pages of PDFs and the
//! images of a collection read by OCR, inside the OCR scope's sandbox (no network, the home
//! hidden, the collection read-only, a 2 GiB cap) with a per-page time limit enforced from
//! outside (`index::ocr_all`).
//!
//! Per document: `start`, then `progress` after each page, then `ocr` with the pages' units and
//! confidences, or `ocrfailed` with the reason. A document's pages are read one at a time, from
//! the first that has no text layer, at most `max_pages` of them. In a test build under
//! `RAGON_DOCS_TEST_OCR=fake` no model is loaded: each page reads as a fixed sentence naming it, for the
//! tests of the plumbing.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::discover::Kind;
use crate::extract::{Event, Unit};

/// What the units of a page read by OCR are headed with (the model sees it as the section).
pub const OCR_HEADING: &str = "scanned page (OCR)";
/// The locator of an image's text.
pub const IMAGE_LOC: &str = "image";

/// One document whose pages need OCR.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrJob {
    pub id: i64,
    pub path: PathBuf,
    pub kind: Kind,
    /// The pages to read (1-based), already capped.
    pub pages: Vec<u32>,
}

/// One page read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrPage {
    pub page: u32,
    pub confidence: f32,
    pub route: String,
    pub lines: usize,
}

/// A document's OCR.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OcrResult {
    /// One unit per page that had text (`p.7`, or `image`).
    pub units: Vec<Unit>,
    pub pages: Vec<OcrPage>,
}

fn unit(kind: Kind, page: u32, text: String) -> Unit {
    let loc = if kind == Kind::Image {
        IMAGE_LOC.to_string()
    } else {
        format!("p.{page}")
    };
    Unit {
        loc,
        page: Some(page),
        line_first: None,
        line_last: None,
        heading: OCR_HEADING.to_string(),
        group: None,
        text,
    }
}

/// The OCR worker's main loop.
pub fn worker(
    jobs: &Path,
    out: &Path,
    lib_dir: &Path,
    ocr_dir: &Path,
    threads: usize,
) -> Result<()> {
    let jobs: Vec<OcrJob> = std::io::BufReader::new(std::fs::File::open(jobs)?)
        .lines()
        .map_while(|l| l.ok())
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect();
    let mut sink = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out)?;
    let emit = |event: &Event| -> Result<()> {
        writeln!(sink, "{}", serde_json::to_string(event)?)?;
        sink.flush()?;
        Ok(())
    };
    read_jobs(jobs, lib_dir, ocr_dir, threads, emit)
}

fn read_jobs(
    jobs: Vec<OcrJob>,
    lib_dir: &Path,
    ocr_dir: &Path,
    threads: usize,
    mut emit: impl FnMut(&Event) -> Result<()>,
) -> Result<()> {
    let fake = crate::controls::fake_ocr();
    let mut engine = None;
    let mut pdfium = None;
    for job in jobs {
        // Runtime failures stop the phase with no document in progress.
        if !fake && job.kind == Kind::Pdf && pdfium.is_none() {
            pdfium = Some(crate::extract::pdf::Pdf::load(lib_dir)?);
        }
        if !fake && matches!(job.kind, Kind::Image | Kind::Pdf) && engine.is_none() {
            engine = Some(super::Ocr::load(lib_dir, ocr_dir, threads)?);
        }
        emit(&Event::Start { id: job.id })?;
        let mut result = OcrResult::default();
        let outcome = (|| -> Result<()> {
            let mut read =
                |page: u32, img: &super::image::Image, result: &mut OcrResult| -> Result<()> {
                    let text = if fake {
                        let name = job
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        super::PageText {
                            lines: vec![super::Line {
                                text: format!("Recognised text of {name} page {page}"),
                                score: 0.9,
                            }],
                            confidence: 0.9,
                            route: "fake".into(),
                            tesseract_script: None,
                        }
                    } else {
                        engine
                            .as_mut()
                            .context("OCR engine unavailable")?
                            .read_page(img)?
                    };
                    emit(&Event::Progress { id: job.id })?;
                    let joined = text.text();
                    result.pages.push(OcrPage {
                        page,
                        confidence: text.confidence,
                        route: text.route.clone(),
                        lines: text.lines.len(),
                    });
                    if !joined.trim().is_empty() {
                        result.units.push(unit(job.kind, page, joined));
                    }
                    Ok(())
                };
            match job.kind {
                Kind::Image => {
                    let img = if fake {
                        super::image::Image::new(1, 1)
                    } else {
                        super::decode_image(&std::fs::read(&job.path)?)?
                    };
                    read(1, &img, &mut result)?;
                }
                Kind::Pdf => {
                    if fake {
                        for &page in &job.pages {
                            read(page, &super::image::Image::new(1, 1), &mut result)?;
                        }
                    } else {
                        let pdf = pdfium.as_ref().context("PDFium unavailable")?;
                        let mut each = |page: u32, w: usize, h: usize, gray: &[u8]| -> Result<()> {
                            read(
                                page,
                                &super::image::Image::from_gray(w, h, gray),
                                &mut result,
                            )?;
                            Ok(())
                        };
                        pdf.render_gray(
                            crate::extract::pdf::Source::Path(&job.path),
                            &job.pages,
                            &mut each,
                        )?;
                    }
                }
                other => anyhow::bail!("{} files are not read by OCR", other.as_str()),
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => emit(&Event::Ocr { id: job.id, result })?,
            Err(error) if error.is::<super::ModelOpenFailed>() => {
                emit(&Event::OcrUnavailable { id: job.id })?;
                return Err(error);
            }
            Err(error) => emit(&Event::OcrFailed {
                id: job.id,
                error: format!("{error:#}"),
            })?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_pdfium_leaves_documents_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = dir.path().join("jobs.jsonl");
        let out = dir.path().join("out.jsonl");
        let job = OcrJob {
            id: 1,
            path: dir.path().join("scan.pdf"),
            kind: Kind::Pdf,
            pages: vec![1],
        };
        std::fs::write(&job.path, b"%PDF-1.4\n").unwrap();
        std::fs::write(&jobs, format!("{}\n", serde_json::to_string(&job).unwrap())).unwrap();

        let result = worker(&jobs, &out, dir.path(), dir.path(), 1);
        assert!(result.is_err(), "initialization must fail the worker");
        assert!(
            std::fs::read_to_string(&out).unwrap().is_empty(),
            "initialization must fail before the document starts"
        );
    }

    /// `dir` with a link to each of `files` in `from`.
    #[cfg(unix)]
    fn linked(from: &Path, dir: PathBuf, files: &[&str]) -> PathBuf {
        for file in files {
            let at = dir.join(file);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(from.join(file), at).unwrap();
        }
        dir
    }

    fn run_jobs(dir: &Path, jobs: &[OcrJob], lib: &Path, ocr: &Path) -> (Result<()>, Vec<Event>) {
        let (list, out) = (dir.join("jobs.jsonl"), dir.join("out.jsonl"));
        let lines: Vec<String> = jobs
            .iter()
            .map(|j| serde_json::to_string(j).unwrap())
            .collect();
        std::fs::write(&list, lines.join("\n")).unwrap();
        let _ = std::fs::remove_file(&out);
        let result = worker(&list, &out, lib, ocr, 1);
        let events = std::fs::read_to_string(&out)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (result, events)
    }

    // Only with `RAGON_DOCS_LIB_DIR` and `RAGON_DOCS_OCR_DIR` naming installed copies.
    #[cfg(unix)]
    #[test]
    fn an_ocr_engine_that_does_not_load_leaves_scans_waiting() {
        let (Some(lib), Some(ocr)) = (
            std::env::var_os("RAGON_DOCS_LIB_DIR").map(PathBuf::from),
            std::env::var_os("RAGON_DOCS_OCR_DIR").map(PathBuf::from),
        ) else {
            eprintln!("skipped: set RAGON_DOCS_LIB_DIR and RAGON_DOCS_OCR_DIR");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let scan = dir.path().join("scan.png");
        ::image::GrayImage::from_pixel(200, 60, ::image::Luma([255]))
            .save(&scan)
            .unwrap();
        let image = OcrJob {
            id: 1,
            path: scan,
            kind: Kind::Image,
            pages: vec![1],
        };
        // One model cut short, the others as installed: the detector, which every page needs, and
        // the recogniser, which a blank page never reaches.
        for cut in [super::super::DET_V6, super::super::REC_V6] {
            let others: Vec<&str> = super::super::MODEL_FILES
                .into_iter()
                .filter(|f| *f != cut)
                .collect();
            let broken = linked(&ocr, dir.path().join(cut.replace('.', "-")), &others);
            let whole = std::fs::read(ocr.join(cut)).unwrap();
            std::fs::write(broken.join(cut), &whole[..1000]).unwrap();

            let (result, events) =
                run_jobs(dir.path(), std::slice::from_ref(&image), &lib, &broken);
            assert!(
                events.is_empty(),
                "{cut}: no document may be started: {events:?}"
            );
            assert!(result.is_err(), "{cut}: the worker must fail");
        }

        let (result, events) = run_jobs(dir.path(), std::slice::from_ref(&image), &lib, &ocr);
        result.unwrap();
        assert!(
            matches!(events.last(), Some(Event::Ocr { id: 1, .. })),
            "{events:?}"
        );

        // PDFium missing when a PDF follows an image: the image is read, the PDF keeps waiting.
        let without = linked(
            &lib,
            dir.path().join("lib"),
            &["libonnxruntime.so", "libtesseract.so.5", "liblept.so.5"],
        );
        let pdf = OcrJob {
            id: 2,
            path: dir.path().join("scan.pdf"),
            kind: Kind::Pdf,
            pages: vec![1],
        };
        let (result, events) = run_jobs(dir.path(), &[image, pdf], &without, &ocr);
        assert!(result.is_err());
        assert!(
            matches!(events.last(), Some(Event::Ocr { id: 1, .. })),
            "{events:?}"
        );
        assert!(!events
            .iter()
            .any(|e| matches!(e, Event::Start { id: 2 } | Event::OcrFailed { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn detector_removed_after_start_leaves_the_scan_waiting() {
        let (Some(lib), Some(ocr)) = (
            std::env::var_os("RAGON_DOCS_LIB_DIR").map(PathBuf::from),
            std::env::var_os("RAGON_DOCS_OCR_DIR").map(PathBuf::from),
        ) else {
            eprintln!("skipped: set RAGON_DOCS_LIB_DIR and RAGON_DOCS_OCR_DIR");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let models = linked(&ocr, dir.path().join("ocr"), &super::super::MODEL_FILES);
        let detector = models.join(super::super::DET_V6);
        let path = dir.path().join("scan.png");
        ::image::GrayImage::from_pixel(200, 60, ::image::Luma([255]))
            .save(&path)
            .unwrap();
        let job = OcrJob {
            id: 1,
            path,
            kind: Kind::Image,
            pages: vec![1],
        };

        let mut events = Vec::new();
        // Remove only the fixture's link after preflight, before the page opens its detector.
        let result = read_jobs(vec![job.clone()], &lib, &models, 1, |event| {
            if matches!(event, Event::Start { id: 1 }) {
                std::fs::remove_file(&detector)?;
            }
            events.push(serde_json::to_string(event)?);
            Ok(())
        });
        let events: Vec<Event> = events
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            matches!(events.first(), Some(Event::Start { id: 1 })),
            "{events:?}"
        );
        assert!(
            events.iter().all(|event| event.finished().is_none()),
            "{events:?}"
        );
        assert!(result.is_err(), "a missing detector must stop the worker");
        assert!(
            matches!(events.last(), Some(Event::OcrUnavailable { id: 1 })),
            "{events:?}"
        );

        std::os::unix::fs::symlink(ocr.join(super::super::DET_V6), detector).unwrap();
        let (result, events) = run_jobs(dir.path(), &[job], &lib, &models);
        result.unwrap();
        assert!(
            matches!(events.last(), Some(Event::Ocr { id: 1, .. })),
            "{events:?}"
        );
    }

    #[test]
    fn unit_locators_distinguish_images_from_pdf_pages_and_non_ocr_kinds_fail() {
        let img_unit = unit(Kind::Image, 1, "hello".into());
        assert_eq!(
            (
                img_unit.loc.as_str(),
                img_unit.page,
                img_unit.heading.as_str()
            ),
            (IMAGE_LOC, Some(1), OCR_HEADING)
        );
        let pdf_unit = unit(Kind::Pdf, 7, "page seven".into());
        assert_eq!((pdf_unit.loc.as_str(), pdf_unit.page), ("p.7", Some(7)));

        let dir = tempfile::tempdir().unwrap();
        let jobs = dir.path().join("jobs.jsonl");
        let out = dir.path().join("out.jsonl");
        let bad_job = OcrJob {
            id: 9,
            path: dir.path().join("a.md"),
            kind: Kind::Markdown,
            pages: vec![1],
        };
        std::fs::write(
            &jobs,
            format!("{}\n", serde_json::to_string(&bad_job).unwrap()),
        )
        .unwrap();
        worker(&jobs, &out, dir.path(), dir.path(), 1).unwrap();
        let events: Vec<Event> = std::fs::read_to_string(&out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[0], Event::Start { id: 9 }));
        assert!(
            matches!(&events[1], Event::OcrFailed { id: 9, error } if error.contains("markdown files are not read by OCR"))
        );
    }
}
