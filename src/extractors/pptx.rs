use std::io::{Cursor, Read};

use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

/// Extract text per slide (plus speaker notes when present) from a PPTX archive.
pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).context("Failed to open PPTX as ZIP archive")?;

    let mut slides: Vec<(usize, String)> = Vec::new();
    for i in 0..archive.len() {
        let Ok(file) = archive.by_index(i) else {
            continue;
        };
        let name = file.name().to_string();
        if let Some(num) = parse_numbered_xml(&name, "ppt/slides/slide", ".xml") {
            slides.push((num, name));
        }
    }

    slides.sort_by_key(|(num, _)| *num);

    let mut sections = Vec::new();
    let mut title: Option<String> = None;

    for (slide_num, slide_path) in slides {
        let slide_xml = read_zip_entry(&mut archive, &slide_path)?;
        let slide_paragraphs = extract_drawingml_paragraphs(&slide_xml)?;

        let mut blocks = Vec::new();
        for (idx, para) in slide_paragraphs.into_iter().enumerate() {
            if idx == 0 && slide_num == 1 && title.is_none() && para.chars().count() <= 120 {
                title = Some(para.clone());
                blocks.push(ContentBlock::Heading {
                    level: 1,
                    text: para,
                });
            } else if idx == 0 && para.chars().count() <= 120 && !para.ends_with('.') {
                blocks.push(ContentBlock::Heading {
                    level: 2,
                    text: para,
                });
            } else {
                blocks.push(ContentBlock::Paragraph(para));
            }
        }

        // Include speaker notes when available.
        let notes_path = format!("ppt/notesSlides/notesSlide{}.xml", slide_num);
        if let Ok(notes_xml) = read_zip_entry(&mut archive, &notes_path) {
            if let Ok(note_paragraphs) = extract_drawingml_paragraphs(&notes_xml) {
                // Filter out lone slide number placeholders often emitted in notesSlides.
                let filtered: Vec<String> = note_paragraphs
                    .into_iter()
                    .filter(|p| p.trim() != slide_num.to_string())
                    .collect();

                if !filtered.is_empty() {
                    blocks.push(ContentBlock::Heading {
                        level: 3,
                        text: "Speaker Notes".to_string(),
                    });
                    for note in filtered {
                        blocks.push(ContentBlock::Paragraph(note));
                    }
                }
            }
        }

        if !blocks.is_empty() {
            sections.push(DocumentSection::new(
                Some(format!("Slide {}", slide_num)),
                Some(slide_num),
                blocks,
            ));
        }
    }

    if sections.is_empty() {
        anyhow::bail!("No extractable text found in PPTX");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Pptx,
        title,
        sections,
    })
}

fn parse_numbered_xml(name: &str, prefix: &str, suffix: &str) -> Option<usize> {
    let rest = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok()
}

fn read_zip_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String> {
    let mut entry = archive
        .by_name(name)
        .with_context(|| format!("Missing entry {} in PPTX", name))?;
    let mut xml = String::new();
    entry
        .read_to_string(&mut xml)
        .with_context(|| format!("Failed to read {} as UTF-8", name))?;
    Ok(xml)
}

/// Parse DrawingML XML (`<a:p>` paragraphs containing `<a:t>` text runs and `<a:br/>` breaks).
fn extract_drawingml_paragraphs(xml: &str) -> Result<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut buf = Vec::new();
    let mut paragraphs = Vec::new();
    let mut current_para = String::new();
    let mut in_paragraph = false;
    let mut in_text = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"a:p" => {
                    in_paragraph = true;
                    current_para.clear();
                }
                b"a:t" if in_paragraph => {
                    in_text = true;
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if in_paragraph && e.name().as_ref() == b"a:br" {
                    current_para.push('\n');
                }
            }
            Ok(Event::Text(e)) if in_text => {
                let text = e.unescape().context("Failed to unescape PPTX XML text")?;
                current_para.push_str(&text);
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"a:t" => {
                    in_text = false;
                }
                b"a:p" => {
                    let trimmed = current_para.trim();
                    if !trimmed.is_empty() {
                        paragraphs.push(trimmed.to_string());
                    }
                    current_para.clear();
                    in_paragraph = false;
                    in_text = false;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(e).context("Failed to parse PPTX XML"),
            _ => {}
        }
        buf.clear();
    }

    Ok(paragraphs)
}
