use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Bookmark, Document, Object, ObjectId, Stream, StringFormat};

#[derive(Debug, Clone)]
pub struct PdfInfo {
    pub page_count: usize,
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub version: String,
    pub pages: Vec<PdfPageSummary>,
}

#[derive(Debug, Clone)]
pub struct PdfPageSummary {
    pub page_number: u32,
    pub rotation: i64,
}

/// Inspect PDF metadata, page count, and per-page rotation flags.
pub fn inspect_pdf(path: &Path) -> Result<PdfInfo> {
    let doc = Document::load(path).with_context(|| format!("Failed to open PDF {:?}", path))?;
    let pages_map = doc.get_pages();

    let mut pages = Vec::with_capacity(pages_map.len());
    for (&page_num, &page_id) in &pages_map {
        let rotation = doc
            .get_dictionary(page_id)
            .ok()
            .and_then(|d| d.get(b"Rotate").ok())
            .and_then(|o| o.as_i64().ok())
            .unwrap_or(0);
        pages.push(PdfPageSummary {
            page_number: page_num,
            rotation,
        });
    }

    let (title, author, subject, keywords) = extract_info_fields(&doc);

    Ok(PdfInfo {
        page_count: pages.len(),
        title,
        author,
        subject,
        keywords,
        version: doc.version.clone(),
        pages,
    })
}

fn extract_info_fields(doc: &Document) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    let Ok(info_obj) = doc.trailer.get(b"Info") else {
        return (None, None, None, None);
    };
    let info_dict = match info_obj {
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        Object::Dictionary(d) => Some(d),
        _ => None,
    };
    let Some(dict) = info_dict else {
        return (None, None, None, None);
    };

    let read = |key: &[u8]| -> Option<String> {
        dict.get(key).ok().and_then(|obj| match obj {
            Object::String(bytes, _) => {
                let s = String::from_utf8_lossy(bytes).trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            }
            _ => None,
        })
    };

    (read(b"Title"), read(b"Author"), read(b"Subject"), read(b"Keywords"))
}

/// Parse a 1-based page specification like `"1-3,5,8-10"` or `"all"`.
pub fn parse_page_spec(spec: &str, total_pages: u32) -> Result<Vec<u32>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
        return Ok((1..=total_pages).collect());
    }

    let mut pages = Vec::new();
    let mut seen = HashSet::new();

    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = token.split_once('-') {
            let start: u32 = start_s
                .trim()
                .parse()
                .with_context(|| format!("Invalid page number '{}' in '{}'", start_s, spec))?;
            let end: u32 = end_s
                .trim()
                .parse()
                .with_context(|| format!("Invalid page number '{}' in '{}'", end_s, spec))?;
            if start == 0 || end == 0 || start > end || end > total_pages {
                anyhow::bail!(
                    "Page range {}-{} is out of bounds (document has {} pages)",
                    start,
                    end,
                    total_pages
                );
            }
            for p in start..=end {
                if seen.insert(p) {
                    pages.push(p);
                }
            }
        } else {
            let p: u32 = token
                .parse()
                .with_context(|| format!("Invalid page number '{}' in '{}'", token, spec))?;
            if p == 0 || p > total_pages {
                anyhow::bail!(
                    "Page {} is out of bounds (document has {} pages)",
                    p,
                    total_pages
                );
            }
            if seen.insert(p) {
                pages.push(p);
            }
        }
    }

    if pages.is_empty() {
        anyhow::bail!("No valid pages specified in '{}'", spec);
    }

    Ok(pages)
}

