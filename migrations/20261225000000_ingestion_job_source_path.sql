-- Preserve the original-cased source path for reading the file from disk.
-- `file_path` remains the normalized lowercase forward-slash identity used
-- for deduplication and document rows; on case-sensitive filesystems the
-- normalized form may not be readable (e.g. `/docs/report.pdf` vs `/Docs/Report.PDF`).

ALTER TABLE ingestion_jobs
    ADD COLUMN IF NOT EXISTS source_path TEXT;
