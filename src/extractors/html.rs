use anyhow::Result;
use scraper::{ElementRef, Html, Node, Selector};

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

const SKIPPED_TAGS: &[&str] = &[
    "script", "style", "noscript", "svg", "nav", "footer", "head", "iframe", "template",
];

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    if bytes.is_empty() {
        anyhow::bail!("HTML file is empty");
    }

    let raw = String::from_utf8_lossy(bytes);
    let document = Html::parse_document(&raw);

    let title_selector = Selector::parse("title").expect("valid selector");
    let title = document
        .select(&title_selector)
        .next()
        .map(|el| collect_text(el))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let body_selector = Selector::parse("body").expect("valid selector");
    let root = document
        .select(&body_selector)
        .next()
        .unwrap_or_else(|| document.root_element());

    let mut blocks = Vec::new();
    walk_element(root, 0, &mut blocks);

    if blocks.is_empty() {
        anyhow::bail!("No extractable text found in HTML file");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Html,
        title,
        sections: vec![DocumentSection::new(None, None, blocks)],
    })
}

fn walk_element(element: ElementRef<'_>, list_depth: u8, blocks: &mut Vec<ContentBlock>) {
    let tag = element.value().name().to_ascii_lowercase();

    if SKIPPED_TAGS.contains(&tag.as_str()) {
        return;
    }

    match tag.as_str() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = tag[1..].parse::<u8>().unwrap_or(2);
            let text = collect_text(element);
            if !text.is_empty() {
                blocks.push(ContentBlock::Heading { level, text });
            }
        }
        "p" | "blockquote" => {
            let text = collect_text(element);
            if !text.is_empty() {
                blocks.push(ContentBlock::Paragraph(text));
            }
        }
        "pre" => {
            let code = element.text().collect::<Vec<_>>().join("");
            if !code.trim().is_empty() {
                blocks.push(ContentBlock::CodeBlock {
                    language: None,
                    code,
                });
            }
        }
        "ul" | "ol" => {
            let is_ordered = tag == "ol";
            let mut item_num = 1usize;
            for child in element.children() {
                if let Some(child_el) = ElementRef::wrap(child) {
                    if child_el.value().name().eq_ignore_ascii_case("li") {
                        let marker = if is_ordered {
                            let m = format!("{}.", item_num);
                            item_num += 1;
                            Some(m)
                        } else {
                            Some("-".to_string())
                        };
                        extract_list_item(child_el, list_depth, marker, blocks);
                    } else {
                        walk_element(child_el, list_depth, blocks);
                    }
                }
            }
        }
        "table" => {
            if let Some(table) = extract_table(element) {
                blocks.push(table);
            }
        }
        _ => {
            let mut inline_buf = String::new();
            for child in element.children() {
                match child.value() {
                    Node::Text(t) => {
                        inline_buf.push_str(t);
                    }
                    Node::Element(_) => {
                        let child_el = ElementRef::wrap(child).expect("element node");
                        let child_tag = child_el.value().name().to_ascii_lowercase();
                        if is_block_tag(&child_tag) {
                            flush_inline(&mut inline_buf, blocks);
                            walk_element(child_el, list_depth, blocks);
                        } else if !SKIPPED_TAGS.contains(&child_tag.as_str()) {
                            inline_buf.push_str(&collect_text(child_el));
                        }
                    }
                    _ => {}
                }
            }
            flush_inline(&mut inline_buf, blocks);
        }
    }
}

fn extract_list_item(
    element: ElementRef<'_>,
    list_depth: u8,
    marker: Option<String>,
    blocks: &mut Vec<ContentBlock>,
) {
    let mut item_text = String::new();
    let mut nested_lists = Vec::new();

    for child in element.children() {
        match child.value() {
            Node::Text(t) => item_text.push_str(t),
            Node::Element(_) => {
                let child_el = ElementRef::wrap(child).expect("element node");
                let child_tag = child_el.value().name().to_ascii_lowercase();
                if matches!(child_tag.as_str(), "ul" | "ol") {
                    nested_lists.push(child_el);
                } else if !SKIPPED_TAGS.contains(&child_tag.as_str()) {
                    item_text.push(' ');
                    item_text.push_str(&collect_text(child_el));
                }
            }
            _ => {}
        }
    }

    let cleaned = collapse_ws(&item_text);
    if !cleaned.is_empty() {
        blocks.push(ContentBlock::ListItem {
            level: list_depth,
            marker,
            text: cleaned,
        });
    }

    for nested in nested_lists {
        walk_element(nested, list_depth.saturating_add(1), blocks);
    }
}

fn extract_table(table: ElementRef<'_>) -> Option<ContentBlock> {
    let tr_selector = Selector::parse("tr").expect("valid selector");
    let cell_selector = Selector::parse("th, td").expect("valid selector");
    let th_selector = Selector::parse("th").expect("valid selector");

    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();

    for tr in table.select(&tr_selector) {
        let cells: Vec<String> = tr
            .select(&cell_selector)
            .map(collect_text)
            .collect();

        if cells.iter().all(|c| c.is_empty()) {
            continue;
        }

        if headers.is_empty() && tr.select(&th_selector).next().is_some() {
            headers = cells;
        } else {
            rows.push(cells);
        }
    }

    if headers.is_empty() && !rows.is_empty() {
        headers = rows.remove(0);
    }

    if headers.is_empty() && rows.is_empty() {
        None
    } else {
        Some(ContentBlock::Table { headers, rows })
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "h1" | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "p"
            | "div"
            | "section"
            | "article"
            | "main"
            | "aside"
            | "header"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "figure"
            | "details"
            | "summary"
    )
}

fn flush_inline(buf: &mut String, blocks: &mut Vec<ContentBlock>) {
    let cleaned = collapse_ws(buf);
    buf.clear();
    if !cleaned.is_empty() {
        blocks.push(ContentBlock::Paragraph(cleaned));
    }
}

fn collect_text(element: ElementRef<'_>) -> String {
    let mut out = String::new();
    collect_text_recursive(element, &mut out);
    collapse_ws(&out)
}

fn collect_text_recursive(element: ElementRef<'_>, out: &mut String) {
    for child in element.children() {
        match child.value() {
            Node::Text(t) => {
                out.push_str(t);
            }
            Node::Element(_) => {
                let child_el = ElementRef::wrap(child).expect("element node");
                let tag = child_el.value().name().to_ascii_lowercase();
                if SKIPPED_TAGS.contains(&tag.as_str()) {
                    continue;
                }
                if tag == "br" {
                    out.push(' ');
                } else {
                    out.push(' ');
                    collect_text_recursive(child_el, out);
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