/// Merge multiple PDF files in the provided order into a single valid PDF.
pub fn merge_pdfs(sources: &[&Path], output_path: &Path) -> Result<usize> {
    if sources.len() < 2 {
        anyhow::bail!("Provide at least two PDF files to merge");
    }

    let mut max_id = 1u32;
    let mut documents_pages: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut documents_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut document = Document::with_version("1.5");

    for (doc_idx, src) in sources.iter().enumerate() {
        let mut doc = Document::load(src)
            .with_context(|| format!("Failed to load PDF {:?} for merging", src))?;
        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;

        let mut first_page_id: Option<ObjectId> = None;
        for (page_num, object_id) in doc.get_pages() {
            if page_num == 1 {
                first_page_id = Some(object_id);
            }
            if let Ok(obj) = doc.get_object(object_id) {
                documents_pages.insert(object_id, obj.clone());
            }
        }

        if let Some(pid) = first_page_id {
            let label = src
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Document");
            document.add_bookmark(Bookmark::new(label.to_string(), [0.0, 0.0, 0.0], 0, pid), None);
        } else if doc_idx == 0 {
            anyhow::bail!("PDF {:?} contains no pages", src);
        }

        documents_objects.extend(doc.objects);
    }

    let mut catalog_object: Option<(ObjectId, Object)> = None;
    let mut pages_object: Option<(ObjectId, Object)> = None;

    for (object_id, object) in documents_objects {
        match object.type_name().unwrap_or("") {
            "Catalog" => {
                if catalog_object.is_none() {
                    catalog_object = Some((object_id, object));
                }
            }
            "Pages" => {
                if let Ok(dictionary) = object.as_dict() {
                    let mut dictionary = dictionary.clone();
                    if let Some((_, ref existing)) = pages_object {
                        if let Ok(old_dict) = existing.as_dict() {
                            dictionary.extend(old_dict);
                        }
                    }
                    pages_object = Some((
                        pages_object.map(|(id, _)| id).unwrap_or(object_id),
                        Object::Dictionary(dictionary),
                    ));
                }
            }
            "Page" | "Outlines" | "Outline" => {}
            _ => {
                document.objects.insert(object_id, object);
            }
        }
    }

    let (pages_id, pages_obj) =
        pages_object.ok_or_else(|| anyhow::anyhow!("Merged PDFs are missing a Pages root"))?;
    let (catalog_id, catalog_obj) =
        catalog_object.ok_or_else(|| anyhow::anyhow!("Merged PDFs are missing a Catalog root"))?;

    let total_pages = documents_pages.len();
    for (page_id, page_obj) in &documents_pages {
        if let Ok(dict) = page_obj.as_dict() {
            let mut dict = dict.clone();
            dict.set("Parent", pages_id);
            document.objects.insert(*page_id, Object::Dictionary(dict));
        }
    }

    if let Ok(dict) = pages_obj.as_dict() {
        let mut dict = dict.clone();
        dict.set("Count", total_pages as u32);
        dict.set(
            "Kids",
            documents_pages
                .keys()
                .map(|id| Object::Reference(*id))
                .collect::<Vec<_>>(),
        );
        document.objects.insert(pages_id, Object::Dictionary(dict));
    }

    if let Ok(dict) = catalog_obj.as_dict() {
        let mut dict = dict.clone();
        dict.set("Pages", pages_id);
        dict.remove(b"Outlines");
        document.objects.insert(catalog_id, Object::Dictionary(dict));
    }

    document.trailer.set("Root", catalog_id);
    document.max_id = document.objects.len() as u32 + max_id;
    document.renumber_objects();
    document.adjust_zero_pages();

    save_and_validate(&mut document, output_path)?;
    Ok(total_pages)
}

/// Extract a subset/order of pages (1-based) into `output_path`.
pub fn extract_pages(source: &Path, page_spec: &str, output_path: &Path) -> Result<usize> {
    let mut doc = Document::load(source).with_context(|| format!("Failed to load PDF {:?}", source))?;
    let total = doc.get_pages().len() as u32;
    let keep = parse_page_spec(page_spec, total)?;
    let keep_set: HashSet<u32> = keep.iter().copied().collect();

    let to_delete: Vec<u32> = (1..=total).filter(|p| !keep_set.contains(p)).collect();
    if !to_delete.is_empty() {
        doc.delete_pages(&to_delete);
    }

    // Reorder kids if the requested order isn't strictly ascending.
    let is_ascending = keep.windows(2).all(|w| w[0] < w[1]);
    if !is_ascending {
        reorder_document_pages(&mut doc, &keep)?;
    }

    doc.prune_objects();
    doc.renumber_objects();
    save_and_validate(&mut doc, output_path)?;
    Ok(keep.len())
}

