use crate::extractors::{ContentBlock, DocumentSection, ExtractedDocument};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessedChunk {
    pub content: String,
    pub section_label: Option<String>,
    pub heading: Option<String>,
}

/// Chunk an ExtractedDocument into self-contained, structure-aware text chunks.
///
/// - Never merges content across distinct DocumentSections (e.g. pages, slides, sheets).
/// - Tracks active heading hierarchy (H1 > H2 > H3) and attaches it as context.
/// - Repeats table headers whenever a large table splits across chunks.
/// - Splits oversized paragraphs on sentence boundaries, then word boundaries.
pub fn chunk_document(
    doc: &ExtractedDocument,
    chunk_size: usize,
    overlap_size: usize,
) -> Vec<ProcessedChunk> {
    assert!(chunk_size > 0);
    assert!(overlap_size < chunk_size);

    let mut all_chunks = Vec::new();

    for section in &doc.sections {
        // Headings are scoped to a single section (page/slide/sheet) and must never
        // leak into the next section's breadcrumb metadata.
        let mut heading_stack: Vec<(u8, String)> = Vec::new();
        let section_chunks = chunk_section(
            section,
            doc.title.as_deref(),
            &mut heading_stack,
            chunk_size,
            overlap_size,
        );
        all_chunks.extend(section_chunks);
    }

    all_chunks
}

