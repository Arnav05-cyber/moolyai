pub mod csv;
pub mod docx;
pub mod eml;
pub mod html;
pub mod image;
pub mod markdown;
pub mod media;
pub(crate) mod ocr;
pub mod pdf;
pub mod pptx;
pub mod txt;
pub mod xlsx;

use anyhow::Result;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedFormat {
    Pdf,
    Docx,
    Txt,
    Markdown,
    Pptx,
    Html,
    Xlsx,
    Csv,
    Image,
    Eml,
    Msg,
    Audio,
    Video,
}

impl SupportedFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        if is_ignored_file(path) {
            return None;
        }

        let ext = path.extension()?.to_str()?;

        match ext.to_ascii_lowercase().as_str() {
            "pdf" => Some(Self::Pdf),
            "docx" => Some(Self::Docx),
            "txt" => Some(Self::Txt),
            "md" | "markdown" => Some(Self::Markdown),
            "pptx" => Some(Self::Pptx),
            "html" | "htm" => Some(Self::Html),
            "xlsx" => Some(Self::Xlsx),
            "csv" => Some(Self::Csv),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "webp" => Some(Self::Image),
            "eml" => Some(Self::Eml),
            "msg" => Some(Self::Msg),
            "mp3" | "wav" | "m4a" | "flac" | "ogg" | "aac" => Some(Self::Audio),
            "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => Some(Self::Video),
            _ => None,
        }
    }

    pub fn is_supported_path(path: &Path) -> bool {
        Self::from_path(path).is_some()
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Txt => "txt",
            Self::Markdown => "markdown",
            Self::Pptx => "pptx",
            Self::Html => "html",
            Self::Xlsx => "xlsx",
            Self::Csv => "csv",
            Self::Image => "image",
            Self::Eml => "eml",
            Self::Msg => "msg",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }
}

/// Returns true for temporary, lock, backup, or hidden files/paths that should never be ingested.
pub fn is_ignored_file(path: &Path) -> bool {
    // Reject anything inside hidden or backup directories (e.g., `.assistant_backups/`).
    if path.components().any(|comp| {
        if let std::path::Component::Normal(os) = comp {
            os.to_str().is_some_and(|s| s.starts_with('.') || s.eq_ignore_ascii_case(".assistant_backups"))
        } else {
            false
        }
    }) {
        return true;
    }

    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return true;
    };

    if file_name.starts_with("~$") || file_name.starts_with('.') {
        return true;
    }

    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".tmp")
        || lower.ends_with(".part")
        || lower.ends_with(".crdownload")
        || lower.ends_with(".swp")
}

#[derive(Debug, Clone)]
pub struct ExtractedDocument {
    #[allow(dead_code)]
    pub format: SupportedFormat,
    pub title: Option<String>,
    pub sections: Vec<DocumentSection>,
}

