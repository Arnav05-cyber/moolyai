-- Durable background ingestion job queue (medium-term #5).
--
-- Jobs survive process restarts, are claimed atomically with SKIP LOCKED,
-- track stage/progress, honor a per-job retry budget, and support idempotent
-- enqueue via an optional caller-supplied idempotency key.

CREATE TABLE IF NOT EXISTS ingestion_jobs (
    id UUID PRIMARY KEY,
    idempotency_key TEXT,
    file_path TEXT NOT NULL,
    file_name TEXT NOT NULL,
    file_type TEXT,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed')),
    stage TEXT NOT NULL DEFAULT 'queued',
    progress INTEGER NOT NULL DEFAULT 0
        CHECK (progress >= 0 AND progress <= 100),
    attempts INTEGER NOT NULL DEFAULT 0
        CHECK (attempts >= 0),
    max_attempts INTEGER NOT NULL DEFAULT 3
        CHECK (max_attempts BETWEEN 1 AND 20),
    outcome TEXT,
    document_id UUID,
    chunk_count INTEGER,
    error TEXT,
    queued_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at TIMESTAMPTZ,
    finished_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    locked_by TEXT,
    locked_at TIMESTAMPTZ,
    lease_expires_at TIMESTAMPTZ
);

-- Idempotent enqueue: the same caller-supplied key always maps to one job.
CREATE UNIQUE INDEX IF NOT EXISTS ingestion_jobs_idempotency_key_idx
    ON ingestion_jobs (idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- A caller may submit a new key for a file that already has an active job with
-- a different (or no) key. Remember that mapping so retrying the key later
-- remains idempotent instead of silently discarding it.
CREATE TABLE IF NOT EXISTS ingestion_job_idempotency_aliases (
    idempotency_key TEXT PRIMARY KEY,
    job_id UUID NOT NULL REFERENCES ingestion_jobs(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS ingestion_job_idempotency_aliases_job_idx
    ON ingestion_job_idempotency_aliases (job_id);

-- Worker polling: oldest due job first, restricted to queued jobs.
CREATE INDEX IF NOT EXISTS ingestion_jobs_queue_idx
    ON ingestion_jobs (next_attempt_at, queued_at)
    WHERE status = 'queued';

CREATE INDEX IF NOT EXISTS ingestion_jobs_status_idx
    ON ingestion_jobs (status, updated_at DESC);

CREATE INDEX IF NOT EXISTS ingestion_jobs_file_path_idx
    ON ingestion_jobs (file_path, queued_at DESC);

-- At most one active (queued/running) job per file path, enforced atomically
-- so concurrent enqueues cannot double-ingest the same document.
CREATE UNIQUE INDEX IF NOT EXISTS ingestion_jobs_active_path_idx
    ON ingestion_jobs (file_path)
    WHERE status IN ('queued', 'running');

-- Stale-lease recovery scans running jobs by lease expiry.
CREATE INDEX IF NOT EXISTS ingestion_jobs_running_lease_idx
    ON ingestion_jobs (lease_expires_at)
    WHERE status = 'running';
