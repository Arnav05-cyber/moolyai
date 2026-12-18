use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::collections::HashMap;

use rig_core::embeddings::{Embedding, EmbeddingsBuilder};
use rig_core::operation;
use rig_core::DynModel;

pub type Embedder = DynModel<operation::Embedding>;
pub type DocEmbeddings = Vec<(String, Vec<Embedding>)>;

pub async fn load_initial_pdfs(
    directory: &str,
    embedding_model: &Embedder,
) -> Result<HashMap<PathBuf, DocEmbeddings>, Box<dyn std::error::Error>> {
    let mut docs_by_file = HashMap::new();

    for entry in fs::read_dir(directory)? {
        let path = entry?.path();

        if !is_pdf_path(&path) || !path.is_file() {
            continue;
        }

        println!("Reading PDF: {:?}", path);
        match process_pdf(&path, embedding_model).await {
            Ok(embeddings) => {
                docs_by_file.insert(normalize_path(&path), embeddings);
            }
            Err(e) => {
                eprintln!("Warning: Skipping {:?} ({})", path, e);
            }
        }
    }

    if docs_by_file.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("No readable PDF files found in {}", directory),
        )
        .into());
    }

    println!(
        "Embeddings generated successfully for {} PDF(s)",
        docs_by_file.len()
    );
    Ok(docs_by_file)
}

pub async fn process_pdf(
    path: &Path,
    embedding_model: &Embedder,
) -> Result<DocEmbeddings, Box<dyn std::error::Error + Send + Sync>> {
    let bytes = tokio::fs::read(path).await?;
    let text = pdf_extract::extract_text_from_mem(&bytes)?;

    println!("========== RAW PDF TEXT ==========");
println!("{}", text);
println!("========== END RAW PDF TEXT ==========");

    if text.trim().is_empty() {
        return Err("No extractable text found in PDF".into());
    }

    let chunks = chunk_text(&text, 1500, 200);

    for (i, chunk) in chunks.iter().enumerate() {
    println!("\n========== CHUNK {} ==========", i);
    println!("{}", chunk);
    println!("========== END CHUNK {} ==========\n", i);
}
    println!(
        "Extracted {} characters ({} chunks) from {:?}",
        text.chars().count(),
        chunks.len(),
        path
    );

    let mut builder = EmbeddingsBuilder::new(embedding_model.clone());
    for chunk in chunks {
        builder = builder.document(chunk)?;
    }

    let embeddings = builder.build().await?;

for (_, chunk_embeddings) in &embeddings {
    for embedding in chunk_embeddings {
        println!("Embedding dimensions: {}", embedding.vec.len());
    }
}

Ok(embeddings)
}

pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

pub fn normalize_path(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace('\\', "/").to_lowercase())
}




fn chunk_text(text: &str, chunk_size: usize, overlap_size: usize) -> Vec<String> {
    assert!(chunk_size > 0);
    assert!(overlap_size < chunk_size);

    let blocks = extract_blocks(text);
    let mut units = Vec::new();
    let mut pending_heading = String::new();

    // Attach headings to the content that follows them.
    for block in blocks {
        if is_heading(&block) {
            if !pending_heading.is_empty() {
                pending_heading.push_str(" - ");
            }

            pending_heading.push_str(&block);
            continue;
        }

        let unit = if pending_heading.is_empty() {
            block
        } else {
            let combined = format!("{}\n{}", pending_heading, block);
            pending_heading.clear();
            combined
        };

        units.extend(split_oversized_unit(&unit, chunk_size));
    }

    // A trailing heading should not disappear.
    if !pending_heading.is_empty() {
        units.push(pending_heading);
    }

    build_chunks(units, chunk_size, overlap_size)
}


/// Extract text blocks while preserving useful structural boundaries.
fn extract_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current_lines = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();

        if line.is_empty() {
            flush_block(&mut current_lines, &mut blocks);
            continue;
        }

        // Preserve separate list items instead of merging them.
        if is_list_item(line) {
            flush_block(&mut current_lines, &mut blocks);
            blocks.push(line.to_string());
            continue;
        }

        current_lines.push(line.to_string());
    }

    flush_block(&mut current_lines, &mut blocks);

    blocks
}


fn flush_block(lines: &mut Vec<String>, blocks: &mut Vec<String>) {
    if lines.is_empty() {
        return;
    }

    // Join wrapped PDF lines into one paragraph.
    let block = lines.join(" ");
    let block = normalize_whitespace(&block);

    if !block.is_empty() {
        blocks.push(block);
    }

    lines.clear();
}


fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}


/// Conservative heading detection.
/// Only strongly uppercase, relatively short lines are treated as headings.
fn is_heading(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();

    if words.is_empty() || words.len() > 12 || text.chars().count() > 100 {
        return false;
    }

    // Headings generally do not end like complete sentences.
    if text.ends_with('.') || text.ends_with('?') || text.ends_with('!') {
        return false;
    }

    let alphabetic = text
        .chars()
        .filter(|c| c.is_alphabetic())
        .count();

    let uppercase = text
        .chars()
        .filter(|c| c.is_alphabetic() && c.is_uppercase())
        .count();

    alphabetic >= 3
        && uppercase as f64 / alphabetic as f64 >= 0.85
}


