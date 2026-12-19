use anyhow::Result;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    if bytes.is_empty() {
        anyhow::bail!("Markdown file is empty");
    }

    let raw = String::from_utf8_lossy(bytes);
    let text = raw.replace("\r\n", "\n").replace('\r', "\n");

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(&text, options);

    let mut blocks: Vec<ContentBlock> = Vec::new();
    let mut title: Option<String> = None;

    let mut heading_level: Option<u8> = None;
    let mut heading_buf = String::new();

    let mut in_paragraph = false;
    let mut para_buf = String::new();

    let mut list_stack: Vec<Option<u64>> = Vec::new(); // Some(next_num) for ordered, None for bullet
    let mut in_item = false;
    let mut item_buf = String::new();
    let mut item_marker: Option<String> = None;
    let mut item_level: u8 = 0;

    let mut in_code_block = false;
    let mut code_lang: Option<String> = None;
    let mut code_buf = String::new();

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();

    let flush_item = |in_item: &mut bool,
                      item_buf: &mut String,
                      item_marker: &mut Option<String>,
                      item_level: u8,
                      blocks: &mut Vec<ContentBlock>| {
        if *in_item {
            let content = item_buf.trim().to_string();
            if !content.is_empty() {
                blocks.push(ContentBlock::ListItem {
                    level: item_level,
                    marker: item_marker.take(),
                    text: content,
                });
            }
            item_buf.clear();
            *item_marker = None;
            *in_item = false;
        }
    };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_item(
                        &mut in_item,
                        &mut item_buf,
                        &mut item_marker,
                        item_level,
                        &mut blocks,
                    );
                    heading_level = Some(heading_level_to_u8(level));
                    heading_buf.clear();
                }
                Tag::Paragraph => {
                    if !in_item {
                        in_paragraph = true;
                        para_buf.clear();
                    }
                }
                Tag::List(start_index) => {
                    // Flush parent item text before descending into nested list.
                    if in_item && !item_buf.trim().is_empty() {
                        flush_item(
                            &mut in_item,
                            &mut item_buf,
                            &mut item_marker,
                            item_level,
                            &mut blocks,
                        );
                    }
                    list_stack.push(start_index);
                }
                Tag::Item => {
                    item_level = list_stack.len().saturating_sub(1).min(u8::MAX as usize) as u8;
                    item_marker = match list_stack.last_mut() {
                        Some(Some(num)) => {
                            let m = format!("{}.", *num);
                            *num += 1;
                            Some(m)
                        }
                        _ => Some("-".to_string()),
                    };
                    item_buf.clear();
                    in_item = true;
                }
                Tag::CodeBlock(kind) => {
                    flush_item(
                        &mut in_item,
                        &mut item_buf,
                        &mut item_marker,
                        item_level,
                        &mut blocks,
                    );
                    in_code_block = true;
                    code_buf.clear();
                    code_lang = match kind {
                        CodeBlockKind::Fenced(lang) => {
                            let l = lang.trim();
                            if l.is_empty() {
                                None
                            } else {
                                Some(l.to_string())
                            }
                        }
                        CodeBlockKind::Indented => None,
                    };
                }
                Tag::Table(_) => {
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                }
                Tag::TableCell => {
                    current_cell.clear();
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    if let Some(level) = heading_level.take() {
                        let content = heading_buf.trim().to_string();
                        if !content.is_empty() {
                            if title.is_none() && level == 1 {
                                title = Some(content.clone());
                            }
                            blocks.push(ContentBlock::Heading {
                                level,
                                text: content,
                            });
                        }
                        heading_buf.clear();
                    }
                }
                TagEnd::Paragraph => {
                    if in_paragraph {
                        let content = para_buf.trim().to_string();
                        if !content.is_empty() {
                            blocks.push(ContentBlock::Paragraph(content));
                        }
                        para_buf.clear();
                        in_paragraph = false;
                    }
                }
                TagEnd::Item => {
                    flush_item(
                        &mut in_item,
                        &mut item_buf,
                        &mut item_marker,
                        item_level,
                        &mut blocks,
                    );
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::CodeBlock => {
                    if in_code_block {
                        let code = code_buf.trim_end_matches('\n').to_string();
                        if !code.trim().is_empty() {
                            blocks.push(ContentBlock::CodeBlock {
                                language: code_lang.take(),
                                code,
                            });
                        }
                        code_buf.clear();
                        code_lang = None;
                        in_code_block = false;
                    }
                }
                TagEnd::TableCell => {
                    current_row.push(current_cell.trim().to_string());
                    current_cell.clear();
                }
                TagEnd::TableHead => {
                    table_headers = std::mem::take(&mut current_row);
                    in_table_head = false;
                }
                TagEnd::TableRow => {
                    if !in_table_head && !current_row.is_empty() {
                        table_rows.push(std::mem::take(&mut current_row));
                    }
                }
                TagEnd::Table => {
                    if !table_headers.is_empty() || !table_rows.is_empty() {
                        blocks.push(ContentBlock::Table {
                            headers: std::mem::take(&mut table_headers),
                            rows: std::mem::take(&mut table_rows),
                        });
                    }
                    in_table = false;
                }
                _ => {}
            },
            Event::Text(t) => {
                append_text(
                    &t,
                    in_code_block,
                    &mut code_buf,
                    in_table,
                    &mut current_cell,
                    heading_level.is_some(),
                    &mut heading_buf,
                    in_item,
                    &mut item_buf,
                    in_paragraph,
                    &mut para_buf,
                );
            }
            Event::Code(c) => {
                let inline = format!("`{}`", c);
                append_text(
                    &inline,
                    in_code_block,
                    &mut code_buf,
                    in_table,
                    &mut current_cell,
                    heading_level.is_some(),
                    &mut heading_buf,
                    in_item,
                    &mut item_buf,
                    in_paragraph,
                    &mut para_buf,
                );
            }
            Event::SoftBreak | Event::HardBreak => {
                let sep = if in_code_block { "\n" } else { " " };
                append_text(
                    sep,
                    in_code_block,
                    &mut code_buf,
                    in_table,
                    &mut current_cell,
                    heading_level.is_some(),
                    &mut heading_buf,
                    in_item,
                    &mut item_buf,
                    in_paragraph,
                    &mut para_buf,
                );
            }
            Event::TaskListMarker(checked) => {
                let mark = if checked { "[x] " } else { "[ ] " };
                if in_item {
                    item_buf.push_str(mark);
                }
            }
            _ => {}
        }
    }

    if blocks.is_empty() {
        anyhow::bail!("No extractable text found in Markdown file");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Markdown,
        title,
        sections: vec![DocumentSection::new(None, None, blocks)],
    })
}

#[allow(clippy::too_many_arguments)]
fn append_text(
    text: &str,
    in_code_block: bool,
    code_buf: &mut String,
    in_table: bool,
    current_cell: &mut String,
    in_heading: bool,
    heading_buf: &mut String,
    in_item: bool,
    item_buf: &mut String,
    in_paragraph: bool,
    para_buf: &mut String,
) {
    if in_code_block {
        code_buf.push_str(text);
    } else if in_table {
        current_cell.push_str(text);
    } else if in_heading {
        heading_buf.push_str(text);
    } else if in_item {
        item_buf.push_str(text);
    } else if in_paragraph {
        para_buf.push_str(text);
    }
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}
