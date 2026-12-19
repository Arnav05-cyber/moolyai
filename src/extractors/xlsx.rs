use std::io::Cursor;

use anyhow::{Context, Result};
use calamine::{open_workbook_auto_from_rs, Data, Reader};

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))
        .context("Failed to open XLSX workbook")?;

    let sheet_names = workbook.sheet_names().to_vec();
    let mut sections = Vec::new();

    for (idx, name) in sheet_names.into_iter().enumerate() {
        let Ok(range) = workbook.worksheet_range(&name) else {
            continue;
        };

        let mut parsed_rows: Vec<Vec<String>> = Vec::new();
        for row in range.rows() {
            let cells: Vec<String> = row.iter().map(format_cell).collect();
            if cells.iter().any(|c| !c.is_empty()) {
                parsed_rows.push(cells);
            }
        }

        if parsed_rows.is_empty() {
            continue;
        }

        let headers = parsed_rows.remove(0);
        let blocks = vec![ContentBlock::Table {
            headers,
            rows: parsed_rows,
        }];

        sections.push(DocumentSection::new(
            Some(format!("Sheet: {}", name)),
            Some(idx + 1),
            blocks,
        ));
    }

    if sections.is_empty() {
        anyhow::bail!("No extractable data found in XLSX workbook");
    }

    Ok(ExtractedDocument {
        format: SupportedFormat::Xlsx,
        title: None,
        sections,
    })
}

fn format_cell(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{:.0}", f)
            } else {
                f.to_string()
            }
        }
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.trim().to_string(),
        Data::Error(_) => String::new(),
    }
}