fn chunk_section(
    section: &DocumentSection,
    doc_title: Option<&str>,
    heading_stack: &mut Vec<(u8, String)>,
    chunk_size: usize,
    overlap_size: usize,
) -> Vec<ProcessedChunk> {
    let mut chunks = Vec::new();
    let mut pending_heading_lines: Vec<String> = Vec::new();
    let mut current_units: Vec<String> = Vec::new();
    let mut current_size = 0usize;
    let mut chunk_heading: Option<String> = current_heading_breadcrumb(heading_stack);

    let flush_current = |units: &mut Vec<String>,
                         size: &mut usize,
                         heading: &Option<String>,
                         out: &mut Vec<ProcessedChunk>,
                         keep_overlap: bool| {
        if units.is_empty() {
            return;
        }

        let body = units.join("\n\n");
        let content = prepend_context_prefix(&body, doc_title, section.label.as_deref());

        out.push(ProcessedChunk {
            content,
            section_label: section.label.clone(),
            heading: heading.clone(),
        });

        if !keep_overlap {
            units.clear();
            *size = 0;
            return;
        }

        let mut overlap_units = Vec::new();
        let mut overlap_used = 0usize;

        for previous in units.iter().rev() {
            let prev_size = previous.chars().count();
            let additional = if overlap_units.is_empty() {
                prev_size
            } else {
                overlap_used + 2 + prev_size
            };

            if additional > overlap_size {
                break;
            }

            overlap_units.push(previous.clone());
            overlap_used = additional;
        }

        overlap_units.reverse();
        *units = overlap_units;
        *size = overlap_used;
    };

    let push_unit = |unit: String,
                     heading_snapshot: &Option<String>,
                     units: &mut Vec<String>,
                     size: &mut usize,
                     chunk_heading: &mut Option<String>,
                     out: &mut Vec<ProcessedChunk>| {
        let unit_size = unit.chars().count();
        let additional = if units.is_empty() {
            unit_size
        } else {
            *size + 2 + unit_size
        };

        if additional <= chunk_size {
            if units.is_empty() {
                *chunk_heading = heading_snapshot.clone();
            }
            units.push(unit);
            *size = additional;
            return;
        }

        if !units.is_empty() {
            flush_current(units, size, chunk_heading, out, true);
        }

        let additional_after_overlap = if units.is_empty() {
            unit_size
        } else {
            *size + 2 + unit_size
        };

        if additional_after_overlap <= chunk_size {
            if units.is_empty() {
                *chunk_heading = heading_snapshot.clone();
            }
            units.push(unit);
            *size = additional_after_overlap;
        } else {
            units.clear();
            *chunk_heading = heading_snapshot.clone();
            units.push(unit);
            *size = unit_size;
        }
    };

    for block in &section.blocks {
        match block {
            ContentBlock::Heading { level, text } => {
                while heading_stack.last().is_some_and(|(lvl, _)| *lvl >= *level) {
                    heading_stack.pop();
                }
                heading_stack.push((*level, text.clone()));
                pending_heading_lines.push(text.clone());
            }
            ContentBlock::Paragraph(text) => {
                let heading_snapshot = current_heading_breadcrumb(heading_stack);
                let combined = attach_pending_headings(&mut pending_heading_lines, text);
                for piece in split_oversized_unit(&combined, chunk_size) {
                    push_unit(
                        piece,
                        &heading_snapshot,
                        &mut current_units,
                        &mut current_size,
                        &mut chunk_heading,
                        &mut chunks,
                    );
                }
            }
            ContentBlock::ListItem {
                level,
                marker,
                text,
            } => {
                let heading_snapshot = current_heading_breadcrumb(heading_stack);
                let indent = "  ".repeat(*level as usize);
                let prefix = match marker {
                    Some(m) => format!("{}{} ", indent, m),
                    None => indent,
                };
                let formatted = format!("{}{}", prefix, text);
                let combined = attach_pending_headings(&mut pending_heading_lines, &formatted);
                for piece in split_oversized_unit(&combined, chunk_size) {
                    push_unit(
                        piece,
                        &heading_snapshot,
                        &mut current_units,
                        &mut current_size,
                        &mut chunk_heading,
                        &mut chunks,
                    );
                }
            }
            ContentBlock::CodeBlock { language, code } => {
                let heading_snapshot = current_heading_breadcrumb(heading_stack);
                let lang = language.as_deref().unwrap_or("");
                let formatted = format!("```{}\n{}\n```", lang, code);
                let combined = attach_pending_headings(&mut pending_heading_lines, &formatted);

                for piece in split_code_block(&combined, chunk_size) {
                    push_unit(
                        piece,
                        &heading_snapshot,
                        &mut current_units,
                        &mut current_size,
                        &mut chunk_heading,
                        &mut chunks,
                    );
                }
            }
            ContentBlock::Table { headers, rows } => {
                let heading_snapshot = current_heading_breadcrumb(heading_stack);
                let heading_prefix = if pending_heading_lines.is_empty() {
                    None
                } else {
                    Some(pending_heading_lines.drain(..).collect::<Vec<_>>().join(" - "))
                };

                let table_chunks = format_table_units(headers, rows, heading_prefix.as_deref(), chunk_size);
                for table_unit in table_chunks {
                    // Flush before a table chunk that itself fills most of a chunk so headers stay clear.
                    if !current_units.is_empty()
                        && current_size + 2 + table_unit.chars().count() > chunk_size
                    {
                        flush_current(
                            &mut current_units,
                            &mut current_size,
                            &chunk_heading,
                            &mut chunks,
                            false,
                        );
                    }
                    push_unit(
                        table_unit,
                        &heading_snapshot,
                        &mut current_units,
                        &mut current_size,
                        &mut chunk_heading,
                        &mut chunks,
                    );
                }
            }
        }
    }

    // Don't drop a trailing heading.
    if !pending_heading_lines.is_empty() {
        let trailing = pending_heading_lines.join(" - ");
        let heading_snapshot = current_heading_breadcrumb(heading_stack);
        push_unit(
            trailing,
            &heading_snapshot,
            &mut current_units,
            &mut current_size,
            &mut chunk_heading,
            &mut chunks,
        );
    }

    flush_current(
        &mut current_units,
        &mut current_size,
        &chunk_heading,
        &mut chunks,
        false,
    );

    chunks
}

fn current_heading_breadcrumb(stack: &[(u8, String)]) -> Option<String> {
    if stack.is_empty() {
        None
    } else {
        Some(
            stack
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(" > "),
        )
    }
}

fn attach_pending_headings(pending: &mut Vec<String>, body: &str) -> String {
    if pending.is_empty() {
        return body.to_string();
    }
    let heading = pending.drain(..).collect::<Vec<_>>().join(" - ");
    format!("{}\n{}", heading, body)
}