/// Delete specific 1-based pages and save the remaining document.
pub fn delete_pages(source: &Path, page_spec: &str, output_path: &Path) -> Result<usize> {
    let mut doc = Document::load(source).with_context(|| format!("Failed to load PDF {:?}", source))?;
    let total = doc.get_pages().len() as u32;
    let remove = parse_page_spec(page_spec, total)?;
    if remove.len() >= total as usize {
        anyhow::bail!("Cannot delete all {} pages from a PDF", total);
    }

    doc.delete_pages(&remove);
    doc.prune_objects();
    doc.renumber_objects();
    save_and_validate(&mut doc, output_path)?;
    Ok((total as usize) - remove.len())
}

/// Rotate specified pages (or all pages) by 90, 180, or 270 degrees clockwise.
pub fn rotate_pages(
    source: &Path,
    page_spec: &str,
    degrees: i64,
    output_path: &Path,
) -> Result<usize> {
    if !matches!(degrees, 90 | 180 | 270 | -90) {
        anyhow::bail!("Rotation must be 90, 180, 270, or -90 degrees");
    }

    let mut doc = Document::load(source).with_context(|| format!("Failed to load PDF {:?}", source))?;
    let pages_map = doc.get_pages();
    let targets = parse_page_spec(page_spec, pages_map.len() as u32)?;

    for page_num in &targets {
        if let Some(&page_id) = pages_map.get(page_num) {
            let dict = doc.get_dictionary_mut(page_id)?;
            let current = dict
                .get(b"Rotate")
                .ok()
                .and_then(|o| o.as_i64().ok())
                .unwrap_or(0);
            let next = (current + degrees).rem_euclid(360);
            dict.set("Rotate", next);
        }
    }

    save_and_validate(&mut doc, output_path)?;
    Ok(targets.len())
}

/// Update PDF Info dictionary metadata fields (`Title`, `Author`, `Subject`, `Keywords`).
pub fn edit_metadata(
    source: &Path,
    title: Option<&str>,
    author: Option<&str>,
    subject: Option<&str>,
    keywords: Option<&str>,
    output_path: &Path,
) -> Result<()> {
    let mut doc = Document::load(source).with_context(|| format!("Failed to load PDF {:?}", source))?;

    let info_id = match doc.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => *id,
        Ok(Object::Dictionary(d)) => {
            let id = doc.add_object(Object::Dictionary(d.clone()));
            doc.trailer.set("Info", id);
            id
        }
        _ => {
            let id = doc.add_object(dictionary! {});
            doc.trailer.set("Info", id);
            id
        }
    };

    let info_dict = doc.get_dictionary_mut(info_id)?;
    if let Some(v) = title {
        info_dict.set("Title", Object::String(v.as_bytes().to_vec(), StringFormat::Literal));
    }
    if let Some(v) = author {
        info_dict.set("Author", Object::String(v.as_bytes().to_vec(), StringFormat::Literal));
    }
    if let Some(v) = subject {
        info_dict.set("Subject", Object::String(v.as_bytes().to_vec(), StringFormat::Literal));
    }
    if let Some(v) = keywords {
        info_dict.set("Keywords", Object::String(v.as_bytes().to_vec(), StringFormat::Literal));
    }

    save_and_validate(&mut doc, output_path)?;
    Ok(())
}

