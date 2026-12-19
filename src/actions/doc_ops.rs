use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result};
use docx_rs::{Docx, Paragraph, Run, Table, TableCell, TableRow};
use pulldown_cmark::{html as md_html, Options, Parser};
use rust_xlsxwriter::Workbook;

use super::pdf_ops::{atomic_write_bytes, create_pdf_from_text};
use crate::extractors::{extract_from_bytes, ContentBlock, ExtractedDocument, SupportedFormat};

/// Create a structured `.docx` Word document from Markdown text.
pub fn create_docx_from_markdown(title: &str, markdown: &str, output_path: &Path) -> Result<()> {
    let mut docx = Docx::new();

    if !title.trim().is_empty() {
        docx = docx.add_paragraph(
            Paragraph::new().add_run(Run::new().add_text(title.trim()).bold().size(36)),
        );
    }

    let extracted = extract_from_bytes(SupportedFormat::Markdown, markdown.as_bytes())
        .unwrap_or_else(|_| ExtractedDocument {
            format: SupportedFormat::Txt,
            title: None,
            sections: Vec::new(),
        });

    if extracted.is_empty() {
        for line in markdown.lines() {
            docx = docx.add_paragraph(Paragraph::new().add_run(Run::new().add_text(line)));
        }
    } else {
        for section in extracted.sections {
            for block in section.blocks {
                match block {
                    ContentBlock::Heading { level, text } => {
                        let size = match level {
                            1 => 32,
                            2 => 26,
                            _ => 22,
                        };
                        docx = docx.add_paragraph(
                            Paragraph::new().add_run(Run::new().add_text(text).bold().size(size)),
                        );
                    }
                    ContentBlock::Paragraph(text) => {
                        docx = docx.add_paragraph(
                            Paragraph::new().add_run(Run::new().add_text(text).size(22)),
                        );
                    }
                    ContentBlock::ListItem { level, marker, text } => {
                        let indent = "  ".repeat(level as usize);
                        let m = marker.unwrap_or_else(|| "•".to_string());
                        let formatted = format!("{}{} {}", indent, m, text);
                        docx = docx.add_paragraph(
                            Paragraph::new().add_run(Run::new().add_text(formatted).size(22)),
                        );
                    }
                    ContentBlock::CodeBlock { code, .. } => {
                        for line in code.lines() {
                            docx = docx.add_paragraph(
                                Paragraph::new().add_run(Run::new().add_text(line).size(18)),
                            );
                        }
                    }
                    ContentBlock::Table { headers, rows } => {
                        let mut table_rows = Vec::new();
                        if !headers.is_empty() {
                            let cells: Vec<TableCell> = headers
                                .into_iter()
                                .map(|h| {
                                    TableCell::new().add_paragraph(
                                        Paragraph::new().add_run(Run::new().add_text(h).bold()),
                                    )
                                })
                                .collect();
                            table_rows.push(TableRow::new(cells));
                        }
                        for row in rows {
                            let cells: Vec<TableCell> = row
                                .into_iter()
                                .map(|c| {
                                    TableCell::new()
                                        .add_paragraph(Paragraph::new().add_run(Run::new().add_text(c)))
                                })
                                .collect();
                            table_rows.push(TableRow::new(cells));
                        }
                        docx = docx.add_table(Table::new(table_rows));
                    }
                }
            }
        }
    }

    let mut buffer = Cursor::new(Vec::new());
    docx.build()
        .pack(&mut buffer)
        .map_err(|e| anyhow::anyhow!("Failed to build DOCX archive: {}", e))?;

    atomic_write_bytes(output_path, &buffer.into_inner())
}

