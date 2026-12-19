use anyhow::Result;
use rig_core::embeddings::EmbeddingsBuilder;
use rig_core::operation;
use rig_core::DynModel;

pub type Embedder = DynModel<operation::Embedding>;

const EMBEDDING_BATCH_SIZE: usize = 64;

/// Embed a slice of text chunks in bounded batches and return f32 vectors in input order.
pub async fn embed_texts(
    embedding_model: &Embedder,
    texts: &[String],
) -> Result<Vec<Vec<f32>>> {
    let mut all_vectors = Vec::with_capacity(texts.len());

    for batch in texts.chunks(EMBEDDING_BATCH_SIZE) {
        let mut builder = EmbeddingsBuilder::new(embedding_model.clone());
        for text in batch {
            builder = builder.document(text.clone())?;
        }

        let results = builder.build().await?;
        for (_, chunk_embeddings) in results {
            let embedding = chunk_embeddings
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("No embedding generated for chunk"))?;

            all_vectors.push(embedding.vec.into_iter().map(|v| v as f32).collect());
        }
    }

    Ok(all_vectors)
}
