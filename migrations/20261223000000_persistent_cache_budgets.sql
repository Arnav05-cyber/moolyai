-- Persistent response cache + usage/cost ledger for medium-term cost controls.
--
-- 1. cache_state keeps the corpus version across restarts so old cached rows
--    can never be served after a new epoch.
-- 2. response_cache is a persistent L2 mirror of the in-memory response cache.
-- 3. usage_events is an append-only ledger used for spend/token budgets and
--    history. Clearing the cache never touches this table.

CREATE TABLE IF NOT EXISTS cache_state (
    id BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (id),
    corpus_version BIGINT NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO cache_state (id, corpus_version)
VALUES (TRUE, 0)
ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS response_cache (
    cache_key TEXT PRIMARY KEY,
    mode TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    workspace_path TEXT,
    answer TEXT NOT NULL,
    used_rag BOOLEAN NOT NULL DEFAULT FALSE,
    effective_query TEXT,
    sources JSONB NOT NULL DEFAULT '[]'::jsonb,
    source_numbers JSONB NOT NULL DEFAULT '[]'::jsonb,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL,
    last_hit_at TIMESTAMPTZ,
    hit_count BIGINT NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS response_cache_expires_idx
    ON response_cache (expires_at);

CREATE INDEX IF NOT EXISTS response_cache_last_used_idx
    ON response_cache (COALESCE(last_hit_at, created_at));

CREATE TABLE IF NOT EXISTS usage_events (
    id UUID PRIMARY KEY,
    mode TEXT NOT NULL,
    model TEXT NOT NULL,
    workspace_path TEXT,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    estimated_cost_usd DOUBLE PRECISION NOT NULL DEFAULT 0,
    cached BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS usage_events_created_at_idx
    ON usage_events (created_at DESC);
