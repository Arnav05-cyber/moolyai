-- Scope ingestion jobs to the workspace they were enqueued from, and remember
-- re-index requests that arrive while a job is already running so they are not
-- silently dropped when the in-flight attempt finishes.

ALTER TABLE ingestion_jobs
    ADD COLUMN IF NOT EXISTS workspace_root TEXT;

ALTER TABLE ingestion_jobs
    ADD COLUMN IF NOT EXISTS rerun_requested BOOLEAN NOT NULL DEFAULT FALSE;

-- Active-job uniqueness is per workspace: two workspaces can legitimately
-- reference different files that normalize to the same display path only if
-- their roots differ, and workspace switches fail/cancel the old root's jobs.
DROP INDEX IF EXISTS ingestion_jobs_active_path_idx;
CREATE UNIQUE INDEX IF NOT EXISTS ingestion_jobs_active_path_idx
    ON ingestion_jobs (workspace_root, file_path)
    WHERE status IN ('queued', 'running');

-- Worker polling is workspace-scoped.
DROP INDEX IF EXISTS ingestion_jobs_queue_idx;
CREATE INDEX IF NOT EXISTS ingestion_jobs_queue_idx
    ON ingestion_jobs (workspace_root, next_attempt_at, queued_at)
    WHERE status = 'queued';
