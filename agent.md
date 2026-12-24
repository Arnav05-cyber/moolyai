# Agent Work Log — Folio RAG Assistant

This document records all work completed on the Folio project (Rust/Axum backend + React/Vite/Tauri frontend) during the hardening and near-term roadmap passes.

---

## Project Summary

- **Backend:** Rust, Axum, SQLx/PostgreSQL with `pgvector`, Gemini embeddings/completions via `rig-core` / `rig-agent`, in-memory Moka caches, filesystem watcher, background scheduler.
- **Frontend:** React 19, Vite 6, TypeScript, Tailwind 4, Tauri 2.
- **Workspace model:** A single active watched folder; documents are indexed locally in PostgreSQL, retrieval is isolated to the active workspace, and file mutations are sandboxed with backups for undo.
- **Default backend:** `http://127.0.0.1:3001`
- **Default frontend dev server:** `http://127.0.0.1:5173`

---

## Phase 1 — RAG Hardening

### Retrieval and data correctness

- **Status filter:** Retrieval only considers documents with a completed/ready status, avoiding stale or failed documents leaking into answers.
- **Final cosine cutoff:** Enforced a final similarity threshold after fusion/reranking so low-relevance chunks are not passed to the model.
- **Path normalization:** Normalized workspace/document paths across ingestion, lookup, watcher events, and opening files in the UI.
- **Per-section headings:** Chunk extraction preserves section labels and per-section headings for better grounding and citation display.
- **DOCX ordering:** DOCX extraction preserves document order (paragraphs, headings, tables) so chunks and citations stay in the correct sequence.
- **PDF labels:** PDF extraction retains page labels/page numbers for grounded citations and preview alignment.
- **Chunking:** Chunker updated to carry heading/section metadata into chunks and search vectors.

### Embeddings and caching

- **Batched, dimension-aware embedding cache:** Persistent `embedding_cache` is keyed by `(content_hash, model_name, dimension)` and supports batched lookup/insert.
- **Migration `20261220000000_rag_hardening.sql`:**
  - Normalizes `chunks.embedding` and `embedding_cache.embedding` to `vector(1536)`.
  - Rebuilds the HNSW cosine index `chunks_embedding_hnsw_idx`.
  - Adds `dimension` to `embedding_cache` and changes its primary key to `(content_hash, model_name, dimension)`.
  - Rebuilds `chunks.search_vector` using combined `english` stemming + language-agnostic `simple` tokenization, with a GIN index (`chunks_search_vector_gin_idx`).
- **Embedder:** Batches embedding requests and respects configured dimensions; avoids reusing vectors of the wrong size.

### Agent/tool and watcher fixes

- **Global `SourceRegistry`:** Tool-driven knowledge base searches register retrieved sources so citations from tool results are tracked alongside preloaded RAG context.
- **Citation filtering:** Only sources actually cited by the model with exact `[Source N]` markers are surfaced; mismatched tool-read labels (e.g. `[Source 1, Page 6]`) are not falsely attached.
- **Watcher concurrency:** Filesystem watcher debouncing/concurrency hardened to avoid duplicate processing or races during bursts of changes.
- **Size/timeout guards:** Added file size and processing/command timeout guards to protect ingestion and shell tools.
- **Hygiene:**
  - Removed dead `src/db/schema.rs` (schema lives in migrations).
  - Registered `From<sqlx::Error> for ApiError`.
  - Silenced unused `RagCache::clear_response_cache` warning.
  - Clean `cargo check --all-targets`.

---

## Phase 2 — Six Near-Term Roadmap Features

### 1. Retrieval Quality Loop

