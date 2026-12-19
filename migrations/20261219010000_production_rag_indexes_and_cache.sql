-- Production RAG hardening:
-- 1. Parser version tracking & chunk content hashes for incremental re-embedding
-- 2. Full-text search tsvector + GIN index for hybrid vector + keyword retrieval
-- 3. Persistent embedding cache table keyed by (content_hash, model_name)
-- 4. Helpful indexes for move detection, filtering, and chunk ordering

ALTER TABLE documents
    ADD COLUMN IF NOT EXISTS parser_version INTEGER;

CREATE INDEX IF NOT EXISTS documents_file_hash_idx
    ON documents (file_hash);

CREATE INDEX IF NOT EXISTS documents_file_type_idx
    ON documents (file_type);

ALTER TABLE chunks
    ADD COLUMN IF NOT EXISTS content_hash TEXT;

ALTER TABLE chunks
    ADD COLUMN IF NOT EXISTS search_vector tsvector
    GENERATED ALWAYS AS (
        to_tsvector(
            'english',
            coalesce(heading, '') || ' ' || coalesce(section_label, '') || ' ' || content
        )
    ) STORED;

CREATE INDEX IF NOT EXISTS chunks_search_vector_gin_idx
    ON chunks
    USING GIN (search_vector);

CREATE UNIQUE INDEX IF NOT EXISTS chunks_document_chunk_index_uniq
    ON chunks (document_id, chunk_index);

CREATE TABLE IF NOT EXISTS embedding_cache (
    content_hash TEXT NOT NULL,
    model_name TEXT NOT NULL,
    embedding VECTOR(1536) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (content_hash, model_name)
);
