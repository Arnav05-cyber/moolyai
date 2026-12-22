use std::collections::HashMap;
use std::io::{Cursor, Read};

use anyhow::{Context, Result};
use calamine::{open_workbook_auto_from_rs, Data, Reader};
use quick_xml::events::Event;
use quick_xml::Reader as XmlReader;
use zip::ZipArchive;

use super::{ContentBlock, DocumentSection, ExtractedDocument, SupportedFormat};

pub fn extract(bytes: &[u8]) -> Result<ExtractedDocument> {
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))
        .context("Failed to open XLSX workbook")?;

    let sheet_names = workbook.sheet_names().to_vec();
    let formula_notes = extract_formula_and_link_notes(bytes);
    let mut sections = Vec::new();
    let mut notes_iter = formula_notes.into_iter();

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

        let mut blocks = Vec::new();
        if !parsed_rows.is_empty() {
            let headers = parsed_rows.remove(0);
            blocks.push(ContentBlock::Table {
                headers,
                rows: parsed_rows,
            });
        }
        // Formula/link annotations are indexed in sheet order when available.
        if let Some(notes) = notes_iter.next() {
            if !notes.is_empty() {
                blocks.push(ContentBlock::Paragraph(notes.join("\n")));
            }
        }

        if blocks.is_empty() {
            continue;
        }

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

/// Extract formulas (`<f>SUM(A1:A5)</f>`) and hyperlinks (`<hyperlink .../>`)
/// per worksheet so spreadsheet logic and linked URLs are searchable even when
/// calamine only returns cached display values.
fn extract_formula_and_link_notes(bytes: &[u8]) -> Vec<Vec<String>> {
    let mut notes_by_sheet: Vec<Vec<String>> = Vec::new();
    let cursor = Cursor::new(bytes);
    let mut archive: ZipArchive<Cursor<&[u8]>> = match ZipArchive::new(cursor) {
        Ok(a) => a,
        Err(_) => return notes_by_sheet,
    };

    let mut sheet_files: Vec<(String, String)> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(file) = archive.by_index(i) {
            let name = file.name().to_string();
            if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
                let rels_name = name
                    .replace("xl/worksheets/", "xl/worksheets/_rels/")
                    + ".rels";
                sheet_files.push((name, rels_name));
            }
        }
    }
    sheet_files.sort_by(|a, b| a.0.cmp(&b.0));

    for (sheet_name, rels_name) in sheet_files {
        let mut notes = Vec::new();
        let rels = read_zip_entry(&mut archive, &rels_name);
        let targets = parse_hyperlink_rels(&rels);

        if let Ok(mut file) = archive.by_name(&sheet_name) {
            let mut xml = String::new();
            if file.read_to_string(&mut xml).is_ok() {
                let mut reader = XmlReader::from_str(&xml);
                reader.config_mut().trim_text(true);
                let mut in_formula = false;
                let mut cell_ref = String::new();
                let mut formula_text = String::new();
                let mut link_refs: Vec<String> = Vec::new();
                loop {
                    match reader.read_event() {
                        Ok(Event::Start(e)) if e.name().as_ref() == b"c" => {
                            cell_ref = String::new();
                            for attr in e.attributes().flatten() {
                                if attr.key.as_ref() == b"r" {
                                    cell_ref = String::from_utf8_lossy(&attr.value).to_string();
                                }
                            }
                        }
                        Ok(Event::Start(e)) if e.name().as_ref() == b"f" => {
                            in_formula = true;
                            formula_text.clear();
                        }
                        Ok(Event::Text(t)) if in_formula => {
                            formula_text.push_str(&String::from_utf8_lossy(&t));
                        }
                        Ok(Event::End(e)) if e.name().as_ref() == b"f" => {
                            in_formula = false;
                            let trimmed = formula_text.trim();
                            if !trimmed.is_empty() {
                                if cell_ref.is_empty() {
                                    notes.push(format!("Formula: ={}", trimmed));
                                } else {
                                    notes.push(format!("Formula {}: ={}", cell_ref, trimmed));
                                }
                            }
                            formula_text.clear();
                        }
                        Ok(Event::Empty(e)) | Ok(Event::Start(e))
                            if e.name().as_ref() == b"hyperlink" =>
                        {
                            let mut location = String::new();
                            let mut display = String::new();
                            let mut rid = String::new();
                            for attr in e.attributes().flatten() {
                                let key = attr.key.as_ref();
                                let val = String::from_utf8_lossy(&attr.value).to_string();
                                if key == b"ref" {
                                    location = val;
                                } else if key == b"display" {
                                    display = val;
                                } else if key.ends_with(b"id") {
                                    rid = val;
                                }
                            }
                            let target = targets.get(&rid).cloned().unwrap_or_default();
                            if !target.is_empty() || !display.is_empty() {
                                let label = if display.is_empty() {
                                    location.clone()
                                } else {
                                    format!("{} ({})", display, location)
                                };
                                link_refs.push(format!("Link {}: {} -> {}", location, label, target));
                            }
                        }
                        Ok(Event::Eof) => break,
                        Err(_) => break,
                        _ => {}
                    }
                }
                notes.extend(link_refs);
            }
        }
        notes_by_sheet.push(notes);
    }
    notes_by_sheet
}

fn read_zip_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> String {
    let mut out = String::new();
    if let Ok(mut file) = archive.by_name(name) {
        let _ = file.read_to_string(&mut out);
    }
    out
}

fn parse_hyperlink_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.name().as_ref() == b"Relationship" => {
                let mut id = String::new();
                let mut target = String::new();
                for attr in e.attributes().flatten() {
                    let key = attr.key.as_ref();
                    let val = String::from_utf8_lossy(&attr.value).to_string();
                    if key == b"Id" {
                        id = val;
                    } else if key == b"Target" {
                        target = val;
                    }
                }
                if !id.is_empty() && !target.is_empty() {
                    map.insert(id, target);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    map
}
