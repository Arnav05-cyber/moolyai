use std::io::{Cursor, Read};

use anyhow::{Context, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use zip::ZipArchive;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

/// Extract structured content from a DOCX byte buffer.
///
/// Body paragraphs, lists, headings, and tables are parsed in document order from
/// `word/document.xml` so tables stay attached to the surrounding text and headings.
/// Footnotes and endnotes come from `docx-lite`. Repeating headers/footers are ignored.
pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).context("Failed to open DOCX as ZIP archive")?;

    let document_xml = read_zip_entry(&mut archive, "word/document.xml")?;
    let core_title = read_zip_entry(&mut archive, "docProps/core.xml")
        .ok()
        .and_then(|xml| extract_core_title(&xml));

    let elements = parse_body(&document_xml)?;
    let (title, mut sections) = build_sections(elements, core_title);

    // Footnotes and endnotes are parsed by docx-lite and appended as their own sections.
    if let Ok(lite_doc) = docx_lite::parse_document(Cursor::new(bytes)) {
        for (label, notes) in [
            ("Footnotes", &lite_doc.footnotes),
            ("Endnotes", &lite_doc.endnotes),
        ] {
            let mut note_blocks = Vec::new();
            for (idx, note) in notes.iter().enumerate() {
                let text = note
                    .paragraphs
                    .iter()
                    .map(|p| p.to_text())
                    .collect::<Vec<_>>()
                    .join(" ");
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    note_blocks.push(ContentBlock::Paragraph(format!("[{}] {}", idx + 1, trimmed)));
                }
            }
            if !note_blocks.is_empty() {
                sections.push(DocumentSection::new(
                    Some(label.to_string()),
                    None,
                    note_blocks,
                ));
            }
        }
    }

    if sections.is_empty() {
        anyhow::bail!("No extractable text found in DOCX");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Docx,
        title,
        sections,
    })
}

fn read_zip_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String> {
    let mut entry = archive
        .by_name(name)
        .with_context(|| format!("Missing entry {} in DOCX", name))?;
    let mut xml = String::new();
    entry
        .read_to_string(&mut xml)
        .with_context(|| format!("Failed to read {} as UTF-8", name))?;
    Ok(xml)
}

fn local_name(name: &[u8]) -> &[u8] {
    name.rsplit(|&b| b == b':').next().unwrap_or(name)
}

fn attr_value(e: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|attr| local_name(attr.key.as_ref()) == key)
        .map(|attr| String::from_utf8_lossy(&attr.value).into_owned())
}