- Added `RetrievalTuning` in `src/services/rag_service.rs`:
  - Query expansion (`expand_query_keywords`): keyword-oriented variant fused with the main query.
  - Reciprocal Rank Fusion (RRF) with configurable `rrf_k`.
  - Reranking toggle (initially lexical-overlap, later replaced by semantic reranking in medium-term #2).
  - Per-document chunk cap (`max_chunks_per_doc`) for result diversification.
- Tuning persisted in `RuntimeSettings` and exposed in `SettingsResponse` / `UpdateSettingsRequest`.
- Evaluation harness extended:
  - `POST /api/eval/run` runs inline or dataset-file cases and persists results to `eval_runs`, returning metrics, cases, and tuning feedback tips.
  - `GET /api/eval/history` lists persisted runs.
  - `GET /api/eval/datasets` scans `eval/*.json` and reports case counts.
  - Sample dataset at `eval/sample_dataset.json`.

### 2. Broader Ingestion & OCR

- Extended `SupportedFormat` with `Image`, `Eml`, `Msg`, `Audio`, `Video`; upload/MIME/runtime paths inherit support automatically.
- New extractors:
  - `src/extractors/image.rs`: Tesseract OCR when installed, metadata fallback otherwise, plus optional sidecar text.
  - `src/extractors/eml.rs`: `.eml` header/MIME/quoted-printable parsing and `.msg` UTF-16/ASCII string recovery.
  - `src/extractors/media.rs`: audio/video metadata fallback with sidecar transcript/note loading.
- `src/extractors/xlsx.rs`: added formula and hyperlink extraction.
- Sidecar transcript/note loading scoped to Image/Audio/Video files in `DocumentService`.
- Workspace file serving MIME types expanded for images, audio, video, and email.
- Frontend preview support for image/audio/video in `DocumentPanel`; library upload accept list and type filters updated.

### 3. Citation UX

- `SourceDto` now includes:
  - `chunk_id`, `file_path`, `page_number` (in addition to existing source fields).
- Chat markdown `[Source N]` citations are converted into clickable citation buttons.
- Clicking a citation opens `DocumentPanel` with `CitationFocus` metadata:
  - document id and workspace-relative path,
  - chunk id/index, section label, heading, page number, excerpt.
- `DocumentPanel`:
  - switches to the chunks tab,
  - shows a "Cited source" callout with page/section/heading/chunk and excerpt,
  - highlights and scrolls to the cited chunk (`folio-chunk-<index>`).
- `SourceChip`/`SourceRow` now pass full `SourceItem` objects when opening a source.

### 4. Workspace-Aware Behavior

- `DocumentService`:
  - `purge_documents_outside` removes indexed documents outside the active watched folder.
  - `count_documents_outside` counts stale documents.
- Changing the watched folder purges stale documents and reports `purged_stale` in `WorkspaceFolderResponse`.
- Backend startup also purges documents outside the active workspace.
- New endpoints:
  - `GET /api/workspace/status`
  - `POST /api/workspace/cleanup`
- Frontend Settings shows workspace counts and a "Clean stale documents" action.

### 5. Response Caching & Cost Controls

- New `src/cache.rs`:
  - Query cache, retrieval cache, and response cache (Moka, in-memory; no Redis).
  - Cache keys are dimension-aware and include `corpus_version`, model, query, history digest, filters, prompt version, and tuning signature.
  - Tracks response hits/misses, hit rate, input/output tokens, saved tokens.
- `ChatService`:
  - Caches side-effect-free RAG/agent answers.
  - Bypasses cache for requests that look mutating.
  - Returns `input_tokens`, `output_tokens`, and `cached` usage metadata.
- Config/settings:
  - `response_cache_enabled` in runtime settings.
  - Cache capacity/TTL configuration in `src/config.rs`.
- Endpoints:
  - `GET /api/cache/stats`
  - `POST /api/cache/clear`
- Frontend:
  - Chat messages show token usage and a `cached` badge.
  - Settings shows cache hit rate, entries, tokens used, tokens saved, and a clear-cache action.

### 6. Smarter Agent Actions

- **Batch patch:** `batch_patch` / `batch_patch_text_files` tool and `POST /api/actions/batch-patch`; multiple find/replace edits applied in one undoable backup operation.
- **Templates:** `src/actions/templates.rs` with `meeting_notes`, `weekly_report`, `study_guide`, `project_plan`, `research_summary`.
  - `GET /api/actions/templates`
  - `POST /api/actions/templates/apply`
- **Scheduled reports:** `src/scheduler.rs` background loop started in `--serve`, polling due schedules.
  - Persisted in `report_schedules`.
  - Endpoints: `GET/POST /api/schedules`, `PATCH/DELETE /api/schedules/{id}`, `POST /api/schedules/{id}/run`.
  - Scheduler rebuilds its action service from the currently active workspace and auto-confirms (backups still recorded for undo).
- **Session-grouped undo:** `BackupManifest.session_id`, `undo_session`, and `POST /api/actions/undo-session`; backups UI groups operations by chat session.
- **Auto-confirmation:** `AutoConfirmationHandler` in `src/actions/confirm.rs` for background/non-interactive execution.
- Tools registered in `ChatService`.
- **Frontend:** Settings UI for templates, batch edits, scheduled reports CRUD/run-now, session undo, and backup history.

---

## Database Migrations

- `migrations/20261220000000_rag_hardening.sql`
  - Embedding dimension normalization to 1536.
  - Dimension-aware embedding cache key.
  - HNSW index and bilingual/search_vector GIN index.
- `migrations/20261222000000_near_term_features.sql`
  - `eval_runs` table (+ `created_at` index).
  - `report_schedules` table (+ due index on `enabled, next_run_at`).

---

## API Surface Added/Updated

### Evaluation
- `POST /api/eval/run` — run dataset, persist result, return metrics/cases/feedback.
- `GET /api/eval/history` — persisted eval runs.
- `GET /api/eval/datasets` — available datasets in `eval/*.json`.

### Cache / Cost
- `GET /api/cache/stats`
- `POST /api/cache/clear`

### Workspace
- `GET /api/workspace/status`
- `POST /api/workspace/cleanup`
- `POST /api/workspace/folder` — now purges stale docs and returns `purged_stale`.
- `GET /api/workspace/file` — expanded MIME types.

### Agent Actions / Automation
- `GET /api/actions/templates`
- `POST /api/actions/templates/apply`
- `POST /api/actions/batch-patch`
- `POST /api/actions/undo-session`
- `GET/POST /api/schedules`
- `PATCH/DELETE /api/schedules/{id}`
- `POST /api/schedules/{id}/run`

### Settings / Chat
- `GET/PATCH /api/settings` — adds retrieval tuning and cache toggle fields.
- `POST /api/chat` — response includes `input_tokens`, `output_tokens`, `cached`; sources include `chunk_id`, `file_path`, `page_number`.

---

## Frontend Changes

- `frontend/src/api/types.ts`: synced all new DTOs (`SourceItem` citation fields, chat usage, settings fields, workspace purge status, eval runs/datasets/feedback, cache stats, workspace status/cleanup, action templates, batch patch, undo session, schedules, `CitationFocus`).
- `frontend/src/api/client.ts`: added methods for all new endpoints.
- `frontend/src/store/chats.ts`: message usage metadata (`inputTokens`, `outputTokens`, `cached`).
- `frontend/src/views/ChatView.tsx`: clickable `[Source N]` citations, citation buttons, usage/cached display, full-source opening.
- `frontend/src/components/SourceChip.tsx`: passes full source to open handler.
- `frontend/src/components/DocumentPanel.tsx`: citation focus state, cited-source callout, chunk highlighting/scrolling, image/audio/video previews.
- `frontend/src/App.tsx`: `OpenPanelState` carries citation focus; `openSourcePanel`; maps usage into stored messages.
- `frontend/src/views/SettingsView.tsx`: retrieval tuning (top K, query expansion, rerank, RRF k, per-doc chunk cap), cache stats/clear, workspace status/cleanup, templates, batch edits, schedules, session undo, eval dataset selector + history + feedback.
- `frontend/src/views/LibraryView.tsx`: upload accept formats and type filters for new formats.

---

## New / Key Backend Files

- `src/cache.rs` — response/query/retrieval caches and usage stats.
- `src/scheduler.rs` — background scheduled report runner.
- `src/actions/templates.rs` — document templates.
- `src/extractors/image.rs`, `eml.rs`, `media.rs` — new format extractors.
- `migrations/20261220000000_rag_hardening.sql`
- `migrations/20261222000000_near_term_features.sql`
- Modified core files: `src/api/{dto,routes,mod,errors}.rs`, `src/services/{rag_service,chat_service,document_service}.rs`, `src/actions/{mod,backup,confirm}.rs`, `src/extractors/{mod,docx,pdf,xlsx}.rs`, `src/repository/*`, `src/processing/*`, `src/tools/*`, `src/watcher.rs`, `src/runtime.rs`, `src/config.rs`, `src/main.rs`, `src/eval.rs`.

---

## Verification

- `cargo check --all-targets` — clean (one pre-existing PowerShell stderr quirk; no compiler errors/warnings after dead-code cleanup).
- `cargo test` — **30 passed, 0 failed**.
- `npm run build` in `frontend/` — succeeded (`tsc -b && vite build`; only Vite large-chunk advisory).
- Runtime smoke test after launching:
  - `GET /api/health` → `200 {"status":"ok","db":"connected",...}`
  - `GET /api/settings`, `/api/cache/stats`, `/api/eval/history`, `/api/eval/datasets`, `/api/workspace/status`, `/api/actions/templates`, `/api/schedules` → all `200`.
  - Frontend `GET http://127.0.0.1:5173/` → `200`.

## Running Locally

1. Ensure `.env` contains `DATABASE_URL` and `GEMINI_API_KEY`.
2. Backend:
   ```powershell
   cargo run -- --serve
   ```
3. Frontend:
   ```powershell
   cd frontend
   npm run dev
   ```
4. Open `http://127.0.0.1:5173/`.

## Git

Committed and pushed to `main`:

- `6316919` — `feat: harden RAG pipeline and add near-term retrieval, ingestion, citation, workspace, caching, and agent action features`
- Remote: `https://github.com/Arnav05-cyber/moolyai.git`


---

## Medium-Term #1: Persistent Cache + Token/Cost Budgets

- **PostgreSQL L2 response cache** (`migrations/20261223000000_persistent_cache_budgets.sql`):
  - `response_cache` mirrors every side-effect-free response written to Moka L1; `get_response` is read-through (Moka -> Postgres -> hydrate Moka) and inserts are write-through.
  - `cache_state` persists `corpus_version` across restarts and shares cache invalidation epochs across processes; `sync_persisted_corpus()` refreshes the local epoch before chat/retrieval so another process's clear/invalidate is respected without a restart.
  - Expired rows are pruned by a background cleanup loop (`CACHE_CLEANUP_INTERVAL_SECS`, default 300s) and trimmed to `RESPONSE_CACHE_CAPACITY`; cache failures only log warnings.
  - `CACHE_BACKEND=memory` disables the persistent mirror; default is `postgres`.
- **Usage/spend ledger** (`usage_events`): append-only token/cost history used for budgets, summaries, and recent activity. `clear_cache` deletes cached responses only; usage history is reset solely via the separate confirmed `/api/usage/reset` action.
- **Budgets**: daily token budget, monthly estimated-cost budget (USD), warning threshold fraction (0.1-1.0), and enforcement mode (`warn` by default, optional `block` returning HTTP 429 / job error only for new model calls; cached hits remain free and allowed). Budget settings live in `folio_settings.json` via `GET/PATCH /api/settings`.
- **API**:
  - `GET /api/cache/stats` now includes `cache_backend`, `persisted_response_entries`.
  - `GET /api/usage/summary` returns today's tokens/requests, month-to-date estimated cost, cache savings, and evaluated budget status/message.
  - `GET /api/usage/events?limit=50` returns recent usage events.
  - `POST /api/usage/reset` resets usage history and counters.
  - Chat responses include `budget_warning` (warn mode / post-call threshold crossings).
- **Frontend**: Settings shows cache backend/persisted entries, usage summary, budget progress bars, editable budget controls + enforcement mode, recent usage events, separate clear-cache and reset-usage actions; Chat shows budget warnings inline with assistant messages.
- **Tests**: 33 unit/integration tests (including an env-gated PostgreSQL persistence/restart/clear-preserves-usage test run with `FOLIO_TEST_DATABASE_URL`).

## Citation Mapping + Math Rendering Fix

- Backend `filter_cited_sources` now parses multi-citations (`[Source 1, 2]`, `[Source 1 and 2]`, ranges `[Source 1-3]`) while still rejecting non-source labels like `[Source 1, Page 6]`.
- Response/DTO/cache now carry parallel `source_numbers` (and `SourceDto.source_number`) so filtering uncited excerpts no longer shifts `[Source N]` to the wrong source; legacy cached rows fall back to sequential numbering.
- Frontend citation renderer maps each number via `source_number`, renders each number in `[Source 1, 2]` clickable, and overrides ReactMarkdown `urlTransform` so custom `folio-cite:` links are no longer stripped.
- Math: both system prompts request `$...$` / `$$...$$`; frontend normalizes `\(...\)` / `\[...\]` delimiters before remark-math/KaTeX in chat answers and document preview.
- Verified: `cargo check --all-targets` clean; `cargo test` **33 passed**; `npm run build` succeeded.

## Cache Hit Fix (Standalone Questions in a Thread)

- Root cause of 0% response cache hit rate: `response_key` always included a digest of the full conversation history, so asking the same standalone question at a later turn in the same thread produced a new key (and short questions also triggered history-based query rewriting because `looks_like_followup` treated `<= 5` words as follow-ups).
- `looks_like_followup` now only auto-treats `<= 2` word fragments plus explicit follow-up markers as context-dependent; "what is sampling"/"what is aliasing" are standalone.
- Both `answer_with_actions` and `answer_rag_only` now use `is_context_dependent(question, history)`: only context-dependent turns include conversation history in the cache key, prompt, and query rewrite. Standalone questions use `no-history` in the cache key and omit history from the prompt.
- Live verified: same question with two different histories returned first `cached=false`, second `cached=true` with identical tokens/answer; cache stats went `response_misses=1, response_hits=1, response_hit_rate=0.5`. All 33 tests pass.

## Cache Completion Pass (All #1 Follow-ups)

- **Query-rewrite tracking + caching:** `rewrite_query_with` now records its Gemini call in the usage ledger as `mode="rewrite"` (input/output tokens + estimated cost), caches the rewritten query in Moka keyed by `(model, normalized question, history digest)` via `rewrite_key`/`get_rewrite`/`insert_rewrite`, and records a free cached usage event on rewrite hits. Rewrite spend is included in budget preflight (preflight re-checked after a rewrite call) and budget warnings.
- **Settings saves stop wiping caches unnecessarily:** `PATCH /api/settings` snapshots retrieval tuning and calls `invalidate_retrieval()` only when `query_expansion_enabled`, `rerank_enabled`, `rrf_k`, or `max_chunks_per_doc` actually changed. Budget/cache-toggle/model/top_k/auto-index edits leave `corpus_version` and cached responses intact.
- **Single-flight dedupe:** `RagCache::response_lock` uses a per-response-key `tokio::sync::Mutex` (`in_flight` Moka cache) so concurrent identical cacheable requests coalesce; the first runs and inserts, waiters re-check the cache and return the cached answer. Both agent and RAG-only paths use the same helper (`cached_response`).
- **Persistent query-embedding + retrieval caches:** migration `20261223010000_persistent_query_retrieval_cache.sql` adds `query_embedding_cache` and `retrieval_cache` (JSONB payloads, TTL `expires_at`); `get_query_embedding`/`insert_query_embedding` and `get_retrieval`/`insert_retrieval` now read/write through Moka L1 -> Postgres L2. Expired rows are pruned by `cleanup_expired`, and `clear_all` clears all three persistent cache tables while still preserving `usage_events`.
- **Cache logs at info:** response cache hit/miss, query-rewrite cache hit, rewrite completion, and retrieval cache hit are logged at `INFO` (visible with default `RUST_LOG`).
- **Tests:** 34 passed (`cargo test`), including new `rewrite_cache_roundtrip_and_single_flight_lock` and extended PostgreSQL persistence test covering query embeddings and retrieval results.
- **Live verified:** standalone repeat `cached=false -> cached=true`; follow-up with different `top_k` returned `cached=false` with a `rewrite cached=true` usage event and identical rewritten query; budget-only settings PATCH left `corpus_version` unchanged; concurrent identical `/api/chat` requests produced one non-cached `rag` event + one cached `rag` event with identical answer/tokens and log lines `Response cache miss` then `Response cache hit`.

## Cache Verification Pass + Settings Invalidation Fix

- Independently verified all cache items with live `/api/chat`, `/api/chat/jobs`, settings, usage, and PostgreSQL checks (using `gemini-3.1-flash-lite-preview` after the `gemini-3-flash-preview` free-tier quota was exhausted):
  - **Rewrite tracking + cache:** follow-up `Explain that again` with same history and different `top_k` produced `rewrite cached=false (139/3 tokens, cost 0.000015)` then `rewrite cached=true (same tokens, cost 0)` with identical rewritten query; usage summary delta included rewrite tokens/cost (`today_total_tokens +2973 = 142 rewrite + 2831 answer`).
  - **Settings cache preservation:** budget-only `PATCH /api/settings` left `corpus_version` unchanged and the next identical question was `cached=true`; tuning change (`max_chunks_per_doc 2 -> 3`) bumped `corpus_version` and the same question was `cached=false`, reverting bumped again. Found/fixed a real bug where the prior tuning snapshot was captured after mutations (so tuning changes never invalidated); added `TuningFingerprint` captured before mutations plus `settings_cache_tests::tuning_fingerprint_detects_only_retrieval_tuning_changes`.
  - **Single-flight:** two concurrent identical fresh requests produced one `cached=false` and one `cached=true` with identical answer/tokens, non-cached `today_requests +1`, cached `+1`, exactly two usage events, and logs `Response cache miss` then `Response cache hit`.
  - **Persistent L2 caches:** after a full backend restart (L1 empty), the same question returned `cached=true` from Postgres `response_cache`; a retrieval L2 probe logged `Retrieval cache hit (Postgres L2)`; a different `top_k` probe bypassed the response+retrieval caches and logged `Query embedding cache hit (Postgres L2)` then `Hybrid retrieval completed retrieved=7`.
  - **Clear behavior:** `POST /api/cache/clear` zeroed `response_cache`, `query_embedding_cache`, and `retrieval_cache` row counts while `usage_events` stayed at 38; `corpus_version` bumped `16 -> 17`.
  - Added `info` logs for Postgres L2 query-embedding/retrieval hits.
- Tests: full `cargo test` with `FOLIO_TEST_DATABASE_URL` -> **35 passed, 0 failed**.

## Medium-Term #2: True Semantic Reranking

- **Design:** replaced the lexical-overlap reranker with embedding-similarity reranking. `retrieve()` computes/reuses the main query embedding, retrieves hybrid RRF candidates, optionally fuses query-expansion candidates, then resolves query-to-chunk cosine similarity from stored `chunks.embedding` and blends normalized RRF (30%) with normalized semantic similarity (70%) (`SEMANTIC_RERANK_WEIGHT = 0.70`, `SEMANTIC_RERANK_VERSION = "semantic-v1"`).
- **Candidate coverage:** hybrid search now fills `vector_distance` with `(c.embedding <=> query_vector)` for FTS-only candidates too (dense hits already have it), so every semantically scoreable candidate has a fallback signal.
- **Score cache:** `RagCache::rerank_scores` (Moka) caches per-`(corpus_version, embedding model, dimension, chunk_id, normalized query)` scores via `rerank_score_key`; misses are batch-fetched by `chunk_repository::semantic_scores_for_chunks` and written back. Invalidated on `invalidate_retrieval()`, corpus-version sync, and `clear_all()`.
- **Cache integration:** tuning signature includes `rk=semantic-v1`, so old lexical-ranked retrieval/response cache entries are never reused. Toggling `rerank_enabled` still bumps `corpus_version` and clears retrieval + rerank caches; when off, retrieval skips semantic scoring and logs `rr=false`.
- **Observability:** `INFO Semantic rerank applied` log includes candidate count, scored count, `score_cache_hits`, and `score_cache_misses`; DB lookup failures warn and fall back to candidate `vector_distance`.
- **Settings/UI sync:** `RuntimeSettings` doc, eval feedback tip (`routes.rs`), and Settings retrieval copy updated to describe semantic reranking; no new API fields/controls were needed because `rerank_enabled` is the existing toggle.
- **Tests:** added `semantic_rerank_prefers_higher_semantic_similarity`, `semantic_rerank_uses_explicit_score_map_and_rrf_tiebreak`, `semantic_rerank_is_deterministic_without_semantic_signal`, and `cache::tests::rerank_score_cache_is_versioned_normalized_and_cleared`.
- **Verification:** `cargo check --all-targets` clean; full `cargo test` with `FOLIO_TEST_DATABASE_URL` -> **39 passed, 0 failed**; `npm run build` succeeded.
- **Live verified** against 5 indexed DSP/business lecture documents via `/api/eval/run` inline cases (hit_rate=1.0, MRR=1.0, nDCG=1.0 on all runs):
  - fresh run: `Semantic rerank applied ... candidates=23 scored=23 score_cache_hits=0 score_cache_misses=23` and `tuning=...|rk=semantic-v1`.
  - same queries with `top_k=6` (bypasses retrieval cache): score cache fully warm -> `candidates=23 ... score_cache_hits=23 score_cache_misses=0` (20/20 and 22/22 for other queries).
  - repeat with `top_k=5`: `Retrieval cache hit ... hits=5`.
  - `PATCH /api/settings {"rerank_enabled": false}` bumped `corpus_version` `20 -> 21`, logged `rr=false` and no semantic-rerank line; re-enabling bumped `21 -> 22` and reran rerank with `score_cache_hits=0` (score cache cleared by invalidation).

## Medium-Term #3: OCR-Grade PDF Ingestion

- **Design:** PDF extraction now detects sparse/no-text pages and falls back to rendering those pages and OCR-ing them, while normal text pages keep the embedded text layer untouched. Pages with fewer than `OCR_MIN_PDF_TEXT_CHARS` non-whitespace characters (default 40) are considered sparse.
- **Pure-Rust rasterizer + shared OCR helper:** added `hayro` for CPU PDF page rendering to PNG (`OCR_PDF_RENDER_SCALE`, default 2.0, clamped to 0.5–4.0 and capped at 2600px / 6M pixels) and extracted Tesseract invocation into `src/extractors/ocr.rs`, shared by image and PDF extractors. The helper:
  - supports `TESSERACT_BIN` (custom binary path), `OCR_LANGUAGE`, and `OCR_TIMEOUT_SECS` (default 30s, clamped 1–600s);
  - runs `tesseract <input> stdout --psm 3 [-l <lang>]` with stdout/stderr redirected to temp files to avoid pipe deadlocks, polls with timeout + kill, cleans up temp files, and trims output;
  - probes `tesseract --version` lazily only when a sparse page needs OCR, so normal PDFs do not spawn a process or rasterize.
- **Page labels & citations:** OCR output is fed through the same `text_to_blocks` heading/list/paragraph heuristics and keeps 1-based `Page N` labels/indexes, preserving order even if a scanned page fails OCR and is skipped. Normalization and chunking tests confirm `section_label`/citation context is preserved (`[Page 1]`).
- **Graceful fallback:** if Tesseract is unavailable or OCR fails, sparse pages keep their embedded text when present; punctuation-only OCR noise is ignored; if an empty/scanned PDF still has no extractable text, ingestion fails with an explicit install/`TESSERACT_BIN`/`OCR_ENABLED` hint instead of crashing. Image OCR now uses the shared helper and updated metadata message.
- **Config/UI sync:** bumped default `PARSER_VERSION` 2 -> 3 so existing documents can be re-evaluated under the new parser. New OCR knobs are env-configured (`OCR_ENABLED`, `OCR_MIN_PDF_TEXT_CHARS`, `OCR_PDF_RENDER_SCALE`, `OCR_TIMEOUT_SECS`, `OCR_LANGUAGE`, `TESSERACT_BIN`); Settings Data copy now mentions scanned PDFs and images via Tesseract. No new runtime settings/API fields were needed.
- **Tests:** 10 new extractor tests covering embedded-text PDFs skipping OCR, empty scanned pages being rendered/OCRed, image-only PDF rendering via an image XObject, mixed PDFs OCR-ing only sparse pages, sparse text replacement, page-label preservation when a page is skipped, punctuation-only OCR rejection, disabled/unavailable OCR behavior, OCR labels flowing through normalize/chunk, render-scale clamping, and fake Tesseract command success/failure + missing binary handling.
- **Verification:** `cargo check --all-targets` clean; full `cargo test` with `FOLIO_TEST_DATABASE_URL` -> **55 passed, 0 failed**; `npm run build` succeeded.
- **Live verified** (no real Tesseract installed locally; used a temporary fake `TESSERACT_BIN` and an empty-page PDF probe):
  - uploaded scanned PDF while a fake Tesseract was configured: log showed `PDF OCR fallback recovered page text pages=1 ocr_pages=1`, document indexed with 1 chunk, `section_label=Page 1`, content prefixed `[Page 1]` and containing the OCR text;
  - with the real backend (no Tesseract), uploading the same scanned PDF failed gracefully with `No extractable text found in PDF (OCR fallback is unavailable; install Tesseract or set TESSERACT_BIN)` and the failed document was cleaned up;
  - probe document/file removed; existing 5 documents (141 chunks) re-indexed under parser v3, with a temporary fake-OCR page restored by re-uploading the original PDF and verified to contain no fake OCR text.

## Medium-Term #4: Streaming Chat + Cancellation

- **RAG SSE streaming:** added `POST /api/chat/stream` with typed SSE events `meta`, `delta`, `reset`, `done`, `error`, `cancelled` plus 15s keep-alive comments. Added `ChatStreamChunk::{Sources { used_rag, ... }, Text, Reset}`, `StreamCancelled`, and `drive_agent_stream` over `rig-agent` multi-turn streaming in `chat_service.rs`, with streaming wrappers for both RAG-only and action-agent paths. Cache hits emit `Sources` + full answer text + `done`; provider retries emit `reset`; `BudgetExceeded` maps to an `error` event with `code: "budget_exceeded"`; cache/usage accounting only runs after the stream completes, so disconnecting/dropping the stream cancels generation before writes (verified by unit test and route `tx.closed()` select).
- **Job event streaming + cancellation:** `JobStore` now keeps per-job `partial_answer`, monotonic `seq`, a broadcast channel, and a cancellation watch receiver. `GET /api/chat/jobs/{id}/events` subscribes and emits an initial `snapshot` (captured under the same lock as subscription), then live `delta`/`reset`/`approval`/`running`/`done`/`error`/`cancelled` envelopes; clients dedup by `seq`, lagged receivers resync from a fresh snapshot, and the stream closes after terminal state. `POST /api/chat/jobs/{id}/cancel` returns 200 `"cancelling"`/`"cancelled"`, 409 for finished jobs, 404 for missing jobs; `CancelOutcome` adds idempotent `AlreadyRequested`. `start_chat_job` drives `answer_with_actions_stream`, drains deltas through a forwarder, races the answer future against the cancel signal, and drops the future on cancel to skip post-stream cache/usage writes. Cancellation wins late-completion and late-approval races (`finish_done`, guarded `set_awaiting_approval`/`set_running`), resolves pending approval senders, and sets job status `cancelled` with preserved `partial_answer`. Job response DTO includes optional `partial_answer`; status adds `"cancelled"`.
- **Frontend streaming UX:** `api.streamChatJobEvents` parses SSE from `fetch` + `ReadableStream` (async generator handling chunk boundaries, CRLF, multi-line data, EOF flush, cleanup) and `api.cancelChatJob` posts cancellation. `App.tsx` creates an assistant placeholder `Message` (`streaming`/`stopped` flags), applies `snapshot`/`delta`/`reset`/`approval`/`running`/`done`/`error`/`cancelled` with `seq` dedup, finalizes done/cancelled (preserving partial content), falls back to `GET /api/chat/jobs/{id}` if the stream closes without a terminal event, and cleans up empty placeholders. `ChatView.tsx` adds streaming cursor, "Generation stopped" badge, and a Stop button while `sending` with `cancelling` feedback; `loadThreads` clears persisted `streaming` flags after reload.
- **Testing fixes:** added immediate disconnect cancellation (`tx.closed()`), made `ChatStreamChunk::Sources` carry real `used_rag` (including cached/false cases) so `meta` is emitted consistently, surfaced `budget_exceeded` error code, fixed repeated-cancel outcome, suppressed post-cancel approvals and late completion `done`, and added tests for cancellation winning both races.
- **Verification:** `cargo check --all-targets` clean (no warnings); full `cargo test` with `FOLIO_TEST_DATABASE_URL` -> **64 passed, 0 failed**; `npm run build` succeeded; independent static review completed for backend Steps 1/2.
- **Live verified** (rebuilt backend on `127.0.0.1:3001`, model `gemini-3.1-flash-lite-preview`):
  - `POST /api/chat/stream` emitted `meta` (`used_rag:true`, 5 sources), multiple `delta` frames, then `done` for a Week 10 RAG question; non-RAG greeting emitted `meta` with `used_rag` from retrieval decision, deltas, and `done`.
  - Job SSE streamed `snapshot(seq=0)`, five `delta` frames, and `done` with a 478-char answer for a Week 11 summary question.
  - `POST /api/chat/jobs/{id}/cancel` during pre-first-token generation returned `"cancelling"`, a second cancel returned `"cancelling"` (`Cancellation already requested`), SSE emitted `snapshot -> cancelled(partial_answer:"")`, and job status became `cancelled`.
  - Approval flow: SSE emitted `snapshot -> approval(write_text_file)`; approving via `POST /api/approvals/{id}` emitted `running -> delta x3 -> done` with `touched_paths=["stream_test_approved3.txt"]` and the file content was written correctly (test file removed afterward).
  - Cancel during approval: SSE emitted `snapshot -> approval`, cancel returned 200, stream emitted `cancelled` and job ended `cancelled` with `pending_approval:null`; no file was created.

## Deferred

Medium-term #1 (persistent cache, budgets, and all follow-ups), #2 (true semantic reranking with cached scores), #3 (OCR-grade PDF ingestion), and #4 (streaming chat + cancellation) are complete. Remaining medium-term roadmap:

- #5 Persistent ingestion job queue
- #6 Auth / multi-user / security
- #7 Observability / resilience
- #8 CI/CD + integration tests
- #9 Frontend performance / deeper knowledge UX
- #10 Evaluation / tuning maturity