/// Add a diagonal translucent text watermark across specified/all pages.
pub fn add_watermark(
    source: &Path,
    text: &str,
    page_spec: &str,
    output_path: &Path,
) -> Result<usize> {
    if text.trim().is_empty() {
        anyhow::bail!("Watermark text must not be empty");
    }

    let mut doc = Document::load(source).with_context(|| format!("Failed to load PDF {:?}", source))?;
    let pages_map = doc.get_pages();
    let targets = parse_page_spec(page_spec, pages_map.len() as u32)?;

    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica-Bold",
    });

    let gs_id = doc.add_object(dictionary! {
        "Type" => "ExtGState",
        "ca" => 0.18,
        "CA" => 0.18,
    });

    for page_num in &targets {
        let Some(&page_id) = pages_map.get(page_num) else {
            continue;
        };

        // Compute rough page center from MediaBox (defaults to Letter 612x792).
        let (width, height) = get_page_size(&doc, page_id).unwrap_or((612.0, 792.0));
        let cx = width * 0.2;
        let cy = height * 0.35;

        let content = Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new("gs", vec!["WAGS".into()]),
                Operation::new("rg", vec![0.55.into(), 0.55.into(), 0.55.into()]),
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["WAF1".into(), 48.into()]),
                Operation::new(
                    "Tm",
                    vec![
                        0.707.into(),
                        0.707.into(),
                        (-0.707).into(),
                        0.707.into(),
                        cx.into(),
                        cy.into(),
                    ],
                ),
                Operation::new("Tj", vec![Object::string_literal(sanitize_win_ansi(text))]),
                Operation::new("ET", vec![]),
                Operation::new("Q", vec![]),
            ],
        };
        let encoded = content.encode()?;
        let stream_id = doc.add_object(Stream::new(dictionary! {}, encoded));

        // Ensure page Resources contain our font & ExtGState.
        let resources_dict_id = ensure_page_resources(&mut doc, page_id)?;

        let existing_font = doc
            .get_dictionary(resources_dict_id)?
            .get(b"Font")
            .ok()
            .cloned();
        let font_dict_id = match existing_font {
            Some(Object::Reference(id)) => id,
            Some(Object::Dictionary(d)) => {
                let id = doc.add_object(Object::Dictionary(d));
                doc.get_dictionary_mut(resources_dict_id)?.set("Font", id);
                id
            }
            _ => {
                let id = doc.add_object(dictionary! {});
                doc.get_dictionary_mut(resources_dict_id)?.set("Font", id);
                id
            }
        };
        doc.get_dictionary_mut(font_dict_id)?.set("WAF1", font_id);

        let existing_gs = doc
            .get_dictionary(resources_dict_id)?
            .get(b"ExtGState")
            .ok()
            .cloned();
        let gs_dict_id = match existing_gs {
            Some(Object::Reference(id)) => id,
            Some(Object::Dictionary(d)) => {
                let id = doc.add_object(Object::Dictionary(d));
                doc.get_dictionary_mut(resources_dict_id)?.set("ExtGState", id);
                id
            }
            _ => {
                let id = doc.add_object(dictionary! {});
                doc.get_dictionary_mut(resources_dict_id)?.set("ExtGState", id);
                id
            }
        };
        doc.get_dictionary_mut(gs_dict_id)?.set("WAGS", gs_id);

        append_content_stream(&mut doc, page_id, stream_id)?;
    }

    save_and_validate(&mut doc, output_path)?;
    Ok(targets.len())
}

/// Add a sticky-note text annotation onto a specific 1-based PDF page.
pub fn add_annotation(
    source: &Path,
    page_number: u32,
    note: &str,
    x: f32,
    y: f32,
    output_path: &Path,
) -> Result<()> {
    let mut doc = Document::load(source).with_context(|| format!("Failed to load PDF {:?}", source))?;
    let pages_map = doc.get_pages();
    let Some(&page_id) = pages_map.get(&page_number) else {
        anyhow::bail!(
            "Page {} does not exist (document has {} pages)",
            page_number,
            pages_map.len()
        );
    };

    let annot_id = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Text",
        "Rect" => vec![x.into(), y.into(), (x + 24.0).into(), (y + 24.0).into()],
        "Contents" => Object::String(note.as_bytes().to_vec(), StringFormat::Literal),
        "Name" => "Comment",
        "C" => vec![1.0.into(), 0.9.into(), 0.3.into()],
    });

    let page_dict = doc.get_dictionary_mut(page_id)?;
    match page_dict.get_mut(b"Annots") {
        Ok(Object::Array(arr)) => arr.push(annot_id.into()),
        _ => {
            page_dict.set("Annots", vec![annot_id.into()]);
        }
    }

    save_and_validate(&mut doc, output_path)?;
    Ok(())
}

