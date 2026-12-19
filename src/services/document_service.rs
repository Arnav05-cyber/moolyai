use std::path::{Path, PathBuf};

use anyhow::Result;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::extractors::{extract_from_bytes, SupportedFormat};
use crate::models::chunk::Chunk;
use crate::models::document::Document;
use crate::processing::chunker::chunk_document;
use crate::processing::embedder::{embed_texts, Embedder};
use crate::processing::normalizer::normalize_document;
use crate::repository::{chunk_repository, document_repository};

const DEFAULT_CHUNK_SIZE: usize = 1500;
const DEFAULT_CHUNK_OVERLAP: usize = 200;

pub fn normalize_path(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace('\\', "/").to_lowercase())
}

// Register a document if it does not already exist
pub async fn register_document(pool: &PgPool, document: &Document) -> Result<()> {
    let existing_document =
        document_repository::get_document_by_path(&document.file_path, pool).await?;

    match existing_document {
        Some(_) => {
            println!("Document already exists!");
        }
        None => {
            document_repository::insert_document(pool, document).await?;
        }
    }

    Ok(())
}

// Delete a document using its UUID
pub async fn delete_document(pool: &PgPool, document_id: &Uuid) -> Result<()> {
    let existing_document = document_repository::get_document_by_id(document_id, pool).await?;

    match existing_document {
        Some(document) => {
            document_repository::delete_document_by_id(&document.id, pool).await?;
            println!("Document deleted successfully!");
        }
        None => {
            println!("Document does not exist.");
        }
    }

    Ok(())
}

// Delete a document using its file path
pub async fn delete_document_by_path(pool: &PgPool, document_file_path: &str) -> Result<()> {
    let existing_document =
        document_repository::get_document_by_path(document_file_path, pool).await?;

    match existing_document {
        Some(document) => {
            document_repository::delete_document_by_id(&document.id, pool).await?;
            println!("Deleted document: {}", document.file_name);
        }
        None => {
            println!("No document found at path: {}", document_file_path);
        }
    }

    Ok(())
}

// Retrieve all documents
pub async fn get_all_documents(pool: &PgPool) -> Result<Vec<Document>> {
    let documents = document_repository::get_all_documents(pool).await?;
    Ok(documents)
}

// Retrieve a document using its UUID
pub async fn get_document_by_id(pool: &PgPool, document_id: &Uuid) -> Result<Option<Document>> {
    let document = document_repository::get_document_by_id(document_id, pool).await?;
    Ok(document)
}

/// Ingest any supported document format through the unified extraction, normalization,
/// chunking, embedding, and transactional persistence pipeline.
pub async fn ingest_document(
    pool: &PgPool,
    path: &Path,
    embedding_model: &Embedder,
) -> Result<bool> {
    let format = SupportedFormat::from_path(path)
        .ok_or_else(|| anyhow::anyhow!("Unsupported or ignored file: {:?}", path))?;

    // 1. Read file once and compute its SHA-256 hash
    let file_bytes = tokio::fs::read(path).await?;
    let mut hasher = Sha256::new();
    hasher.update(&file_bytes);
    let file_hash = format!("{:x}", hasher.finalize());

    // 2. Extract file metadata
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid file name"))?
        .to_string();

    let file_path = normalize_path(path).to_string_lossy().to_string();
    let file_type = format.as_str().to_string();

    // 3. Skip unchanged documents
    let existing_document = document_repository::get_document_by_path(&file_path, pool).await?;
    if let Some(document) = &existing_document {
        if document.file_hash.as_deref() == Some(&file_hash) {
            println!("Unchanged ({}). Skipping: {}", file_type, file_name);
            return Ok(false);
        }
    }

    println!("New or modified {} detected: {}", file_type.to_uppercase(), file_name);

    // 4. Extract, normalize, and chunk off the async runtime thread pool
    let processed_chunks = tokio::task::spawn_blocking(move || -> Result<_> {
        let extracted = extract_from_bytes(format, &file_bytes)?;
        let normalized = normalize_document(extracted);
        if normalized.is_empty() {
            anyhow::bail!("No extractable text remained after normalization");
        }
        Ok(chunk_document(
            &normalized,
            DEFAULT_CHUNK_SIZE,
            DEFAULT_CHUNK_OVERLAP,
        ))
    })
    .await??;

    if processed_chunks.is_empty() {
        anyhow::bail!("Document produced zero chunks: {}", file_name);
    }

    println!(
        "Extracted {} chunk(s) from {} ({})",
        processed_chunks.len(),
        file_name,
        file_type
    );

    // 5. Generate embeddings in bounded batches
    let texts: Vec<String> = processed_chunks.iter().map(|c| c.content.clone()).collect();
    let embeddings = embed_texts(embedding_model, &texts).await?;

    if embeddings.len() != processed_chunks.len() {
        anyhow::bail!(
            "Embedding count mismatch for {}: got {}, expected {}",
            file_name,
            embeddings.len(),
            processed_chunks.len()
        );
    }

    // 6. Transactionally upsert document metadata and replace chunks
    let mut tx = pool.begin().await?;

    let existing_document = document_repository::get_document_by_path_tx(&mut tx, &file_path).await?;

    let document_id = match existing_document {
        Some(document) => {
            println!("Updating existing document: {}", file_name);
            chunk_repository::delete_chunks_by_document_id_tx(&mut tx, &document.id).await?;

            let updated_document = Document {
                id: document.id,
                file_name: file_name.clone(),
                file_path: file_path.clone(),
                file_hash: Some(file_hash),
                file_type: Some(file_type),
                created_at: document.created_at,
                updated_at: chrono::Utc::now(),
            };

            document_repository::update_document_tx(&mut tx, &updated_document).await?;
            document.id
        }
        None => {
            let document = Document {
                id: Uuid::new_v4(),
                file_name: file_name.clone(),
                file_path: file_path.clone(),
                file_hash: Some(file_hash),
                file_type: Some(file_type),
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            };

            document_repository::insert_document_tx(&mut tx, &document).await?;
            document.id
        }
    };

    for (index, (processed, vector)) in processed_chunks
        .into_iter()
        .zip(embeddings.into_iter())
        .enumerate()
    {
        let chunk = Chunk {
            id: Uuid::new_v4(),
            document_id,
            chunk_index: index as i32,
            content: processed.content,
            section_label: processed.section_label,
            heading: processed.heading,
            embedding: pgvector::Vector::from(vector),
        };

        chunk_repository::insert_chunk_tx(&mut tx, &chunk).await?;
    }

    tx.commit().await?;

    println!("Ingestion completed: {}", file_name);

    Ok(true)
}
