use anyhow::Result;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use tracing::{debug, info, warn};

use super::ocr;
use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

const DEFAULT_OCR_MIN_TEXT_CHARS: usize = 40;
const DEFAULT_OCR_RENDER_SCALE: f32 = 2.0;
const MAX_OCR_RENDER_DIMENSION: f32 = 2600.0;
const MAX_OCR_RENDER_PIXELS: f32 = 6_000_000.0;

#[derive(Debug, Clone, Copy)]
struct PdfOcrOptions {
    enabled: bool,
    /// Lazy/overridable Tesseract availability. `None` probes the configured
    /// binary only when a sparse page actually needs OCR.
    available: Option<bool>,
    min_text_chars: usize,
    render_scale: f32,
}

impl PdfOcrOptions {
    fn from_env() -> Self {
        let enabled = ocr::env_bool("OCR_ENABLED", true);
        Self {
            enabled,
            available: None,
            min_text_chars: ocr::env_parsed(
                "OCR_MIN_PDF_TEXT_CHARS",
                DEFAULT_OCR_MIN_TEXT_CHARS,
            )
            .clamp(0, 100_000),
            render_scale: ocr::env_parsed("OCR_PDF_RENDER_SCALE", DEFAULT_OCR_RENDER_SCALE)
                .clamp(0.5, 4.0),
        }
    }
}

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let options = PdfOcrOptions::from_env();
    extract_with_ocr(bytes, options, |_, png_bytes| {
        ocr::ocr_image_bytes(png_bytes, "png")
    })
}

/// Extract a PDF, falling back to rendering and OCR-ing pages whose embedded
/// text layer is missing or too sparse to be searchable.
///
/// OCR is attempted only for sparse pages, preserving embedded text on normal
/// pages. Page labels/indexes stay 1-based so citations keep pointing to the
/// right PDF page.
fn extract_with_ocr<F>(
    bytes: &[u8],
    options: PdfOcrOptions,
    mut ocr_page: F,
) -> Result<ExtractedDocument>
where
    F: FnMut(usize, &[u8]) -> Option<String>,
{
    let (embedded_pages, combined_fallback) =
        match pdf_extract::extract_text_from_mem_by_pages(bytes) {
            Ok(pages) => (pages, None),
            Err(_) => match pdf_extract::extract_text_from_mem(bytes) {
                Ok(full_text) => (Vec::new(), Some(full_text)),
                Err(e) => {
                    debug!(error = %e, "pdf-extract failed; trying OCR rendering fallback");
                    (Vec::new(), None)
                }
            },
        };

    let sparse = embedded_pages.is_empty()
        || !all_embedded_sufficient(&embedded_pages, options.min_text_chars);
    let ocr_available = if options.enabled && sparse {
        options.available.unwrap_or_else(ocr::is_available)
    } else {
        options.available.unwrap_or(options.enabled)
    };
    let needs_ocr = ocr_available && sparse;

    let hayro_pdf = if needs_ocr {
        match Pdf::new(bytes.to_vec()) {
            Ok(pdf) => Some(pdf),
            Err(e) => {
                debug!(error = %e, "PDF could not be opened for OCR rendering");
                None
            }
        }
    } else {
        None
    };

    let hayro_page_count = hayro_pdf.as_ref().map(|pdf| pdf.pages().len()).unwrap_or(0);
    let page_count = hayro_page_count.max(embedded_pages.len());
    let multiple_pages = page_count > 1;
    let mut sections = Vec::new();
    let mut ocr_pages_used = 0usize;

    if page_count > 0 {
        let interpreter_settings = InterpreterSettings::default();
        let render_settings = RenderSettings::default();
        let cache = hayro_pdf.as_ref().map(|_| RenderCache::new());

        for idx in 0..page_count {
            let embedded = embedded_pages.get(idx).map(String::as_str).unwrap_or("");
            let embedded_chars = searchable_char_count(embedded);

            let mut chosen_text: Option<String> = if embedded_chars > 0 {
                Some(embedded.to_string())
            } else {
                None
            };

            if ocr_available
                && embedded_chars < options.min_text_chars
                && let (Some(pdf), Some(cache)) = (hayro_pdf.as_ref(), cache.as_ref())
                && let Some(png_bytes) = render_page_png(
                    pdf,
                    idx,
                    cache,
                    &interpreter_settings,
                    &render_settings,
                    options.render_scale,
                )
                && let Some(ocr_text) = ocr_page(idx, &png_bytes)
            {
                let ocr_text = ocr_text.trim().to_string();
                if is_meaningful_ocr_text(&ocr_text)
                    && searchable_char_count(&ocr_text) > embedded_chars
                {
                    chosen_text = Some(ocr_text);
                    ocr_pages_used += 1;
                }
            }

            let Some(text) = chosen_text else {
                continue;
            };
            let blocks = text_to_blocks(&text);
            if blocks.is_empty() {
                continue;
            }

            let page_num = idx + 1;
            let (label, section_index) = if multiple_pages {
                (Some(format!("Page {}", page_num)), Some(page_num))
            } else {
                (Some("Page 1".to_string()), Some(page_num))
            };
            sections.push(DocumentSection::new(label, section_index, blocks));
        }
    }

    if ocr_pages_used > 0 {
        info!(
            pages = page_count,
            ocr_pages = ocr_pages_used,
            "PDF OCR fallback recovered page text"
        );
    }

    if sections.is_empty() {
        if let Some(full_text) = combined_fallback {
            let blocks = text_to_blocks(&full_text);
            if !blocks.is_empty() {
                sections.push(DocumentSection::new(
                    Some("PDF".to_string()),
                    None,
                    blocks,
                ));
            }
        }
    }

    if sections.is_empty() {
        if !options.enabled {
            anyhow::bail!(
                "No extractable text found in PDF (OCR fallback is disabled; set OCR_ENABLED=true and install Tesseract or set TESSERACT_BIN)"
            );
        }
        if !ocr_available {
            anyhow::bail!(
                "No extractable text found in PDF (OCR fallback is unavailable; install Tesseract or set TESSERACT_BIN)"
            );
        }
        anyhow::bail!(
            "No extractable text found in PDF (embedded text was empty and OCR produced no text; install Tesseract or set TESSERACT_BIN)"
        );
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Pdf,
        title: None,
        sections,
    })
}