/// Create a clean multi-page formatted PDF directly in pure Rust using `lopdf`
/// standard Type1 fonts (Helvetica / Helvetica-Bold / Courier).
pub fn create_pdf_from_text(title: &str, body_markdown: &str, output_path: &Path) -> Result<usize> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let font_regular = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let font_bold = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica-Bold",
        "Encoding" => "WinAnsiEncoding",
    });
    let font_mono = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Courier",
        "Encoding" => "WinAnsiEncoding",
    });

    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_regular,
            "F2" => font_bold,
            "F3" => font_mono,
        },
    });

    // Build laid-out lines: (font_key, size_pt, x_offset, text)
    let mut layout_lines: Vec<(&'static str, f32, f32, String)> = Vec::new();
    let page_width = 612.0f32;
    let page_height = 792.0f32;
    let margin_x = 54.0f32;
    let margin_top = 60.0f32;
    let margin_bottom = 54.0f32;
    let usable_width = page_width - 2.0 * margin_x;

    if !title.trim().is_empty() {
        for w in wrap_line(title.trim(), 52) {
            layout_lines.push(("F2", 18.0, 0.0, w));
        }
        layout_lines.push(("F1", 10.0, 0.0, String::new()));
    }

    let mut in_code = false;
    for raw_line in body_markdown.replace("\r\n", "\n").lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            for w in wrap_line(raw_line, 82) {
                layout_lines.push(("F3", 9.0, 12.0, w));
            }
            continue;
        }
        if trimmed.is_empty() {
            layout_lines.push(("F1", 10.0, 0.0, String::new()));
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            for w in wrap_line(h.trim(), 70) {
                layout_lines.push(("F2", 12.0, 0.0, w));
            }
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            layout_lines.push(("F1", 8.0, 0.0, String::new()));
            for w in wrap_line(h.trim(), 64) {
                layout_lines.push(("F2", 13.5, 0.0, w));
            }
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            layout_lines.push(("F1", 10.0, 0.0, String::new()));
            for w in wrap_line(h.trim(), 56) {
                layout_lines.push(("F2", 16.0, 0.0, w));
            }
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let max_chars = ((usable_width - 18.0) / 5.4) as usize;
            let wrapped = wrap_line(item.trim(), max_chars);
            for (i, w) in wrapped.into_iter().enumerate() {
                let prefix = if i == 0 { "- " } else { "  " };
                layout_lines.push(("F1", 10.5, 14.0, format!("{}{}", prefix, w)));
            }
        } else {
            let max_chars = (usable_width / 5.4) as usize;
            for w in wrap_line(trimmed, max_chars) {
                layout_lines.push(("F1", 10.5, 0.0, w));
            }
        }
    }

    // Paginate lines across pages.
    let mut pages_ops: Vec<Vec<Operation>> = Vec::new();
    let mut current_ops: Vec<Operation> = Vec::new();
    let mut y = page_height - margin_top;

    for (font, size, x_off, line) in layout_lines {
        let leading = size * 1.42;
        if y - leading < margin_bottom && !current_ops.is_empty() {
            pages_ops.push(std::mem::take(&mut current_ops));
            y = page_height - margin_top;
        }
        if !line.is_empty() {
            let ascii_safe = sanitize_win_ansi(&line);
            current_ops.push(Operation::new("BT", vec![]));
            current_ops.push(Operation::new("Tf", vec![font.into(), size.into()]));
            current_ops.push(Operation::new("Td", vec![(margin_x + x_off).into(), y.into()]));
            current_ops.push(Operation::new("Tj", vec![Object::string_literal(ascii_safe)]));
            current_ops.push(Operation::new("ET", vec![]));
        }
        y -= leading;
    }

    if !current_ops.is_empty() || pages_ops.is_empty() {
        pages_ops.push(current_ops);
    }

    let total_pages = pages_ops.len();
    let mut page_ids = Vec::with_capacity(total_pages);

    for (idx, mut ops) in pages_ops.into_iter().enumerate() {
        // Subtle footer page number.
        let footer = format!("Page {} of {}", idx + 1, total_pages);
        ops.push(Operation::new("BT", vec![]));
        ops.push(Operation::new("Tf", vec!["F1".into(), 9.0.into()]));
        ops.push(Operation::new("Td", vec![(page_width / 2.0 - 25.0).into(), 28.0.into()]));
        ops.push(Operation::new("Tj", vec![Object::string_literal(footer)]));
        ops.push(Operation::new("ET", vec![]));

        let encoded = Content { operations: ops }.encode()?;
        let content_id = doc.add_object(Stream::new(dictionary! {}, encoded));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        page_ids.push(page_id);
    }

    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => page_ids.iter().map(|id| Object::Reference(*id)).collect::<Vec<_>>(),
        "Count" => total_pages as u32,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), page_width.into(), page_height.into()],
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    if !title.trim().is_empty() {
        let info_id = doc.add_object(dictionary! {
            "Title" => Object::String(title.trim().as_bytes().to_vec(), StringFormat::Literal),
        });
        doc.trailer.set("Info", info_id);
    }

    save_and_validate(&mut doc, output_path)?;
    Ok(total_pages)
}