fn prepend_context_prefix(
    body: &str,
    doc_title: Option<&str>,
    section_label: Option<&str>,
) -> String {
    match (doc_title, section_label) {
        (Some(title), Some(label)) if !body.starts_with(label) => {
            format!("[{} | {}]\n{}", title, label, body)
        }
        (Some(title), None) => format!("[{}]\n{}", title, body),
        (None, Some(label)) => format!("[{}]\n{}", label, body),
        _ => body.to_string(),
    }
}

/// Render a table into chunk-sized units while repeating the header row at the top of each unit.
fn format_table_units(
    headers: &[String],
    rows: &[Vec<String>],
    heading_prefix: Option<&str>,
    max_size: usize,
) -> Vec<String> {
    let has_headers = headers.iter().any(|h| !h.is_empty());

    let format_row = |row: &[String]| -> String {
        if has_headers {
            row.iter()
                .enumerate()
                .filter_map(|(i, cell)| {
                    if cell.is_empty() {
                        return None;
                    }
                    let col = headers.get(i).map(|h| h.as_str()).unwrap_or("");
                    if col.is_empty() {
                        Some(cell.clone())
                    } else {
                        Some(format!("{}: {}", col, cell))
                    }
                })
                .collect::<Vec<_>>()
                .join(" | ")
        } else {
            row.iter()
                .filter(|c| !c.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" | ")
        }
    };

    let header_line = if has_headers {
        let joined = headers
            .iter()
            .filter(|h| !h.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" | ");
        let mut prefix = String::new();
        if let Some(h) = heading_prefix {
            prefix.push_str(h);
            prefix.push('\n');
        }
        prefix.push_str("Columns: ");
        prefix.push_str(&joined);
        prefix
    } else if let Some(h) = heading_prefix {
        h.to_string()
    } else {
        String::new()
    };

    if rows.is_empty() {
        return if header_line.is_empty() {
            vec![]
        } else {
            split_oversized_unit(&header_line, max_size)
        };
    }

    let mut units = Vec::new();
    let mut current = header_line.clone();

    for row in rows {
        let line = format_row(row);
        if line.is_empty() {
            continue;
        }

        // If a single row exceeds max_size, flush and split it.
        if line.chars().count() > max_size {
            if !current.is_empty() && current != header_line {
                units.push(current);
                current = header_line.clone();
            }
            units.extend(split_long_text_by_words(&line, max_size));
            continue;
        }

        let additional = if current.is_empty() {
            line.chars().count()
        } else {
            current.chars().count() + 1 + line.chars().count()
        };

        if additional > max_size && !current.is_empty() && current != header_line {
            units.push(current);
            current = if header_line.is_empty() {
                line
            } else {
                format!("{}\n{}", header_line, line)
            };
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(&line);
        }
    }

    if !current.is_empty() {
        units.push(current);
    }

    units
}

