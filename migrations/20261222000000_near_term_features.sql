-- Near-term roadmap features:
-- 1. Persisted retrieval evaluation runs + tuning feedback history.
-- 2. Scheduled report automations.
-- 3. Workspace scoping metadata helpers / indexes.

CREATE TABLE IF NOT EXISTS eval_runs (
    id UUID PRIMARY KEY,
    dataset_name TEXT NOT NULL,
    k INTEGER NOT NULL,
    total_cases INTEGER NOT NULL,
    hit_rate DOUBLE PRECISION NOT NULL,
    mean_recall DOUBLE PRECISION NOT NULL,
    mrr DOUBLE PRECISION NOT NULL,
    mean_ndcg DOUBLE PRECISION NOT NULL,
    cases JSONB NOT NULL DEFAULT '[]'::jsonb,
    config JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS eval_runs_created_at_idx ON eval_runs (created_at DESC);

CREATE TABLE IF NOT EXISTS report_schedules (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    prompt TEXT NOT NULL,
    interval_minutes INTEGER NOT NULL DEFAULT 60,
    output_path TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    last_run_at TIMESTAMPTZ,
    next_run_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_status TEXT,
    last_output_path TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS report_schedules_due_idx
    ON report_schedules (enabled, next_run_at);