fn searchable_char_count(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

fn is_meaningful_ocr_text(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric())
}

fn has_sufficient_text(text: &str, min_text_chars: usize) -> bool {
    searchable_char_count(text) >= min_text_chars
}

fn all_embedded_sufficient(pages: &[String], min_text_chars: usize) -> bool {
    !pages.is_empty() && pages.iter().all(|p| has_sufficient_text(p, min_text_chars))
}

fn clamped_render_scale(width: f32, height: f32, requested: f32) -> f32 {
    let requested = requested.clamp(0.5, 4.0);
    if width <= 0.0 || height <= 0.0 {
        return requested;
    }
    let max_dimension_scale =
        (MAX_OCR_RENDER_DIMENSION / width.max(height)).max(0.25);
    let max_pixel_scale = (MAX_OCR_RENDER_PIXELS / (width * height))
        .sqrt()
        .max(0.25);
    requested.min(max_dimension_scale).min(max_pixel_scale).max(0.25)
}

fn render_page_png<'a>(
    pdf: &'a Pdf,
    page_index: usize,
    cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    requested_scale: f32,
) -> Option<Vec<u8>> {
    let page = pdf.pages().get(page_index)?;
    let (width, height) = page.render_dimensions();
    let scale = clamped_render_scale(width, height, requested_scale);
    let pixmap = render(
        page,
        cache,
        interpreter_settings,
        render_settings,
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    match pixmap.into_png() {
        Ok(png) => Some(png),
        Err(e) => {
            warn!(page = page_index + 1, error = %e, "Failed to encode rendered PDF page for OCR");
            None
        }
    }
}

/// Convert raw PDF page text into structured ContentBlocks using conservative heuristics.
fn text_to_blocks(text: &str) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    let mut current_lines: Vec<String> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();

        if line.is_empty() {
            flush_block(&mut current_lines, &mut blocks);
            continue;
        }

        if is_list_item(line) {
            flush_block(&mut current_lines, &mut blocks);
            blocks.push(ContentBlock::ListItem {
                level: 0,
                marker: None,
                text: line.to_string(),
            });
            continue;
        }

        if is_heading(line) {
            flush_block(&mut current_lines, &mut blocks);
            blocks.push(ContentBlock::Heading {
                level: 2,
                text: line.to_string(),
            });
            continue;
        }

        current_lines.push(line.to_string());
    }

    flush_block(&mut current_lines, &mut blocks);

    blocks
}

