use anyhow::Result;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

/// Media fallback extractor. Video/audio is indexed by metadata when no
/// sidecar transcript is present; `DocumentService` automatically appends
/// `<file>.txt`, `<file>.transcript.txt`, `.srt`, or `.vtt` sidecars when found.
pub fn extract(bytes: &[u8], format: SupportedFormat) -> Result<ExtractedDocument> {
    let kind = match format {
        SupportedFormat::Audio => "Audio",
        SupportedFormat::Video => "Video",
        _ => "Media",
    };
    let size_kb = bytes.len() as f64 / 1024.0;
    let text = format!(
        "{} file ({:.1} KB). No embedded transcript was extracted. Add a sidecar transcript file with the same base name and .txt/.srt/.vtt extension to make spoken content searchable.",
        kind, size_kb
    );
    Ok(ExtractedDocument {
        format,
        title: None,
        sections: vec![DocumentSection::new(
            Some("Media Metadata".to_string()),
            Some(1),
            vec![ContentBlock::Paragraph(text)],
        )],
    })
}