impl ExtractedDocument {
    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(|s| s.blocks.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct DocumentSection {
    /// Human-readable location label, e.g. "Page 3", "Slide 5", "Sheet: Financials".
    pub label: Option<String>,
    /// 1-based page, slide, or sheet index when available.
    #[allow(dead_code)]
    pub index: Option<usize>,
    pub blocks: Vec<ContentBlock>,
}

impl DocumentSection {
    pub fn new(label: Option<String>, index: Option<usize>, blocks: Vec<ContentBlock>) -> Self {
        Self {
            label,
            index,
            blocks,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    ListItem {
        level: u8,
        marker: Option<String>,
        text: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    CodeBlock {
        language: Option<String>,
        code: String,
    },
}

pub fn extract_from_bytes(format: SupportedFormat, bytes: &[u8]) -> Result<ExtractedDocument> {
    match format {
        SupportedFormat::Pdf => pdf::extract(bytes),
        SupportedFormat::Docx => docx::extract(bytes),
        SupportedFormat::Txt => txt::extract(bytes),
        SupportedFormat::Markdown => markdown::extract(bytes),
        SupportedFormat::Pptx => pptx::extract(bytes),
        SupportedFormat::Html => html::extract(bytes),
        SupportedFormat::Xlsx => xlsx::extract(bytes),
        SupportedFormat::Csv => csv::extract(bytes),
        SupportedFormat::Image => image::extract(bytes),
        SupportedFormat::Eml => eml::extract_eml(bytes),
        SupportedFormat::Msg => eml::extract_msg(bytes),
        SupportedFormat::Audio | SupportedFormat::Video => media::extract(bytes, format),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::FileOptions;
    use zip::ZipWriter;

    fn build_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut buffer = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buffer);
            let options = FileOptions::default();
            for (name, content) in entries {
                writer.start_file(*name, options).expect("start zip entry");
                writer
                    .write_all(content.as_bytes())
                    .expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        buffer.into_inner()
    }

    #[test]
    fn format_detection_and_temp_file_ignoring() {
        assert_eq!(
            SupportedFormat::from_path(Path::new("notes.PDF")),
            Some(SupportedFormat::Pdf)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("sub/report.docx")),
            Some(SupportedFormat::Docx)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("readme.md")),
            Some(SupportedFormat::Markdown)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("guide.markdown")),
            Some(SupportedFormat::Markdown)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("deck.pptx")),
            Some(SupportedFormat::Pptx)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("page.htm")),
            Some(SupportedFormat::Html)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("sheet.xlsx")),
            Some(SupportedFormat::Xlsx)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("data.csv")),
            Some(SupportedFormat::Csv)
        );

        // Temp, lock, hidden, and unsupported files must be ignored.
        assert_eq!(SupportedFormat::from_path(Path::new("~$report.docx")), None);
        assert_eq!(SupportedFormat::from_path(Path::new(".hidden.txt")), None);
        assert_eq!(SupportedFormat::from_path(Path::new("draft.docx.tmp")), None);
        assert_eq!(SupportedFormat::from_path(Path::new("download.pdf.part")), None);
        assert_eq!(
            SupportedFormat::from_path(Path::new("image.png")),
            Some(SupportedFormat::Image)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("mail.eml")),
            Some(SupportedFormat::Eml)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("call.mp3")),
            Some(SupportedFormat::Audio)
        );
        assert_eq!(
            SupportedFormat::from_path(Path::new("demo.mp4")),
            Some(SupportedFormat::Video)
        );
    }

    #[test]
    fn txt_extractor_splits_paragraphs_and_rejects_binary() {
        let doc = extract_from_bytes(
            SupportedFormat::Txt,
            b"First paragraph.\r\n\r\nSecond paragraph\nline two.",
        )
        .expect("txt extract");

        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].blocks.len(), 2);
        assert!(extract_from_bytes(SupportedFormat::Txt, b"abc\0def").is_err());
    }

    #[test]
    fn markdown_extractor_preserves_structure() {
        let md = b"# Architecture\n\nIntro paragraph.\n\n- Item A\n- Item B\n\n```rust\nfn main() {}\n```\n\n| Col1 | Col2 |\n| --- | --- |\n| A | B |\n";
        let doc = extract_from_bytes(SupportedFormat::Markdown, md).expect("md extract");

        assert_eq!(doc.title.as_deref(), Some("Architecture"));
        let blocks = &doc.sections[0].blocks;
        assert!(matches!(&blocks[0], ContentBlock::Heading { level: 1, text } if text == "Architecture"));
        assert!(matches!(&blocks[1], ContentBlock::Paragraph(t) if t == "Intro paragraph."));
        assert!(matches!(&blocks[2], ContentBlock::ListItem { text, .. } if text == "Item A"));
        assert!(matches!(&blocks[4], ContentBlock::CodeBlock { language: Some(l), .. } if l == "rust"));
        assert!(matches!(&blocks[5], ContentBlock::Table { headers, rows } if headers == &["Col1", "Col2"] && rows.len() == 1));
    }

    #[test]
    fn html_extractor_skips_scripts_and_captures_semantic_blocks() {
        let html = br#"
            <html>
              <head><title>System Notes</title><style>body{color:red}</style></head>
              <body>
                <nav>Ignore nav</nav>
                <h1>Overview</h1>
                <p>Distributed consensus.</p>
                <script>alert('ignore')</script>
                <ul><li>Raft</li><li>Paxos</li></ul>
                <table><tr><th>Term</th><th>Def</th></tr><tr><td>Leader</td><td>Coordinator</td></tr></table>
                <footer>Ignore footer</footer>
              </body>
            </html>
        "#;
        let doc = extract_from_bytes(SupportedFormat::Html, html).expect("html extract");
        assert_eq!(doc.title.as_deref(), Some("System Notes"));

        let debug = format!("{:?}", doc.sections[0].blocks);
        assert!(debug.contains("Overview"));
        assert!(debug.contains("Distributed consensus."));
        assert!(debug.contains("Raft"));
        assert!(debug.contains("Leader"));
        assert!(!debug.contains("Ignore nav"));
        assert!(!debug.contains("Ignore footer"));
        assert!(!debug.contains("alert"));
    }

    #[test]
    fn csv_extractor_handles_quoted_fields() {
        let csv_bytes = b"Name,Role,Note\n\"Doe, Jane\",Engineer,\"Loves Rust, SQL\"\nBob,PM,Ships features\n";
        let doc = extract_from_bytes(SupportedFormat::Csv, csv_bytes).expect("csv extract");
        assert_eq!(doc.sections.len(), 1);
        match &doc.sections[0].blocks[0] {
            ContentBlock::Table { headers, rows } => {
                assert_eq!(headers, &["Name", "Role", "Note"]);
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0][0], "Doe, Jane");
                assert_eq!(rows[0][2], "Loves Rust, SQL");
            }
            other => panic!("Expected table, got {:?}", other),
        }
    }

    #[test]
    fn docx_extractor_parses_body_table_and_footnote() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
            <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:body>
                <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Project Title</w:t></w:r></w:p>
                <w:p><w:r><w:t>Key findings from Q4 review.</w:t></w:r></w:p>
                <w:tbl>
                  <w:tr>
                    <w:tc><w:p><w:r><w:t>Metric</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc>
                  </w:tr>
                  <w:tr>
                    <w:tc><w:p><w:r><w:t>EVA</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p><w:r><w:t>120</w:t></w:r></w:p></w:tc>
                  </w:tr>
                </w:tbl>
              </w:body>
            </w:document>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
            <w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:footnote w:id="1"><w:p><w:r><w:t>Source: annual report.</w:t></w:r></w:p></w:footnote>
            </w:footnotes>"#;

        let bytes = build_zip(&[
            ("word/document.xml", document_xml),
            ("word/footnotes.xml", footnotes_xml),
        ]);
        let doc = extract_from_bytes(SupportedFormat::Docx, &bytes).expect("docx extract");
        assert!(doc.sections.len() >= 1);
        let debug = format!("{:?}", doc.sections);
        assert!(debug.contains("Project Title"));
        assert!(debug.contains("Key findings from Q4 review."));
        assert!(debug.contains("EVA"));
        assert!(debug.contains("annual report"));
    }

    #[test]
    fn pptx_extractor_sorts_slides_numerically_and_includes_notes() {
        let slide1 = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
            <p:cSld><p:spTree><p:sp><p:txBody>
                <a:p><a:r><a:t>Intro Deck</a:t></a:r></a:p>
                <a:p><a:r><a:t>Agenda overview.</a:t></a:r></a:p>
            </p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let slide2 = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
            <p:cSld><p:spTree><p:sp><p:txBody>
                <a:p><a:r><a:t>Second Slide</a:t></a:r></a:p>
            </p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let slide10 = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
            <p:cSld><p:spTree><p:sp><p:txBody>
                <a:p><a:r><a:t>Tenth Slide</a:t></a:r></a:p>
            </p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let notes1 = r#"<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
            <p:cSld><p:spTree><p:sp><p:txBody>
                <a:p><a:r><a:t>Remember to mention benchmarks.</a:t></a:r></a:p>
            </p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#;

        let bytes = build_zip(&[
            ("ppt/slides/slide10.xml", slide10),
            ("ppt/slides/slide2.xml", slide2),
            ("ppt/slides/slide1.xml", slide1),
            ("ppt/notesSlides/notesSlide1.xml", notes1),
        ]);
        let doc = extract_from_bytes(SupportedFormat::Pptx, &bytes).expect("pptx extract");
        assert_eq!(doc.title.as_deref(), Some("Intro Deck"));
        assert_eq!(doc.sections.len(), 3);
        assert_eq!(doc.sections[0].label.as_deref(), Some("Slide 1"));
        assert_eq!(doc.sections[1].label.as_deref(), Some("Slide 2"));
        assert_eq!(doc.sections[2].label.as_deref(), Some("Slide 10"));
        let slide1_debug = format!("{:?}", doc.sections[0].blocks);
        assert!(slide1_debug.contains("Remember to mention benchmarks."));
    }

    #[test]
    fn xlsx_extractor_reads_named_sheet_and_rows() {
        let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
            <Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
              <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
              <Default Extension="xml" ContentType="application/xml"/>
              <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
              <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
            </Types>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
            <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
              <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
            </Relationships>"#;
        let workbook = r#"<?xml version="1.0" encoding="UTF-8"?>
            <workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
              <sheets><sheet name="Metrics" sheetId="1" r:id="rId1"/></sheets>
            </workbook>"#;
        let workbook_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
            <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
              <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
            </Relationships>"#;
        let sheet1 = r#"<?xml version="1.0" encoding="UTF-8"?>
            <worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
              <sheetData>
                <row r="1">
                  <c r="A1" t="inlineStr"><is><t>Metric</t></is></c>
                  <c r="B1" t="inlineStr"><is><t>Score</t></is></c>
                </row>
                <row r="2">
                  <c r="A2" t="inlineStr"><is><t>TSR</t></is></c>
                  <c r="B2"><v>42</v></c>
                </row>
              </sheetData>
            </worksheet>"#;

        let bytes = build_zip(&[
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", rels),
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/worksheets/sheet1.xml", sheet1),
        ]);

        let doc = extract_from_bytes(SupportedFormat::Xlsx, &bytes).expect("xlsx extract");
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].label.as_deref(), Some("Sheet: Metrics"));
        match &doc.sections[0].blocks[0] {
            ContentBlock::Table { headers, rows } => {
                assert_eq!(headers, &["Metric", "Score"]);
                assert_eq!(rows, &[vec!["TSR", "42"]]);
            }
            other => panic!("Expected table, got {:?}", other),
        }
    }
}
