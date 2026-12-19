use std::io::Cursor;

use anyhow::{Context, Result};
use docx_lite::{ListType, Paragraph, Table};

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

/// Extract structured content from a DOCX byte buffer using `docx-lite`.
///
/// Includes body paragraphs, lists, tables, footnotes, and endnotes.
/// Skips repeating headers and footers to reduce retrieval noise.
pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let doc = docx_lite::parse_document(Cursor::new(bytes))
        .context("Failed to parse DOCX document")?;

    let mut sections = Vec::new();
    let mut body_blocks = Vec::new();
    let mut list_index = 0usize;

    for paragraph in &doc.paragraphs {
        if paragraph.numbering_id.is_some() && paragraph.numbering_level.is_some() {
            if let Some(item) = doc.lists.get(list_index) {
                let marker = match item.list_type {
                    ListType::Bullet => Some("•".to_string()),
                    ListType::Numbered => item
                        .number
                        .as_ref()
                        .map(|n| format!("{}.", n))
                        .or_else(|| Some("•".to_string())),
                };
                let text = item.text.trim().to_string();
                if !text.is_empty() {
                    body_blocks.push(ContentBlock::ListItem {
                        level: item.level.min(u8::MAX as u32) as u8,
                        marker,
                        text,
                    });
                }
                list_index += 1;
                continue;
            }
        }

        let text = paragraph.to_text();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(level) = detect_heading_level(paragraph, trimmed) {
            body_blocks.push(ContentBlock::Heading {
                level,
                text: trimmed.to_string(),
            });
        } else {
            body_blocks.push(ContentBlock::Paragraph(trimmed.to_string()));
        }
    }

    for table in &doc.tables {
        if let Some(block) = convert_table(table) {
            body_blocks.push(block);
        }
    }

    if !body_blocks.is_empty() {
        sections.push(DocumentSection::new(None, None, body_blocks));
    }

    if !doc.footnotes.is_empty() {
        let mut note_blocks = Vec::new();
        for (idx, note) in doc.footnotes.iter().enumerate() {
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
                Some("Footnotes".to_string()),
                None,
                note_blocks,
            ));
        }
    }

    if !doc.endnotes.is_empty() {
        let mut note_blocks = Vec::new();
        for (idx, note) in doc.endnotes.iter().enumerate() {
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
                Some("Endnotes".to_string()),
                None,
                note_blocks,
            ));
        }
    }

    if sections.is_empty() {
        anyhow::bail!("No extractable text found in DOCX");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Docx,
        title: None,
        sections,
    })
}

fn detect_heading_level(paragraph: &Paragraph, text: &str) -> Option<u8> {
    if let Some(style) = paragraph.style.as_deref() {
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

    // docx-lite v0.2 does not parse `w:pStyle`, so conservatively treat short,
    // entirely bold non-sentence paragraphs as headings.
    let non_empty_runs: Vec<_> = paragraph
        .runs
        .iter()
        .filter(|r| !r.text.trim().is_empty())
        .collect();

    if !non_empty_runs.is_empty()
        && non_empty_runs.iter().all(|r| r.bold)
        && text.chars().count() <= 100
        && text.split_whitespace().count() <= 12
        && !text.ends_with(['.', '?', '!'])
    {
        return Some(2);
    }

    None
}

fn convert_table(table: &Table) -> Option<ContentBlock> {
    let mut parsed_rows: Vec<Vec<String>> = Vec::new();

    for row in &table.rows {
        let cells: Vec<String> = row
            .cells
            .iter()
            .map(|cell| {
                cell.paragraphs
                    .iter()
                    .map(|p| p.to_text())
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();

        if cells.iter().any(|c| !c.trim().is_empty()) {
            parsed_rows.push(cells);
        }
    }

    if parsed_rows.is_empty() {
        return None;
    }

    let headers = parsed_rows.remove(0);
    Some(ContentBlock::Table {
        headers,
        rows: parsed_rows,
    })
}
