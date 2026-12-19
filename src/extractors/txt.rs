use anyhow::Result;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    if bytes.is_empty() {
        anyhow::bail!("TXT file is empty");
    }

    // Reject obvious binary files masquerading as .txt.
    if bytes.iter().take(1024).any(|&b| b == 0) {
        anyhow::bail!("TXT file appears to contain binary data");
    }

    let raw = String::from_utf8_lossy(bytes);
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");

    let mut blocks = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();

    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_paragraph(&mut current_lines, &mut blocks);
        } else {
            current_lines.push(trimmed);
        }
    }
    flush_paragraph(&mut current_lines, &mut blocks);

    if blocks.is_empty() {
        anyhow::bail!("No extractable text found in TXT file");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Txt,
        title: None,
        sections: vec![DocumentSection::new(None, None, blocks)],
    })
}

fn flush_paragraph(lines: &mut Vec<&str>, blocks: &mut Vec<ContentBlock>) {
    if lines.is_empty() {
        return;
    }
    let text = lines.join("\n");
    lines.clear();
    if !text.trim().is_empty() {
        blocks.push(ContentBlock::Paragraph(text));
    }
}
