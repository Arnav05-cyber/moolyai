
use anyhow::Result;
use sqlx::PgPool;
use uuid::Uuid;
use std::path::Path;

use crate::models::chunk::Chunk;
use crate::models::document::Document;

use crate::pdf::{normalize_path, process_pdf, Embedder};

use crate::repository::chunk_repository;
use crate::repository::document_repository;


// Register a document if it does not already exist
pub async fn register_document(
    pool: &PgPool,
    document: &Document,
) -> Result<()> {

    let existing_document =
        document_repository::get_document_by_path(
            &document.file_path,
            pool,
        ).await?;

    match existing_document {
        Some(_) => {
            println!("Document already exists!");
        }

        None => {
            document_repository::insert_document(
                pool,
                document,
            ).await?;
        }
    }

    Ok(())
}


// Delete a document using its UUID
pub async fn delete_document(
    pool: &PgPool,
    document_id: &Uuid,
) -> Result<()> {

    let existing_document =
        document_repository::get_document_by_id(
            document_id,
            pool,
        ).await?;

    match existing_document {
        Some(document) => {
            document_repository::delete_document_by_id(
                &document.id,
                pool,
            ).await?;

            println!("Document deleted successfully!");
        }

        None => {
            println!("Document does not exist.");
        }
    }

    Ok(())
}


// Delete a document using its file path
pub async fn delete_document_by_path(
    pool: &PgPool,
    document_file_path: &str,
) -> Result<()> {

    let existing_document =
        document_repository::get_document_by_path(
            document_file_path,
            pool,
        ).await?;

    match existing_document {
        Some(document) => {
            document_repository::delete_document_by_id(
                &document.id,
                pool,
            ).await?;

            println!(
                "Deleted document: {}",
                document.file_name
            );
        }

        None => {
            println!(
                "No document found at path: {}",
                document_file_path
            );
        }
    }

    Ok(())
}


// Retrieve all documents
pub async fn get_all_documents(
    pool: &PgPool,
) -> Result<Vec<Document>> {

    let documents =
        document_repository::get_all_documents(pool).await?;

    Ok(documents)
}


// Retrieve a document using its UUID
pub async fn get_document_by_id(
    pool: &PgPool,
    document_id: &Uuid,
) -> Result<Option<Document>> {

    let document =
        document_repository::get_document_by_id(
            document_id,
            pool,
        ).await?;

    Ok(document)
}


pub async fn ingest_pdf(
    pool: &PgPool,
    path: &Path,
    embedding_model: &Embedder,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {

    // 1. Extract PDF text, chunk it and generate embeddings
    let embeddings = process_pdf(
        path,
        embedding_model,
    ).await?;

    // 2. Extract file information
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid file name"))?
        .to_string();

    // Normalize the path so ingestion and deletion use the same format
    let file_path = normalize_path(path)
        .to_string_lossy()
        .to_string();

    // 3. Start database transaction
    let mut tx = pool.begin().await?;

    // 4. Check whether this document already exists
    let existing_document =
        document_repository::get_document_by_path_tx(
            &mut tx,
            &file_path,
        ).await?;

    // 5. Reuse existing document or create a new one
    let document_id = match existing_document {

        Some(document) => {

            println!("Document already exists. Updating chunks.");

            // Delete old chunks before inserting updated chunks
            chunk_repository::delete_chunks_by_document_id_tx(
                &mut tx,
                &document.id,
            ).await?;

            document.id
        }

        None => {

            let document = Document {
                id: Uuid::new_v4(),
                file_name: file_name.clone(),
                file_path,
                file_hash: None,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            };

            document_repository::insert_document_tx(
                &mut tx,
                &document,
            ).await?;

            document.id
        }
    };

    // 6. Insert newly generated chunks
    for (index, (content, chunk_embeddings)) in
        embeddings.into_iter().enumerate()
    {
        let embedding = chunk_embeddings
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!(
                "No embedding generated for chunk"
            ))?;

        let chunk = Chunk {
            id: Uuid::new_v4(),
            document_id,
            chunk_index: index as i32,
            content,
            embedding: pgvector::Vector::from(
                embedding.vec
                    .into_iter()
                    .map(|value| value as f32)
                    .collect::<Vec<f32>>(),
            ),
        };

        chunk_repository::insert_chunk_tx(
            &mut tx,
            &chunk,
        ).await?;
    }

    // 7. Commit only after every chunk is inserted
    tx.commit().await?;

    println!(
        "Document ingestion completed successfully: {}",
        file_name
    );

    Ok(())
}
