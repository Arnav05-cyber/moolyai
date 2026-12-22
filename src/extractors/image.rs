use std::fs;
use std::process::Command;

use anyhow::Result;
use uuid::Uuid;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

/// Extract image text using Tesseract when installed, otherwise fall back to
/// image metadata so the image is still discoverable by filename/type.
pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let (w, h, fmt) = image_dimensions(bytes);
    let mut sections = Vec::new();

    if let Some(text) = try_tesseract(bytes) {
        let cleaned: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if !cleaned.is_empty() {
            sections.push(DocumentSection::new(
                Some("OCR Text".to_string()),
                Some(1),
                vec![ContentBlock::Paragraph(cleaned.join("\n"))],
            ));
        }
    }

    if sections.is_empty() {
        let dims = match (w, h) {
            (Some(w), Some(h)) => format!(" ({}x{} px)", w, h),
            _ => String::new(),
        };
        sections.push(DocumentSection::new(
            Some("Image Metadata".to_string()),
            Some(1),
            vec![ContentBlock::Paragraph(format!(
                "Image file ({}){}. No OCR text was extracted. Add a sidecar text file (same name with .txt) or install Tesseract OCR for searchable text.",
                fmt, dims
            ))],
        ));
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Image,
        title: None,
        sections,
    })
}

fn try_tesseract(bytes: &[u8]) -> Option<String> {
    let tmp = std::env::temp_dir().join(format!("folio_ocr_{}.img", Uuid::new_v4()));
    if fs::write(&tmp, bytes).is_err() {
        return None;
    }
    let output = Command::new("tesseract")
        .arg(&tmp)
        .arg("stdout")
        .arg("--psm")
        .arg("3")
        .output();
    let _ = fs::remove_file(&tmp);
    let out = output.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn image_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>, &'static str) {
    if bytes.len() >= 24 && bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (Some(w), Some(h), "PNG");
    }
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return (Some(w), Some(h), "GIF");
    }
    if bytes.len() >= 2 && bytes.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if marker >= 0xC0 && marker <= 0xCF && marker != 0xC4 && marker != 0xC8 && marker != 0xCC {
                let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                return (Some(w), Some(h), "JPEG");
            }
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
        return (None, None, "JPEG");
    }
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let h = u32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        return (Some(w), Some(h), "BMP");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return (None, None, "WebP");
    }
    (None, None, "unknown format")
}