fn split_code_block(text: &str, max_size: usize) -> Vec<String> {
    if text.chars().count() <= max_size {
        return vec![text.to_string()];
    }

    let mut result = Vec::new();
    let mut current = String::new();

    for line in text.lines() {
        let line_size = line.chars().count();
        if line_size > max_size {
            if !current.is_empty() {
                result.push(current);
                current = String::new();
            }
            result.extend(split_long_text_by_words(line, max_size));
            continue;
        }

        let additional = if current.is_empty() {
            line_size
        } else {
            current.chars().count() + 1 + line_size
        };

        if additional > max_size && !current.is_empty() {
            result.push(current);
            current = line.to_string();
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }

    if !current.is_empty() {
        result.push(current);
    }

    result
}

/// Split a large unit at sentence boundaries first, then word boundaries.
fn split_oversized_unit(text: &str, max_size: usize) -> Vec<String> {
    if text.chars().count() <= max_size {
        return vec![text.to_string()];
    }

    let sentences = split_sentences(text);
    let mut result = Vec::new();
    let mut current = String::new();

    for sentence in sentences {
        let sentence_size = sentence.chars().count();

        if sentence_size > max_size {
            if !current.is_empty() {
                result.push(current);
                current = String::new();
            }

            result.extend(split_long_text_by_words(&sentence, max_size));
            continue;
        }

        let additional_size = if current.is_empty() {
            sentence_size
        } else {
            current.chars().count() + 1 + sentence_size
        };

        if additional_size > max_size {
            result.push(current);
            current = sentence;
        } else {
            if !current.is_empty() {
                current.push(' ');
            }

            current.push_str(&sentence);
        }
    }

    if !current.is_empty() {
        result.push(current);
    }

    result
}

fn split_long_text_by_words(text: &str, max_size: usize) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        // Hard-split a single unbroken token longer than max_size.
        if word_len > max_size {
            if !current.is_empty() {
                result.push(current);
                current = String::new();
            }
            let chars: Vec<char> = word.chars().collect();
            for chunk in chars.chunks(max_size) {
                result.push(chunk.iter().collect());
            }
            continue;
        }

        let additional = if current.is_empty() {
            word_len
        } else {
            current.chars().count() + 1 + word_len
        };

        if additional > max_size && !current.is_empty() {
            result.push(current);
            current = String::new();
        }

        if !current.is_empty() {
            current.push(' ');
        }

        current.push_str(word);
    }

    if !current.is_empty() {
        result.push(current);
    }

    result
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut start = 0;

    for (index, character) in text.char_indices() {
        if !matches!(character, '.' | '?' | '!') {
            continue;
        }

        let end = index + character.len_utf8();

        let next_is_boundary = text[end..].chars().next().is_none_or(char::is_whitespace);

        if next_is_boundary {
            let sentence = text[start..end].trim();

            if !sentence.is_empty() {
                result.push(sentence.to_string());
            }

            start = end;
        }
    }

    let remaining = text[start..].trim();

    if !remaining.is_empty() {
        result.push(remaining.to_string());
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractors::SupportedFormat;

    #[test]
    fn respects_section_boundaries_and_tracks_headings() {
        let doc = ExtractedDocument {
            format: SupportedFormat::Pptx,
            title: Some("Systems".to_string()),
            sections: vec![
                DocumentSection::new(
                    Some("Slide 1".to_string()),
                    Some(1),
                    vec![
                        ContentBlock::Heading {
                            level: 1,
                            text: "Caching".to_string(),
                        },
                        ContentBlock::Paragraph("Moka provides in-memory caching.".to_string()),
                    ],
                ),
                DocumentSection::new(
                    Some("Slide 2".to_string()),
                    Some(2),
                    vec![
                        ContentBlock::Heading {
                            level: 2,
                            text: "Redis".to_string(),
                        },
                        ContentBlock::Paragraph("Redis supports distributed caches.".to_string()),
                    ],
                ),
            ],
        };

        let chunks = chunk_document(&doc, 500, 50);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].section_label.as_deref(), Some("Slide 1"));
        assert_eq!(chunks[0].heading.as_deref(), Some("Caching"));
        assert!(chunks[0].content.contains("Systems | Slide 1"));
        assert_eq!(chunks[1].section_label.as_deref(), Some("Slide 2"));
        assert_eq!(chunks[1].heading.as_deref(), Some("Redis"));
        assert!(chunks[1].content.contains("Redis supports distributed caches."));
    }

    #[test]
    fn repeats_table_headers_across_split_chunks() {
        let rows: Vec<Vec<String>> = (0..12)
            .map(|i| vec![format!("Item {}", i), format!("Description number {}", i)])
            .collect();

        let doc = ExtractedDocument {
            format: SupportedFormat::Csv,
            title: None,
            sections: vec![DocumentSection::new(
                Some("Sheet: Inventory".to_string()),
                Some(1),
                vec![ContentBlock::Table {
                    headers: vec!["Name".to_string(), "Notes".to_string()],
                    rows,
                }],
            )],
        };

        let chunks = chunk_document(&doc, 160, 20);
        assert!(chunks.len() > 1, "expected table to split into multiple chunks");
        for chunk in &chunks {
            assert!(
                chunk.content.contains("Columns: Name | Notes"),
                "missing repeated header in chunk: {}",
                chunk.content
            );
        }
    }
}
