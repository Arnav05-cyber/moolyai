ALTER TABLE documents
    ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'indexed',
    ADD COLUMN IF NOT EXISTS last_error TEXT,
    ADD COLUMN IF NOT EXISTS page_count INTEGER;

CREATE INDEX IF NOT EXISTS documents_status_idx
    ON documents (status);
