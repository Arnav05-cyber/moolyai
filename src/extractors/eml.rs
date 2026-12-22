use anyhow::Result;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract_eml(bytes: &[u8]) -> Result<ExtractedDocument> {
    let raw = String::from_utf8_lossy(bytes);
    let normalized = raw.replace("\r\n", "\n");
    let (headers, body) = normalized.split_once("\n\n").unwrap_or((&normalized, ""));
    let mut blocks = Vec::new();
    let mut subject = None;

    let mut header_lines: Vec<String> = Vec::new();
    for line in headers.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(last) = header_lines.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
        } else if !line.trim().is_empty() {
            header_lines.push(line.trim().to_string());
        }
    }
    let mut meta = Vec::new();
    for line in header_lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = decode_mime_words(v.trim());
            if key == "subject" {
                subject = Some(val.clone());
            }
            if matches!(key.as_str(), "subject" | "from" | "to" | "cc" | "date" | "reply-to") {
                meta.push(format!("{}: {}", title_case(&key), val));
            }
        }
    }
    if !meta.is_empty() {
        blocks.push(ContentBlock::Paragraph(meta.join("\n")));
    }

    let text = extract_body_text(body);
    if !text.trim().is_empty() {
        blocks.push(ContentBlock::Paragraph(text.trim().to_string()));
    }
    if blocks.is_empty() {
        blocks.push(ContentBlock::Paragraph(
            "Email message contained no readable headers or body text.".to_string(),
        ));
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Eml,
        title: subject,
        sections: vec![DocumentSection::new(Some("Email".to_string()), Some(1), blocks)],
    })
}

fn extract_body_text(body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    if let Some(pos) = lower.find("content-type: text/plain") {
        let rest = &body[pos..];
        if let Some((_, after)) = rest.split_once("\n\n") {
            let candidate = strip_mime_boundary(after);
            if !candidate.trim().is_empty() {
                return decode_quoted_printable(&candidate);
            }
        }
    }
    let plain = if lower.contains("content-type: text/html") {
        strip_html(body)
    } else {
        strip_mime_boundary(body)
    };
    decode_quoted_printable(&plain)
}

fn strip_mime_boundary(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim_start().starts_with("--") && !l.starts_with("Content-"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_quoted_printable(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len() {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(v) = u8::from_str_radix(hex, 16) {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn decode_mime_words(val: &str) -> String {
    let mut result = String::new();
    let mut rest = val;
    while let Some(start) = rest.find("=?") {
        result.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("?=") else {
            result.push_str(&rest[start..]);
            return result;
        };
        let token = &after[..end];
        let parts: Vec<&str> = token.splitn(3, '?').collect();
        let decoded = if parts.len() == 3 {
            match parts[1].to_ascii_uppercase().as_str() {
                "Q" => decode_quoted_printable(&parts[2].replace('_', " ")),
                "B" => base64_decode(parts[2]),
                _ => token.to_string(),
            }
        } else {
            token.to_string()
        };
        result.push_str(&decoded);
        rest = &after[end + 2..];
    }
    result.push_str(rest);
    result.trim().to_string()
}

fn base64_decode(input: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut vals = Vec::new();
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        if let Some(pos) = TABLE.iter().position(|c| *c == b) {
            vals.push(pos as u8);
        }
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        if chunk.len() >= 2 {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
        }
        if chunk.len() >= 3 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() >= 4 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Outlook .msg is an OLE compound file; without an OLE parser we recover
/// human-readable UTF-16LE/ASCII strings so subjects and message bodies remain
/// searchable. The raw file is never executed or modified.
pub fn extract_msg(bytes: &[u8]) -> Result<ExtractedDocument> {
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    for pair in bytes.chunks_exact(2) {
        let code = u16::from_le_bytes([pair[0], pair[1]]);
        let ch = char::from_u32(code as u32);
        match ch {
            Some(c) if !c.is_control() || c == '\n' || c == '\r' || c == '\t' => current.push(c),
            _ => {
                if current.chars().filter(|c| c.is_alphanumeric()).count() >= 4 {
                    chunks.push(current.trim().to_string());
                }
                current.clear();
            }
        }
        if current.len() > 4000 {
            chunks.push(current.trim().to_string());
            current.clear();
        }
    }
    if current.chars().filter(|c| c.is_alphanumeric()).count() >= 4 {
        chunks.push(current.trim().to_string());
    }

    let mut ascii = String::new();
    for &b in bytes {
        if b.is_ascii_graphic() || b == b' ' || b == b'\n' || b == b'\r' || b == b'\t' {
            ascii.push(b as char);
        } else {
            if ascii.chars().filter(|c| c.is_alphanumeric()).count() >= 5 {
                chunks.push(ascii.trim().to_string());
            }
            ascii.clear();
        }
        if ascii.len() > 4000 {
            chunks.push(ascii.trim().to_string());
            ascii.clear();
        }
    }

    let mut seen = std::collections::HashSet::new();
    let joined = chunks
        .into_iter()
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .take(80)
        .collect::<Vec<_>>()
        .join("\n");

    let text = if joined.trim().is_empty() {
        "Outlook message contained no readable text.".to_string()
    } else {
        joined
    };
    Ok(ExtractedDocument {
        format: SupportedFormat::Msg,
        title: Some("Outlook Message".to_string()),
        sections: vec![DocumentSection::new(
            Some("Email".to_string()),
            Some(1),
            vec![ContentBlock::Paragraph(text)],
        )],
    })
}
