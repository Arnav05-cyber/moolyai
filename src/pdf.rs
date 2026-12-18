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

    if text.trim().is_empty() {
        return Err("No extractable text found in PDF".into());
    }

    let chunks = chunk_text(&text, 1500, 200);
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

    let chars: Vec<char> = text.chars().collect();
    let mut chunks = Vec::new();
    let mut start = 0;

    while start < chars.len() {
        let end = (start + chunk_size).min(chars.len());
        let chunk: String = chars[start..end].iter().collect();
        chunks.push(chunk);

        if end == chars.len() {
            break;
        }

        start += chunk_size - overlap_size;
    }

    chunks
}