/// Create a formatted `.xlsx` workbook from headers and rows.
pub fn create_xlsx(
    sheet_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    output_path: &Path,
) -> Result<()> {
    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();

    let safe_name: String = sheet_name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':'))
        .take(31)
        .collect();
    if !safe_name.trim().is_empty() {
        worksheet.set_name(safe_name.trim())?;
    }

    let bold_format = rust_xlsxwriter::Format::new().set_bold();

    let mut current_row: u32 = 0;
    if !headers.is_empty() {
        for (col, h) in headers.iter().enumerate() {
            worksheet.write_string_with_format(current_row, col as u16, h, &bold_format)?;
        }
        current_row += 1;
    }

    for row in rows {
        for (col, cell) in row.iter().enumerate() {
            if let Ok(num) = cell.trim().parse::<f64>() {
                if cell.trim().parse::<i64>().is_ok() || cell.trim().contains('.') {
                    worksheet.write_number(current_row, col as u16, num)?;
                    continue;
                }
            }
            worksheet.write_string(current_row, col as u16, cell)?;
        }
        current_row += 1;
    }

    let bytes = workbook
        .save_to_buffer()
        .context("Failed to serialize XLSX workbook")?;

    atomic_write_bytes(output_path, &bytes)
}

/// Create or overwrite a `.csv` file from headers and rows.
pub fn create_csv(headers: &[String], rows: &[Vec<String>], output_path: &Path) -> Result<()> {
    let mut buf = Vec::new();
    {
        let mut writer = csv::Writer::from_writer(&mut buf);
        if !headers.is_empty() {
            writer.write_record(headers)?;
        }
        for row in rows {
            writer.write_record(row)?;
        }
        writer.flush()?;
    }
    atomic_write_bytes(output_path, &buf)
}

/// Convert Markdown content to a clean standalone HTML5 document.
pub fn markdown_to_html(title: &str, markdown: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, options);
    let mut body_html = String::new();
    md_html::push_html(&mut body_html, parser);

    let escaped_title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");

    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\">\n<title>{}</title>\n</head>\n<body>\n{}\n</body>\n</html>\n",
        escaped_title, body_html
    )
}

/// Convert a supported input file into a requested output format (`md`, `txt`, `html`, `pdf`, `docx`, `csv`, `xlsx`).
pub fn convert_document(source: &Path, target: &Path) -> Result<String> {
    let src_bytes = std::fs::read(source)
        .with_context(|| format!("Failed to read source file {:?}", source))?;
    let src_format = SupportedFormat::from_path(source)
        .ok_or_else(|| anyhow::anyhow!("Unsupported source format: {:?}", source))?;
    let target_ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| anyhow::anyhow!("Target file must have an extension: {:?}", target))?;

    let title = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Document");

    // Fast path for CSV <-> XLSX preserving tabular structure.
    if src_format == SupportedFormat::Csv && target_ext == "xlsx" {
        let extracted = extract_from_bytes(src_format, &src_bytes)?;
        if let Some(ContentBlock::Table { headers, rows }) =
            extracted.sections.first().and_then(|s| s.blocks.first())
        {
            create_xlsx(title, headers, rows, target)?;
            return Ok(format!("Converted CSV -> XLSX ({} rows)", rows.len()));
        }
    }

    if src_format == SupportedFormat::Xlsx && target_ext == "csv" {
        let extracted = extract_from_bytes(src_format, &src_bytes)?;
        if let Some(ContentBlock::Table { headers, rows }) =
            extracted.sections.first().and_then(|s| s.blocks.first())
        {
            create_csv(headers, rows, target)?;
            return Ok(format!("Converted XLSX -> CSV ({} rows)", rows.len()));
        }
    }

    // Extract to Markdown-like text for general conversions.
    let extracted = extract_from_bytes(src_format, &src_bytes)?;
    let markdown = if src_format == SupportedFormat::Markdown {
        String::from_utf8_lossy(&src_bytes).to_string()
    } else {
        extracted_to_markdown(&extracted)
    };

    match target_ext.as_str() {
        "md" | "markdown" | "txt" => {
            atomic_write_bytes(target, markdown.as_bytes())?;
            Ok(format!("Converted {} -> {}", src_format.as_str(), target_ext))
        }
        "html" | "htm" => {
            let html = markdown_to_html(title, &markdown);
            atomic_write_bytes(target, html.as_bytes())?;
            Ok(format!("Converted {} -> html", src_format.as_str()))
        }
        "pdf" => {
            let pages = create_pdf_from_text(title, &markdown, target)?;
            Ok(format!(
                "Converted {} -> pdf ({} page(s))",
                src_format.as_str(),
                pages
            ))
        }
        "docx" => {
            create_docx_from_markdown(title, &markdown, target)?;
            Ok(format!("Converted {} -> docx", src_format.as_str()))
        }
        other => anyhow::bail!(
            "Unsupported target conversion format '{}'. Supported: md, txt, html, pdf, docx, csv (from xlsx), xlsx (from csv)",
            other
        ),
    }
}

