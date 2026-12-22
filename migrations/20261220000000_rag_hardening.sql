-- RAG hardening migration:
-- 1. Normalize embedding dimensions to 1536 (matching config + Gemini default output dim).
-- 2. Key the persistent embedding cache by (content_hash, model_name, dimension).
-- 3. Make full-text search language-agnostic by combining English stemming with 'simple'
--    tokenization so non-English documents are still keyword-searchable.

DO $$
DECLARE
    chunks_emb_type text;
    cache_emb_type text;
BEGIN
    SELECT format_type(a.atttypid, a.atttypmod)
    INTO chunks_emb_type
    FROM pg_attribute a
    JOIN pg_class c ON c.oid = a.attrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relname = 'chunks'
      AND a.attname = 'embedding'
      AND a.attnum > 0
      AND NOT a.attisdropped
      AND n.nspname = current_schema();

    IF chunks_emb_type IS NOT NULL AND chunks_emb_type <> 'vector(1536)' THEN
        TRUNCATE TABLE chunks;
        ALTER TABLE chunks ALTER COLUMN embedding TYPE vector(1536);
    END IF;

    SELECT format_type(a.atttypid, a.atttypmod)
    INTO cache_emb_type
    FROM pg_attribute a
    JOIN pg_class c ON c.oid = a.attrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relname = 'embedding_cache'
      AND a.attname = 'embedding'
      AND a.attnum > 0
      AND NOT a.attisdropped
      AND n.nspname = current_schema();

    IF cache_emb_type IS NOT NULL AND cache_emb_type <> 'vector(1536)' THEN
        TRUNCATE TABLE embedding_cache;
        ALTER TABLE embedding_cache ALTER COLUMN embedding TYPE vector(1536);
    END IF;
END $$;

-- Ensure the HNSW cosine index exists after any dimension normalization.
CREATE INDEX IF NOT EXISTS chunks_embedding_hnsw_idx
    ON chunks USING hnsw (embedding vector_cosine_ops);

-- Embedding cache keyed by content hash + model + dimension so changing
-- EMBEDDING_DIM can never reuse vectors of the wrong size.
ALTER TABLE embedding_cache
    ADD COLUMN IF NOT EXISTS dimension INTEGER NOT NULL DEFAULT 1536;

DO $$
DECLARE
    pk_name text;
BEGIN
    SELECT conname
    INTO pk_name
    FROM pg_constraint
    WHERE conrelid = 'embedding_cache'::regclass
      AND contype = 'p';

    IF pk_name IS NOT NULL THEN
        EXECUTE format('ALTER TABLE embedding_cache DROP CONSTRAINT %I', pk_name);
    END IF;
END $$;

ALTER TABLE embedding_cache
    ADD PRIMARY KEY (content_hash, model_name, dimension);

-- Rebuild the generated full-text vector with both English stemming and
-- language-agnostic 'simple' tokens. Dropping the column also drops the old
-- GIN index, which we recreate below.
ALTER TABLE chunks DROP COLUMN IF EXISTS search_vector;

ALTER TABLE chunks
    ADD COLUMN search_vector tsvector
    GENERATED ALWAYS AS (
        to_tsvector(
            'english',
            coalesce(heading, '') || ' ' || coalesce(section_label, '') || ' ' || content
        )
        ||
        to_tsvector(
            'simple',
            coalesce(heading, '') || ' ' || coalesce(section_label, '') || ' ' || content
        )
    ) STORED;

CREATE INDEX IF NOT EXISTS chunks_search_vector_gin_idx
    ON chunks
    USING GIN (search_vector);