fn reorder_document_pages(doc: &mut Document, desired_order: &[u32]) -> Result<()> {
    let current_pages = doc.get_pages();
    let new_kids: Vec<Object> = desired_order
        .iter()
        .filter_map(|orig_idx| {
            // After delete_pages, pages are renumbered 1..=kept_len in ascending order of originals.
            let mut sorted_kept: Vec<u32> = desired_order.to_vec();
            sorted_kept.sort();
            sorted_kept.dedup();
            let pos = sorted_kept.iter().position(|p| p == orig_idx)? as u32 + 1;
            current_pages.get(&pos).map(|id| Object::Reference(*id))
        })
        .collect();

    if new_kids.is_empty() {
        return Ok(());
    }

    let catalog = doc.catalog()?;
    let pages_id = catalog.get(b"Pages")?.as_reference()?;
    let pages_dict = doc.get_dictionary_mut(pages_id)?;
    pages_dict.set("Kids", new_kids);
    Ok(())
}

fn get_page_size(doc: &Document, page_id: ObjectId) -> Option<(f32, f32)> {
    let dict = doc.get_dictionary(page_id).ok()?;
    let media_box = dict.get(b"MediaBox").ok()?.as_array().ok()?;
    if media_box.len() < 4 {
        return None;
    }
    let to_f32 = |o: &Object| match o {
        Object::Real(f) => Some(*f),
        Object::Integer(i) => Some(*i as f32),
        _ => None,
    };
    let x0 = to_f32(&media_box[0])?;
    let y0 = to_f32(&media_box[1])?;
    let x1 = to_f32(&media_box[2])?;
    let y1 = to_f32(&media_box[3])?;
    Some((x1 - x0, y1 - y0))
}

fn ensure_page_resources(doc: &mut Document, page_id: ObjectId) -> Result<ObjectId> {
    let existing = doc
        .get_dictionary(page_id)?
        .get(b"Resources")
        .ok()
        .cloned();
    match existing {
        Some(Object::Reference(id)) => Ok(id),
        Some(Object::Dictionary(d)) => {
            let id = doc.add_object(Object::Dictionary(d));
            doc.get_dictionary_mut(page_id)?.set("Resources", id);
            Ok(id)
        }
        _ => {
            let id = doc.add_object(dictionary! {});
            doc.get_dictionary_mut(page_id)?.set("Resources", id);
            Ok(id)
        }
    }
}

fn append_content_stream(doc: &mut Document, page_id: ObjectId, stream_id: ObjectId) -> Result<()> {
    let existing = doc.get_dictionary(page_id)?.get(b"Contents").ok().cloned();
    let new_contents = match existing {
        Some(Object::Array(mut arr)) => {
            arr.push(stream_id.into());
            Object::Array(arr)
        }
        Some(other) => Object::Array(vec![other, stream_id.into()]),
        None => Object::Reference(stream_id),
    };
    doc.get_dictionary_mut(page_id)?.set("Contents", new_contents);
    Ok(())
}

fn save_and_validate(doc: &mut Document, output_path: &Path) -> Result<()> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut buffer = Vec::new();
    doc.save_to(&mut buffer)
        .context("Failed to serialize PDF bytes")?;

    // Re-open generated bytes to verify structural validity before replacing anything on disk.
    Document::load_mem(&buffer).context("Generated PDF failed structural validation")?;

    atomic_write_bytes(output_path, &buffer)
}

