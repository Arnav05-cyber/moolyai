use std::io::Cursor;

use anyhow::{Context, Result};
use csv::ReaderBuilder;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    if bytes.is_empty() {
        anyhow::bail!("CSV file is empty");
    }

    let mut reader = ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(Cursor::new(bytes));

    let mut parsed_rows: Vec<Vec<String>> = Vec::new();
    for result in reader.records() {
        let record = result.context("Failed to parse CSV record")?;
        let cells: Vec<String> = record.iter().map(|c| c.trim().to_string()).collect();
        if cells.iter().any(|c| !c.is_empty()) {
            parsed_rows.push(cells);
        }
    }

    if parsed_rows.is_empty() {
        anyhow::bail!("No extractable data found in CSV file");
    }

    let headers = parsed_rows.remove(0);

    Ok(ExtractedDocument {
        format: SupportedFormat::Csv,
        title: None,
        sections: vec![DocumentSection::new(
            None,
            None,
            vec![ContentBlock::Table {
                headers,
                rows: parsed_rows,
            }],
        )],
    })
}
