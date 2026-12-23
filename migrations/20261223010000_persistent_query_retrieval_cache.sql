-- Persistent L2 mirrors for the in-memory query-embedding and retrieval caches.
-- Both tables are TTL-bounded and pruned by the existing cache cleanup loop;
-- retrieval keys already embed corpus_version so invalidation never serves stale rows.

CREATE TABLE IF NOT EXISTS query_embedding_cache (
    cache_key TEXT PRIMARY KEY,
    model TEXT NOT NULL,
    dimension INTEGER NOT NULL,
    query TEXT NOT NULL,
    vector JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS query_embedding_cache_expires_idx
    ON query_embedding_cache (expires_at);

CREATE TABLE IF NOT EXISTS retrieval_cache (
    cache_key TEXT PRIMARY KEY,
    chunks JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS retrieval_cache_expires_idx
    ON retrieval_cache (expires_at);