fn attr_is_true(e: &BytesStart<'_>) -> bool {
    match attr_value(e, b"val") {
        Some(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"),
        None => true,
    }
}

fn extract_core_title(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut buf = Vec::new();
    let mut in_title = false;
    let mut text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if local_name(e.name().as_ref()) == b"title" => {
                in_title = true;
            }
            Ok(Event::Text(e)) if in_title => {
                if let Ok(decoded) = e.unescape() {
                    text.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) if local_name(e.name().as_ref()) == b"title" => {
                in_title = false;
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

struct RunBuilder {
    text: String,
    bold: bool,
}

struct ParaBuilder {
    runs: Vec<(String, bool)>,
    style: Option<String>,
    is_list: bool,
    list_level: u8,
    outline_level: Option<u8>,
}

impl ParaBuilder {
    fn new() -> Self {
        Self {
            runs: Vec::new(),
            style: None,
            is_list: false,
            list_level: 0,
            outline_level: None,
        }
    }

    fn finish(self) -> Option<ParsedParagraph> {
        let text = self
            .runs
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<String>()
            .trim()
            .to_string();

        if text.is_empty() {
            return None;
        }

        let non_empty_runs: Vec<&(String, bool)> = self
            .runs
            .iter()
            .filter(|(t, _)| !t.trim().is_empty())
            .collect();
        let all_bold =
            !non_empty_runs.is_empty() && non_empty_runs.iter().all(|(_, bold)| *bold);

        Some(ParsedParagraph {
            text,
            style: self.style,
            is_list: self.is_list,
            list_level: self.list_level,
            outline_level: self.outline_level,
            all_bold,
        })
    }
}

struct ParsedParagraph {
    text: String,
    style: Option<String>,
    is_list: bool,
    list_level: u8,
    outline_level: Option<u8>,
    all_bold: bool,
}

enum BodyElement {
    Paragraph(ParsedParagraph),
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
}

#[derive(Default)]
struct TableBuilder {
    rows: Vec<Vec<String>>,
}

impl TableBuilder {
    fn into_element(mut self) -> Option<BodyElement> {
        if self.rows.is_empty() {
            return None;
        }
        let headers = self.rows.remove(0);
        Some(BodyElement::Table {
            headers,
            rows: self.rows,
        })
    }
}

fn parse_body(xml: &str) -> Result<Vec<BodyElement>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut buf = Vec::new();
    let mut elements = Vec::new();
    let mut in_body = false;
    let mut para: Option<ParaBuilder> = None;
    let mut paragraph_depth = 0usize;
    let mut current_run: Option<RunBuilder> = None;
    let mut in_text = false;

    let mut table: Option<TableBuilder> = None;
    let mut table_depth = 0usize;
    let mut current_row: Option<Vec<String>> = None;
    let mut current_cell: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name == b"body" {
                    in_body = true;
                } else if in_body {
                    if table.is_some() {
                        match name {
                            b"tbl" => {
                                // Nested tables are flattened into the outer cell.
                                table_depth += 1;
                            }
                            b"tr" => current_row = Some(Vec::new()),
                            b"tc" => current_cell = Some(String::new()),
                            b"t" => in_text = true,
                            _ => {}
                        }
                    } else {
                        match name {
                            b"tbl" => {
                                table = Some(TableBuilder::default());
                                table_depth = 1;
                            }
                            b"p" => {
                                if paragraph_depth == 0 {
                                    para = Some(ParaBuilder::new());
                                    current_run = None;
                                }
                                paragraph_depth += 1;
                            }
                            b"r" => current_run = Some(RunBuilder {
                                text: String::new(),
                                bold: false,
                            }),
                            b"t" => in_text = true,
                            b"pStyle" => {
                                if let Some(p) = para.as_mut() {
                                    p.style = attr_value(&e, b"val");
                                }
                            }
                            b"outlineLvl" => {
                                if let Some(p) = para.as_mut() {
                                    p.outline_level = attr_value(&e, b"val")
                                        .and_then(|v| v.parse::<u8>().ok())
                                        .map(|lvl| lvl.saturating_add(1).clamp(1, 6));
                                }
                            }
                            b"numPr" => {
                                if let Some(p) = para.as_mut() {
                                    p.is_list = true;
                                }
                            }
                            b"ilvl" => {
                                if let Some(p) = para.as_mut() {
                                    p.list_level = attr_value(&e, b"val")
                                        .and_then(|v| v.parse::<u8>().ok())
                                        .unwrap_or(0)
                                        .min(8);
                                }
                            }
                            b"numId" => {
                                if let Some(p) = para.as_mut() {
                                    if attr_value(&e, b"val").as_deref() == Some("0") {
                                        p.is_list = false;
                                    } else {
                                        p.is_list = true;
                                    }
                                }
                            }
                            b"b" => {
                                if let Some(run) = current_run.as_mut() {
                                    run.bold = attr_is_true(&e);
                                }
                            }
                            b"tab" => {
                                if let Some(run) = current_run.as_mut() {
                                    run.text.push(' ');
                                }
                            }
                            b"br" | b"cr" => {
                                if let Some(run) = current_run.as_mut() {
                                    run.text.push(' ');
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if in_body && table.is_none() {
                    match name {
                        b"b" => {
                            if let Some(run) = current_run.as_mut() {
                                run.bold = attr_is_true(&e);
                            }
                        }
                        b"pStyle" => {
                            if let Some(p) = para.as_mut() {
                                p.style = attr_value(&e, b"val");
                            }
                        }
                        b"outlineLvl" => {
                            if let Some(p) = para.as_mut() {
                                p.outline_level = attr_value(&e, b"val")
                                    .and_then(|v| v.parse::<u8>().ok())
                                    .map(|lvl| lvl.saturating_add(1).clamp(1, 6));
                            }
                        }
                        b"numPr" => {
                            if let Some(p) = para.as_mut() {
                                p.is_list = true;
                            }
                        }
                        b"ilvl" => {
                            if let Some(p) = para.as_mut() {
                                p.list_level = attr_value(&e, b"val")
                                    .and_then(|v| v.parse::<u8>().ok())
                                    .unwrap_or(0)
                                    .min(8);
                            }
                        }
                        b"numId" => {
                            if let Some(p) = para.as_mut() {
                                if attr_value(&e, b"val").as_deref() == Some("0") {
                                    p.is_list = false;
                                } else {
                                    p.is_list = true;
                                }
                            }
                        }
                        b"tab" => {
                            if let Some(run) = current_run.as_mut() {
                                run.text.push(' ');
                            }
                        }
                        b"br" | b"cr" => {
                            if let Some(run) = current_run.as_mut() {
                                run.text.push(' ');
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(e)) if in_text => {
                let decoded = e.unescape().context("Failed to unescape DOCX XML text")?;
                if table.is_some() {
                    if let Some(cell) = current_cell.as_mut() {
                        cell.push_str(&decoded);
                    }
                } else if let Some(run) = current_run.as_mut() {
                    run.text.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if table.is_some() {
                    match name {
                        b"t" => in_text = false,
                        b"tc" => {
                            if let Some(cell) = current_cell.take() {
                                current_row
                                    .get_or_insert_with(Vec::new)
                                    .push(cell.trim().to_string());
                            }
                        }
                        b"tr" => {
                            if let Some(row) = current_row.take() {
                                if row.iter().any(|c| !c.is_empty()) {
                                    if let Some(tbl) = table.as_mut() {
                                        tbl.rows.push(row);
                                    }
                                }
                            }
                        }
                        b"tbl" => {
                            table_depth = table_depth.saturating_sub(1);
                            if table_depth == 0 {
                                in_text = false;
                                if let Some(tbl) = table.take() {
                                    if let Some(element) = tbl.into_element() {
                                        elements.push(element);
                                    }
                                }
                            }
                        }
                        b"p" => {
                            if let Some(cell) = current_cell.as_mut() {
                                if !cell.is_empty() && !cell.ends_with(' ') {
                                    cell.push(' ');
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    match name {
                        b"body" => in_body = false,
                        b"t" => in_text = false,
                        b"r" => {
                            if let Some(run) = current_run.take() {
                                if let Some(p) = para.as_mut() {
                                    if !run.text.is_empty() {
                                        p.runs.push((run.text, run.bold));
                                    }
                                }
                            }
                        }
                        b"p" => {
                            if paragraph_depth > 0 {
                                paragraph_depth -= 1;
                                if paragraph_depth == 0 {
                                    if let Some(p) = para.take() {
                                        if let Some(parsed) = p.finish() {
                                            elements.push(BodyElement::Paragraph(parsed));
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(e).context("Failed to parse DOCX XML"),
            _ => {}
        }
        buf.clear();
    }

    Ok(elements)
}

fn style_is_title(p: &ParsedParagraph) -> bool {
    p.style
        .as_deref()
        .map(|s| s.to_ascii_lowercase().replace(' ', "") == "title")
        .unwrap_or(false)
}

fn detect_heading_level(p: &ParsedParagraph) -> Option<u8> {
    if let Some(style) = p.style.as_deref() {
        let lower = style.to_ascii_lowercase().replace(' ', "");
        if lower == "title" {
            return Some(1);
        }
        if lower == "subtitle" {
            return Some(2);
        }
        if let Some(rest) = lower.strip_prefix("heading") {
            if let Ok(level) = rest.parse::<u8>() {
                return Some(level.clamp(1, 6));
            }
        }
    }

    if let Some(level) = p.outline_level {
        return Some(level.clamp(1, 6));
    }

    // Fallback heuristic: all-bold, short, non-sentence paragraphs are usually headings.
    if p.all_bold
        && p.text.chars().count() <= 100
        && p.text.split_whitespace().count() <= 12
        && !p.text.ends_with(['.', '?', '!'])
    {
        return Some(2);
    }

    None
}

fn build_sections(
    elements: Vec<BodyElement>,
    core_title: Option<String>,
) -> (Option<String>, Vec<DocumentSection>) {
    let title = core_title
        .filter(|t| !t.trim().is_empty())
        .or_else(|| {
            elements.iter().find_map(|el| match el {
                BodyElement::Paragraph(p) if style_is_title(p) => Some(p.text.clone()),
                _ => None,
            })
        })
        .or_else(|| {
            elements.iter().find_map(|el| match el {
                BodyElement::Paragraph(p) if !p.is_list && detect_heading_level(p) == Some(1) => {
                    Some(p.text.clone())
                }
                _ => None,
            })
        });

    let mut sections = Vec::new();
    let mut current_blocks: Vec<ContentBlock> = Vec::new();
    let mut current_label: Option<String> = None;

    let flush = |blocks: &mut Vec<ContentBlock>,
                 label: &mut Option<String>,
                 sections: &mut Vec<DocumentSection>| {
        if !blocks.is_empty() {
            sections.push(DocumentSection::new(
                label.take(),
                None,
                std::mem::take(blocks),
            ));
        }
    };

    for element in elements {
        match element {
            BodyElement::Paragraph(p) => {
                if p.is_list {
                    current_blocks.push(ContentBlock::ListItem {
                        level: p.list_level,
                        marker: Some("•".to_string()),
                        text: p.text,
                    });
                    continue;
                }

                if let Some(level) = detect_heading_level(&p) {
                    // Major headings (H1) start a new labelled section so chunks keep
                    // citation-friendly section metadata.
                    if level == 1 && !style_is_title(&p) {
                        if !current_blocks.is_empty() {
                            flush(&mut current_blocks, &mut current_label, &mut sections);
                        }
                        current_label = Some(format!("Section: {}", p.text));
                    }
                    current_blocks.push(ContentBlock::Heading {
                        level,
                        text: p.text,
                    });
                } else {
                    current_blocks.push(ContentBlock::Paragraph(p.text));
                }
            }
            BodyElement::Table { headers, rows } => {
                current_blocks.push(ContentBlock::Table { headers, rows });
            }
        }
    }

    flush(&mut current_blocks, &mut current_label, &mut sections);

    (title, sections)
}
