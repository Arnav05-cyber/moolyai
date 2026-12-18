TRUNCATE TABLE chunks;

ALTER TABLE chunks
ALTER COLUMN embedding TYPE VECTOR(1536);

CREATE INDEX chunks_embedding_hnsw_idx
ON chunks
USING hnsw (embedding vector_cosine_ops);