use anyhow::{Context, Result};

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let (pages, fallback) = match pdf_extract::extract_text_from_mem_by_pages(bytes) {
        Ok(pages) => (pages, false),
        Err(_) => {
            let full_text = pdf_extract::extract_text_from_mem(bytes)
                .context("Failed to extract text from PDF")?;
            (vec![full_text], true)
        }
    };

    let multiple_pages = pages.len() > 1;
    let mut sections = Vec::new();

    for (idx, page_text) in pages.into_iter().enumerate() {
        let blocks = text_to_blocks(&page_text);
        if blocks.is_empty() {
            continue;
        }

        let page_num = idx + 1;
        // When per-page extraction fails we only have one combined blob; avoid
        // claiming it is "Page 1" because that would mislead citations.
        let (label, section_index) = if fallback {
            (Some("PDF".to_string()), None)
        } else if multiple_pages {
            (Some(format!("Page {}", page_num)), Some(page_num))
        } else {
            (Some("Page 1".to_string()), Some(page_num))
        };

        sections.push(DocumentSection::new(label, section_index, blocks));
    }

    if sections.is_empty() {
        anyhow::bail!("No extractable text found in PDF");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Pdf,
        title: None,
        sections,
    })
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
