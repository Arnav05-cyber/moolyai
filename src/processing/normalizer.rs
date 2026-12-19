use crate::extractors::{ContentBlock, DocumentSection, ExtractedDocument};

/// Clean and standardize extracted document content while preserving structure
/// (including indentation inside code blocks and table cell boundaries).
pub fn normalize_document(mut doc: ExtractedDocument) -> ExtractedDocument {
    doc.title = doc
        .title
        .map(|t| normalize_inline(&t))
        .filter(|t| !t.is_empty());

    doc.sections = doc
        .sections
        .into_iter()
        .filter_map(normalize_section)
        .collect();

    doc
}

fn normalize_section(mut section: DocumentSection) -> Option<DocumentSection> {
    section.label = section
        .label
        .map(|l| normalize_inline(&l))
        .filter(|l| !l.is_empty());

    section.blocks = section
        .blocks
        .into_iter()
        .filter_map(normalize_block)
        .collect();

    if section.blocks.is_empty() {
        None
    } else {
        Some(section)
    }
}

fn normalize_block(block: ContentBlock) -> Option<ContentBlock> {
    match block {
        ContentBlock::Heading { level, text } => {
            let text = normalize_inline(&text);
            if text.is_empty() {
                None
            } else {
                Some(ContentBlock::Heading {
                    level: level.clamp(1, 6),
                    text,
                })
            }
        }
        ContentBlock::Paragraph(text) => {
            let text = normalize_inline(&text);
            if text.is_empty() {
                None
            } else {
                Some(ContentBlock::Paragraph(text))
            }
        }
        ContentBlock::ListItem {
            level,
            marker,
            text,
        } => {
            let text = normalize_inline(&text);
            if text.is_empty() {
                None
            } else {
                Some(ContentBlock::ListItem {
                    level,
                    marker: marker
                        .map(|m| normalize_inline(&m))
                        .filter(|m| !m.is_empty()),
                    text,
                })
            }
        }
        ContentBlock::Table { headers, rows } => {
            let headers: Vec<String> = headers.into_iter().map(|h| normalize_inline(&h)).collect();
            let rows: Vec<Vec<String>> = rows
                .into_iter()
                .map(|row| row.into_iter().map(|c| normalize_inline(&c)).collect())
                .filter(|row: &Vec<String>| row.iter().any(|c| !c.is_empty()))
                .collect();

            if rows.is_empty() && headers.iter().all(|h| h.is_empty()) {
                None
            } else {
                Some(ContentBlock::Table { headers, rows })
            }
        }
        ContentBlock::CodeBlock { language, code } => {
            let code = normalize_code(&code);
            if code.is_empty() {
                None
            } else {
                Some(ContentBlock::CodeBlock {
                    language: language
                        .map(|l| normalize_inline(&l))
                        .filter(|l| !l.is_empty()),
                    code,
                })
            }
        }
    }
}

/// Normalize line endings, strip non-printable control characters, and collapse whitespace.
pub fn normalize_inline(text: &str) -> String {
    let cleaned = strip_control_chars(text, false);
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalize line endings and strip non-printable control chars while preserving indentation.
pub fn normalize_code(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned = strip_control_chars(&normalized, true);
    cleaned.trim_matches('\n').to_string()
}

fn strip_control_chars(text: &str, keep_newlines_and_tabs: bool) -> String {
    text.chars()
        .filter(|&c| {
            if !c.is_control() {
                return true;
            }
            if keep_newlines_and_tabs {
                matches!(c, '\n' | '\t')
            } else {
                c.is_whitespace()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractors::SupportedFormat;

    #[test]
    fn cleans_inline_text_and_preserves_code_indentation() {
        let doc = ExtractedDocument {
            format: SupportedFormat::Markdown,
            title: Some("  My\t\tDoc  ".to_string()),
            sections: vec![DocumentSection::new(
                None,
                None,
                vec![
                    ContentBlock::Paragraph("Hello\x00   world\r\n\tagain".to_string()),
                    ContentBlock::CodeBlock {
                        language: Some("rust".to_string()),
                        code: "\nfn main() {\r\n    println!(\"hi\");\r\n}\n".to_string(),
                    },
                    ContentBlock::Paragraph("   ".to_string()),
                ],
            )],
        };

        let normalized = normalize_document(doc);
        assert_eq!(normalized.title.as_deref(), Some("My Doc"));
        assert_eq!(normalized.sections[0].blocks.len(), 2);
        assert_eq!(
            normalized.sections[0].blocks[0],
            ContentBlock::Paragraph("Hello world again".to_string())
        );
        assert_eq!(
            normalized.sections[0].blocks[1],
            ContentBlock::CodeBlock {
                language: Some("rust".to_string()),
                code: "fn main() {\n    println!(\"hi\");\n}".to_string(),
            }
        );
    }
}