/// Convert an ExtractedDocument back into readable Markdown.
pub fn extracted_to_markdown(doc: &ExtractedDocument) -> String {
    let mut out = String::new();
    if let Some(title) = &doc.title {
        out.push_str(&format!("# {}\n\n", title));
    }

    for section in &doc.sections {
        if let Some(label) = &section.label {
            out.push_str(&format!("## {}\n\n", label));
        }
        for block in &section.blocks {
            match block {
                ContentBlock::Heading { level, text } => {
                    let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                    out.push_str(&format!("{} {}\n\n", hashes, text));
                }
                ContentBlock::Paragraph(text) => {
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                ContentBlock::ListItem {
                    level,
                    marker,
                    text,
                } => {
                    let indent = "  ".repeat(*level as usize);
                    let m = marker.as_deref().unwrap_or("-");
                    out.push_str(&format!("{}{} {}\n", indent, m, text));
                }
                ContentBlock::CodeBlock { language, code } => {
                    let lang = language.as_deref().unwrap_or("");
                    out.push_str(&format!("```{}\n{}\n```\n\n", lang, code));
                }
                ContentBlock::Table { headers, rows } => {
                    if !headers.is_empty() {
                        out.push_str(&format!("| {} |\n", headers.join(" | ")));
                        let sep: Vec<&str> = headers.iter().map(|_| "---").collect();
                        out.push_str(&format!("| {} |\n", sep.join(" | ")));
                    }
                    for row in rows {
                        out.push_str(&format!("| {} |\n", row.join(" | ")));
                    }
                    out.push('\n');
                }
            }
        }
    }

    out.trim().to_string() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docx_xlsx_csv_html_roundtrip_with_extractors() {
        let dir = std::env::temp_dir().join(format!("pk_docs_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");

        // 1. Create DOCX and read it back via our own extractor
        let docx_path = dir.join("summary.docx");
        create_docx_from_markdown("EVA Summary", "# Overview\n\nEVA measures economic profit.\n\n- Key metric\n", &docx_path)
            .expect("create docx");
        let docx_bytes = std::fs::read(&docx_path).expect("read docx");
        let docx_doc = extract_from_bytes(SupportedFormat::Docx, &docx_bytes).expect("extract docx");
        let docx_text = format!("{:?}", docx_doc.sections);
        assert!(docx_text.contains("EVA Summary"));
        assert!(docx_text.contains("economic profit"));

        // 2. Create XLSX and convert XLSX -> CSV -> read back
        let xlsx_path = dir.join("metrics.xlsx");
        let csv_path = dir.join("metrics.csv");
        create_xlsx(
            "Metrics",
            &["Name".to_string(), "Score".to_string()],
            &[vec!["EVA".to_string(), "120".to_string()]],
            &xlsx_path,
        )
        .expect("create xlsx");

        let xlsx_bytes = std::fs::read(&xlsx_path).expect("read xlsx");
        let xlsx_doc = extract_from_bytes(SupportedFormat::Xlsx, &xlsx_bytes).expect("extract xlsx");
        assert!(format!("{:?}", xlsx_doc.sections).contains("120"));

        convert_document(&xlsx_path, &csv_path).expect("xlsx->csv");
        let csv_bytes = std::fs::read(&csv_path).expect("read csv");
        let csv_doc = extract_from_bytes(SupportedFormat::Csv, &csv_bytes).expect("extract csv");
        assert!(format!("{:?}", csv_doc.sections).contains("EVA"));

        // 3. Markdown -> HTML
        let html = markdown_to_html("Guide", "# Hello\n\nWorld");
        assert!(html.contains("<title>Guide</title>"));
        assert!(html.contains("<h1>Hello</h1>"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