fn flush_block(lines: &mut Vec<String>, blocks: &mut Vec<ContentBlock>) {
    if lines.is_empty() {
        return;
    }

    // Repair soft line-wrap hyphenations (e.g. "distribu-\nted" -> "distributed").
    let mut joined = String::new();
    for line in lines.drain(..) {
        if joined.ends_with('-')
            && !joined.ends_with(" -")
            && line.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        {
            joined.pop();
            joined.push_str(&line);
        } else {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(&line);
        }
    }

    let text = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.is_empty() {
        blocks.push(ContentBlock::Paragraph(text));
    }
}

/// Conservative heading detection: only strongly uppercase, relatively short lines.
fn is_heading(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();

    if words.is_empty() || words.len() > 12 || text.chars().count() > 100 {
        return false;
    }

    if text.ends_with('.') || text.ends_with('?') || text.ends_with('!') {
        return false;
    }

    let alphabetic = text.chars().filter(|c| c.is_alphabetic()).count();
    let uppercase = text
        .chars()
        .filter(|c| c.is_alphabetic() && c.is_uppercase())
        .count();

    alphabetic >= 3 && uppercase as f64 / alphabetic as f64 >= 0.85
}

/// Recognize common bullet and numbered list prefixes.
fn is_list_item(text: &str) -> bool {
    let trimmed = text.trim_start();

    if trimmed.starts_with('•')
        || trimmed.starts_with('●')
        || trimmed.starts_with('▪')
        || trimmed.starts_with('➢')
        || trimmed.starts_with('❖')
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("– ")
        || trimmed.starts_with("— ")
    {
        return true;
    }

    // Examples: (1), (2), 1), 2), 1., 2.
    let without_prefix = trimmed
        .strip_prefix('(')
        .and_then(|s| s.split_once(')'))
        .map(|(_, rest)| rest)
        .or_else(|| {
            let digit_count = trimmed
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .count();

            if digit_count == 0 {
                return None;
            }

            let suffix = &trimmed[digit_count..];

            if suffix.starts_with(") ") || suffix.starts_with(". ") {
                Some(&suffix[2..])
            } else {
                None
            }
        });

    without_prefix.is_some_and(|rest| !rest.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Document, Object, Stream};

    fn build_pdf(pages: &[&str]) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });

        let mut page_ids = Vec::new();
        for text in pages {
            let content = if text.is_empty() {
                String::new()
            } else {
                format!("BT /F1 12 Tf 72 720 Td ({}) Tj ET", escape_pdf(text))
            };
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Contents" => content_id,
                "Resources" => resources_id,
            });
            page_ids.push(page_id);
        }

        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => page_ids
                    .iter()
                    .map(|id| Object::Reference(*id))
                    .collect::<Vec<_>>(),
                "Count" => page_ids.len() as i64,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).expect("save test pdf");
        bytes
    }

    fn escape_pdf(text: &str) -> String {
        text.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    }

    fn options(enabled: bool, min_text_chars: usize) -> PdfOcrOptions {
        PdfOcrOptions {
            enabled,
            available: Some(enabled),
            min_text_chars,
            render_scale: 2.0,
        }
    }

    fn section_text(doc: &ExtractedDocument) -> String {
        doc.sections
            .iter()
            .flat_map(|s| s.blocks.iter())
            .map(|b| match b {
                ContentBlock::Heading { text, .. } => text.clone(),
                ContentBlock::Paragraph(text) => text.clone(),
                ContentBlock::ListItem { text, .. } => text.clone(),
                ContentBlock::Table { headers, rows } => {
                    format!("{:?} {:?}", headers, rows)
                }
                ContentBlock::CodeBlock { code, .. } => code.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn embedded_text_pdf_skips_ocr() {
        let pdf = build_pdf(&["Normal embedded paragraph text with plenty of searchable characters for retrieval."]);
        let mut ocr_calls = 0usize;
        let doc = extract_with_ocr(&pdf, options(true, 40), |_, _| {
            ocr_calls += 1;
            Some("unexpected OCR".to_string())
        })
        .expect("extract text pdf");

        assert_eq!(ocr_calls, 0);
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].label.as_deref(), Some("Page 1"));
        assert_eq!(doc.sections[0].index, Some(1));
        assert!(section_text(&doc).contains("Normal embedded paragraph text"));
    }

    #[test]
    fn scanned_empty_page_is_rendered_and_ocred() {
        let pdf = build_pdf(&[""]);
        let mut seen = Vec::new();
        let doc = extract_with_ocr(&pdf, options(true, 40), |page_idx, png| {
            seen.push(page_idx);
            assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
            assert_eq!(png_dimensions(png), (1224, 1584));
            Some(
                "SCANNED LECTURE HEADING\n\nOptical character recognition recovered this scanned paragraph."
                    .to_string(),
            )
        })
        .expect("extract scanned pdf");

        assert_eq!(seen, vec![0]);
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].label.as_deref(), Some("Page 1"));
        assert!(doc.sections[0].blocks.iter().any(|b| matches!(
            b,
            ContentBlock::Heading { text, .. } if text == "SCANNED LECTURE HEADING"
        )));
        assert!(section_text(&doc).contains("Optical character recognition recovered"));
    }

    #[test]
    fn mixed_pdf_only_ocrs_sparse_page_and_keeps_page_order() {
        let pdf = build_pdf(&[
            "This first page already contains plenty of embedded text for searchable retrieval.",
            "",
        ]);
        let mut seen = Vec::new();
        let doc = extract_with_ocr(&pdf, options(true, 40), |page_idx, _| {
            seen.push(page_idx);
            Some("Second page recovered through OCR rendering.".to_string())
        })
        .expect("extract mixed pdf");

        assert_eq!(seen, vec![1]);
        assert_eq!(doc.sections.len(), 2);
        assert_eq!(doc.sections[0].label.as_deref(), Some("Page 1"));
        assert_eq!(doc.sections[0].index, Some(1));
        assert_eq!(doc.sections[1].label.as_deref(), Some("Page 2"));
        assert_eq!(doc.sections[1].index, Some(2));
        let text = section_text(&doc);
        assert!(text.contains("first page already contains"));
        assert!(text.contains("Second page recovered through OCR"));
    }

    #[test]
    fn sparse_embedded_text_is_replaced_when_ocr_recovers_more() {
        let pdf = build_pdf(&["1"]);
        let mut ocr_calls = 0usize;
        let doc = extract_with_ocr(&pdf, options(true, 40), |idx, _| {
            ocr_calls += 1;
            assert_eq!(idx, 0);
            Some("OCR recovered a full paragraph from a page with only a sparse text layer.".to_string())
        })
        .expect("extract sparse pdf");

        assert_eq!(ocr_calls, 1);
        assert!(section_text(&doc).contains("OCR recovered a full paragraph"));
    }

    #[test]
    fn ocr_failure_keeps_embedded_text_or_returns_clear_error() {
        let sparse_pdf = build_pdf(&["note"]);
        let doc = extract_with_ocr(&sparse_pdf, options(true, 40), |_, _| None)
            .expect("sparse embedded text should be preserved");
        assert!(section_text(&doc).contains("note"));

        let empty_pdf = build_pdf(&[""]);
        let err = extract_with_ocr(&empty_pdf, options(true, 40), |_, _| None)
            .expect_err("empty page without OCR text should fail");
        let message = err.to_string();
        assert!(message.contains("No extractable text found in PDF"));
        assert!(message.contains("OCR"));
        assert!(message.contains("TESSERACT_BIN"));
    }

    #[test]
    fn image_only_pdf_renders_embedded_image_and_uses_ocr() {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 1,
                "Height" => 1,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            vec![0x80u8],
        ));
        let resources_id = doc.add_object(dictionary! {
            "XObject" => dictionary! { "Im0" => image_id },
        });
        let content = b"q 612 0 0 792 0 0 cm /Im0 Do Q".to_vec();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => content_id,
            "Resources" => resources_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).expect("save image pdf");

        let mut seen = Vec::new();
        let extracted = extract_with_ocr(&bytes, options(true, 40), |page_idx, png| {
            seen.push(page_idx);
            assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
            Some("OCR text recovered from an image-only scanned page.".to_string())
        })
        .expect("extract image-only scanned pdf");

        assert_eq!(seen, vec![0]);
        assert_eq!(extracted.sections.len(), 1);
        assert_eq!(extracted.sections[0].label.as_deref(), Some("Page 1"));
        assert!(section_text(&extracted).contains("image-only scanned page"));
    }

    #[test]
    fn skipped_scanned_page_does_not_shift_later_page_labels() {
        let pdf = build_pdf(&[
            "Page one has plenty of embedded text to avoid OCR entirely.",
            "",
            "Page three also has sufficient embedded content to avoid OCR.",
        ]);
        let mut seen = Vec::new();
        let doc = extract_with_ocr(&pdf, options(true, 40), |page_idx, _| {
            seen.push(page_idx);
            None
        })
        .expect("extract mixed pdf with failed OCR page");

        assert_eq!(seen, vec![1]);
        assert_eq!(doc.sections.len(), 2);
        assert_eq!(doc.sections[0].label.as_deref(), Some("Page 1"));
        assert_eq!(doc.sections[0].index, Some(1));
        assert_eq!(doc.sections[1].label.as_deref(), Some("Page 3"));
        assert_eq!(doc.sections[1].index, Some(3));
    }

    #[test]
    fn punctuation_only_ocr_noise_is_not_indexed() {
        let pdf = build_pdf(&[""]);
        let err = extract_with_ocr(&pdf, options(true, 40), |_, _| Some(" -- | -- ".to_string()))
            .expect_err("punctuation-only OCR output should not become searchable text");
        assert!(err.to_string().contains("No extractable text found in PDF"));
    }

    #[test]
    fn unavailable_ocr_skips_rendering_and_reports_install_hint() {
        let pdf = build_pdf(&[""]);
        let mut ocr_calls = 0usize;
        let err = extract_with_ocr(
            &pdf,
            PdfOcrOptions {
                enabled: true,
                available: Some(false),
                min_text_chars: 40,
                render_scale: 2.0,
            },
            |_, _| {
                ocr_calls += 1;
                Some("should not be called".to_string())
            },
        )
        .expect_err("scanned pdf without OCR available should fail");

        assert_eq!(ocr_calls, 0);
        let message = err.to_string();
        assert!(message.contains("OCR fallback is unavailable"));
        assert!(message.contains("TESSERACT_BIN"));
    }

    #[test]
    fn disabled_ocr_keeps_embedded_text_and_skips_rendering() {
        let pdf = build_pdf(&["tiny"]);
        let mut ocr_calls = 0usize;
        let doc = extract_with_ocr(&pdf, options(false, 40), |_, _| {
            ocr_calls += 1;
            Some("should not be called".to_string())
        })
        .expect("disabled ocr extraction");

        assert_eq!(ocr_calls, 0);
        assert!(section_text(&doc).contains("tiny"));

        let empty_pdf = build_pdf(&[""]);
        let err = extract_with_ocr(&empty_pdf, options(false, 40), |_, _| None)
            .expect_err("empty page with OCR disabled should fail");
        let message = err.to_string();
        assert!(message.contains("No extractable text found in PDF"));
        assert!(message.contains("OCR_ENABLED=true"));
    }

    #[test]
    fn ocr_page_labels_flow_through_normalization_and_chunking() {
        use crate::processing::chunker::chunk_document;
        use crate::processing::normalizer::normalize_document;

        let pdf = build_pdf(&[""]);
        let doc = extract_with_ocr(&pdf, options(true, 40), |_, _| {
            Some(
                "DISTRIBUTION STRATEGY\n\nOCR recovered notes about channel partners and coverage."
                    .to_string(),
            )
        })
        .expect("extract scanned pdf");
        let normalized = normalize_document(doc);
        let chunks = chunk_document(&normalized, 500, 50);

        assert!(!chunks.is_empty());
        assert_eq!(chunks[0].section_label.as_deref(), Some("Page 1"));
        assert!(chunks[0].content.contains("[Page 1]"));
        assert!(chunks[0].content.contains("channel partners"));
    }

    fn png_dimensions(png: &[u8]) -> (u32, u32) {
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        (width, height)
    }

    #[test]
    fn render_scale_is_clamped_for_large_pages() {
        assert_eq!(clamped_render_scale(100.0, 100.0, 2.0), 2.0);
        let large = clamped_render_scale(2000.0, 2000.0, 4.0);
        assert!(large <= 2.0);
        assert!(large >= 1.0);
        let huge = clamped_render_scale(100_000.0, 100_000.0, 4.0);
        assert_eq!(huge, 0.25);
    }
}