/// Recognize common list prefixes without treating every numbered sentence
/// as a list item.
fn is_list_item(text: &str) -> bool {
    let trimmed = text.trim_start();

    if trimmed.starts_with("•")
        || trimmed.starts_with("●")
        || trimmed.starts_with("▪")
        || trimmed.starts_with("➢")
        || trimmed.starts_with("❖")
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("– ")
        || trimmed.starts_with("— ")
    {
        return true;
    }

    // Examples: (1), (2), 1), 2), 1., 2.
    let without_prefix = trimmed
        .strip_prefix('(')
        .and_then(|s| s.split_once(')'))
        .map(|(_, rest)| rest)
        .or_else(|| {
            let digit_count = trimmed
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .count();

            if digit_count == 0 {
                return None;
            }

            let suffix = &trimmed[digit_count..];

            if suffix.starts_with(") ") || suffix.starts_with(". ") {
                Some(&suffix[2..])
            } else {
                None
            }
        });

    without_prefix.is_some_and(|rest| !rest.trim().is_empty())
}


/// Split a large unit at sentence boundaries first, then word boundaries.
fn split_oversized_unit(text: &str, max_size: usize) -> Vec<String> {
    if text.chars().count() <= max_size {
        return vec![text.to_string()];
    }

    let sentences = split_sentences(text);
    let mut result = Vec::new();
    let mut current = String::new();

    for sentence in sentences {
        let sentence_size = sentence.chars().count();

        if sentence_size > max_size {
            if !current.is_empty() {
                result.push(current);
                current = String::new();
            }

            result.extend(split_long_text_by_words(&sentence, max_size));
            continue;
        }

        let additional_size = if current.is_empty() {
            sentence_size
        } else {
            current.chars().count() + 1 + sentence_size
        };

        if additional_size > max_size {
            result.push(current);
            current = sentence;
        } else {
            if !current.is_empty() {
                current.push(' ');
            }

            current.push_str(&sentence);
        }
    }

    if !current.is_empty() {
        result.push(current);
    }

    result
}


/// Build chunks while keeping whole units together whenever possible.
fn build_chunks(
    units: Vec<String>,
    chunk_size: usize,
    overlap_size: usize,
) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current_units: Vec<String> = Vec::new();
    let mut current_size = 0;

    for unit in units {
        let unit_size = unit.chars().count();

        let additional_size = if current_units.is_empty() {
            unit_size
        } else {
            current_size + 2 + unit_size
        };

        if additional_size <= chunk_size {
            current_size = additional_size;
            current_units.push(unit);
            continue;
        }

        if !current_units.is_empty() {
            chunks.push(current_units.join("\n\n"));
        }

        // Carry over complete previous units, not arbitrary text fragments.
        let mut overlap_units = Vec::new();
        let mut overlap_size_used = 0;

        for previous in current_units.iter().rev() {
            let size = previous.chars().count();

            let additional = if overlap_units.is_empty() {
                size
            } else {
                overlap_size_used + 2 + size
            };

            if additional > overlap_size {
                break;
            }

            overlap_units.push(previous.clone());
            overlap_size_used = additional;
        }

        overlap_units.reverse();

        current_units = overlap_units;
        current_size = overlap_size_used;

        let additional = if current_units.is_empty() {
            unit_size
        } else {
            current_size + 2 + unit_size
        };

        // Oversized units have already been split, so this should normally fit.
        if additional <= chunk_size {
            current_units.push(unit);
            current_size = additional;
        } else {
            current_units.clear();
            current_units.push(unit);
            current_size = unit_size;
        }
    }

    if !current_units.is_empty() {
        chunks.push(current_units.join("\n\n"));
    }

    chunks
}


fn split_long_text_by_words(text: &str, max_size: usize) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        let additional = if current.is_empty() {
            word.chars().count()
        } else {
            current.chars().count() + 1 + word.chars().count()
        };

        if additional > max_size && !current.is_empty() {
            result.push(current);
            current = String::new();
        }

        if !current.is_empty() {
            current.push(' ');
        }

        current.push_str(word);
    }

    if !current.is_empty() {
        result.push(current);
    }

    result
}


fn split_sentences(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut start = 0;

    for (index, character) in text.char_indices() {
        if !matches!(character, '.' | '?' | '!') {
            continue;
        }

        let end = index + character.len_utf8();

        let next_is_boundary = text[end..]
            .chars()
            .next()
            .is_none_or(char::is_whitespace);

        if next_is_boundary {
            let sentence = text[start..end].trim();

            if !sentence.is_empty() {
                result.push(sentence.to_string());
            }

            start = end;
        }
    }

    let remaining = text[start..].trim();

    if !remaining.is_empty() {
        result.push(remaining.to_string());
    }

    result
}