/// Write to a `.tmp` sibling (ignored by watcher) then atomically rename into place.
pub fn atomic_write_bytes(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        "{}.{}.tmp",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("out"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = dest.with_file_name(tmp_name);
    fs::write(&tmp_path, bytes)
        .with_context(|| format!("Failed to write temporary file {:?}", tmp_path))?;

    if let Err(e) = fs::rename(&tmp_path, dest) {
        // On Windows, `rename` fails if `dest` exists in some cases; remove & rename fallback.
        if dest.exists() {
            fs::remove_file(dest)?;
            fs::rename(&tmp_path, dest)?;
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }
    }
    Ok(())
}

fn wrap_line(line: &str, max_chars: usize) -> Vec<String> {
    let max_c = max_chars.max(10);
    let mut out = Vec::new();
    let mut current = String::new();

    for word in line.split_whitespace() {
        let word_len = word.chars().count();
        let next_len = if current.is_empty() {
            word_len
        } else {
            current.chars().count() + 1 + word_len
        };
        if next_len > max_c && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }

    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn sanitize_win_ansi(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '•' | '●' | '▪' => '-',
            '–' | '—' => '-',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            '…' => '.',
            c if c.is_ascii() => c,
            _ => '?',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_create_edit_merge_roundtrip() {
        let dir = std::env::temp_dir().join(format!("pk_pdf_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("mkdir");

        let pdf_a = dir.join("a.pdf");
        let pdf_b = dir.join("b.pdf");
        let merged = dir.join("merged.pdf");
        let rotated = dir.join("rotated.pdf");
        let watermarked = dir.join("watermarked.pdf");
        let extracted = dir.join("extracted.pdf");
        let annotated = dir.join("annotated.pdf");
        let meta = dir.join("meta.pdf");
        let deleted = dir.join("deleted.pdf");

        let long_body = (1..=40)
            .map(|i| format!("- Point {} about Economic Value Added (EVA) and caching.", i))
            .collect::<Vec<_>>()
            .join("\n");

        let pages_a = create_pdf_from_text("Report A", &format!("# Intro\n\n{}", long_body), &pdf_a)
            .expect("create pdf a");
        assert!(pages_a >= 1);

        create_pdf_from_text("Report B", "Second PDF document content.", &pdf_b)
            .expect("create pdf b");

        let info_a = inspect_pdf(&pdf_a).expect("inspect a");
        assert_eq!(info_a.page_count, pages_a);
        assert_eq!(info_a.title.as_deref(), Some("Report A"));

        let total_merged = merge_pdfs(&[pdf_a.as_path(), pdf_b.as_path()], &merged).expect("merge");
        assert_eq!(total_merged, pages_a + 1);

        rotate_pages(&merged, "1", 90, &rotated).expect("rotate");
        let rot_info = inspect_pdf(&rotated).expect("inspect rotated");
        assert_eq!(rot_info.pages[0].rotation, 90);

        add_watermark(&merged, "DRAFT", "1", &watermarked).expect("watermark");
        assert!(watermarked.is_file());

        add_annotation(&merged, 1, "Review this section", 100.0, 600.0, &annotated)
            .expect("annotate");
        assert!(annotated.is_file());

        edit_metadata(&merged, Some("Merged Report"), Some("Assistant"), None, Some("rag,pdf"), &meta)
            .expect("metadata");
        let meta_info = inspect_pdf(&meta).expect("inspect meta");
        assert_eq!(meta_info.title.as_deref(), Some("Merged Report"));
        assert_eq!(meta_info.author.as_deref(), Some("Assistant"));

        let ext_count = extract_pages(&merged, "1", &extracted).expect("extract");
        assert_eq!(ext_count, 1);

        let remaining = delete_pages(&merged, "1", &deleted).expect("delete page");
        assert_eq!(remaining, total_merged - 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_page_spec_validates_bounds() {
        assert_eq!(parse_page_spec("1-3,5", 6).unwrap(), vec![1, 2, 3, 5]);
        assert_eq!(parse_page_spec("all", 3).unwrap(), vec![1, 2, 3]);
        assert!(parse_page_spec("0-2", 3).is_err());
        assert!(parse_page_spec("4", 3).is_err());
    }
}
