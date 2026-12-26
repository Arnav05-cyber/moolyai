mod actions;
mod api;
mod cache;
mod config;
mod db;
mod eval;
mod extractors;
mod models;
mod processing;
mod repository;
mod runtime;
mod scheduler;
mod services;
mod tools;
mod watcher;

use std::env;
use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use rig_core::providers::gemini::Gemini;
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{info, warn};

use actions::backup::BackupManager;
use actions::confirm::CliConfirmationHandler;
use actions::guard::WorkspaceGuard;
use actions::ActionService;
use api::AppState;
use cache::RagCache;
use config::AppConfig;
use processing::embedder::Embedder;
use runtime::{scan_and_reconcile, RuntimeSettings, RuntimeState};
use services::chat_service::{ChatService, ConversationHistory};
use services::document_service::{DocumentService, PathLocks};
use services::ingestion_queue::{IngestionQueue, IngestionQueueConfig};
use services::rag_service::RagService;

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}

fn parse_eval_arg() -> Option<PathBuf> {
    let args: Vec<String> = env::args().collect();
    args.windows(2)
        .find(|w| w[0] == "--eval")
        .map(|w| PathBuf::from(&w[1]))
}

fn has_flag(flag: &str) -> bool {
    env::args().any(|a| a == flag)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    dotenvy::dotenv().ok();
    init_tracing();

    // 1. Load configuration from environment with sensible defaults
    let config = AppConfig::from_env()?;

    // 2. Connect to PostgreSQL with bounded pool & timeouts
    let pool = db::connections::connect_to_database(
        &config.database_url,
        config.db_max_connections,
        config.db_acquire_timeout,
    )
    .await?;

    // 3. Run database migrations
    sqlx::migrate!("./migrations").run(&pool).await?;
    info!("Database migrations completed");

    // 4. Initialize Gemini provider & models
    let provider = Gemini::from_env()?;
    let embedding_model: Embedder = provider
        .embedding(&config.embedding_model, Some(config.embedding_dim as usize))
        .erase();

    let runtime_settings = RuntimeSettings::load_or_default(
        config.assistant_dir.clone(),
        config.completion_model.clone(),
        config.retrieval_top_k,
    );
    let completion_model = provider
        .completion(&runtime_settings.completion_model)
        .erase();

    // 5. Build shared application services
    let cache = Arc::new(RagCache::new(
        config.query_cache_capacity,
        config.query_cache_ttl,
        config.retrieval_cache_capacity,
        config.retrieval_cache_ttl,
        config.response_cache_capacity,
        config.response_cache_ttl,
    ));
    if config.cache_backend == "postgres" {
        cache.attach_pool(pool.clone());
        match cache.init_persistent_state().await {
            Ok(version) => info!(
                corpus_version = version,
                "Persistent cache (responses, query embeddings, retrievals) + usage ledger enabled"
            ),
            Err(e) => warn!(error = %e, "Failed to initialize persistent cache state; continuing with in-memory cache"),
        }
    } else {
        info!("CACHE_BACKEND=memory; persistent caches disabled");
    }
    let path_locks = Arc::new(PathLocks::default());

    let document_service = DocumentService::new(
        pool.clone(),
        embedding_model.clone(),
        &config,
        cache.clone(),
        path_locks,
    );
    let rag_service = RagService::new(pool.clone(), embedding_model, &config, cache.clone());
    rag_service.update_tuning(services::rag_service::RetrievalTuning {
        query_expansion_enabled: runtime_settings.query_expansion_enabled,
        rerank_enabled: runtime_settings.rerank_enabled,
        rrf_k: runtime_settings.rrf_k,
        max_chunks_per_doc: runtime_settings.max_chunks_per_doc,
    });

    // Optional offline/online RAG benchmark mode: `cargo run -- --eval eval/sample_dataset.json`
    if let Some(eval_path) = parse_eval_arg() {
        let k = config.retrieval_top_k as usize;
        info!(path = ?eval_path, k, "Running RAG evaluation benchmark");
        let summary = eval::run_eval_file(&rag_service, &eval_path, k).await?;

        println!("\n========== RAG EVAL SUMMARY (K={}) ==========", summary.k);
        println!("Cases:     {}", summary.total_cases);
        println!("Hit@{}:     {:.3}", summary.k, summary.hit_rate);
        println!("Recall@{}:  {:.3}", summary.k, summary.mean_recall);
        println!("MRR:       {:.3}", summary.mrr);
        println!("nDCG@{}:    {:.3}", summary.k, summary.mean_ndcg);
        for case in &summary.cases {
            println!(
                "  [{}] RR={:.2} Recall={:.2} | {} -> {:?}",
                if case.hit { "PASS" } else { "MISS" },
                case.reciprocal_rank,
                case.recall,
                case.query,
                case.retrieved_files
            );
        }
        return Ok(());
    }

    // 6. Set up workspace directory & runtime watcher manager
    let active_dir = runtime_settings.watched_folder.clone();
    fs::create_dir_all(&active_dir)?;
    // Workspace isolation: only documents inside the active folder remain indexed.
    match document_service.purge_documents_outside(&active_dir).await {
        Ok(0) => {}
        Ok(removed) => info!(removed, dir = ?active_dir, "Purged stale documents outside active workspace on startup"),
        Err(e) => warn!(error = %e, "Failed to purge stale workspace documents on startup"),
    }
    let runtime_state = RuntimeState::new(runtime_settings.clone());

    let guard = Arc::new(WorkspaceGuard::new(&active_dir)?);
    let backups = Arc::new(BackupManager::new(&guard, config.backup_max_operations)?);
    let confirmer = Arc::new(CliConfirmationHandler);
    let action_service = ActionService::new(
        guard,
        backups.clone(),
        confirmer,
        document_service.clone(),
        config.shell_timeout,
    );

    let chat_service = ChatService::new(
        completion_model,
        rag_service.clone(),
        action_service.clone(),
        runtime_settings.retrieval_top_k,
        runtime_state.settings.clone(),
    );

    // 7. Start recursive filesystem watcher
    runtime_state
        .start_or_switch_watcher(&active_dir, document_service.clone())
        .await?;

    // HTTP API server mode for Folio Desktop App & future NestJS gateway: `cargo run -- --serve`
    if has_flag("--serve") {
        // Background pruning for the persistent response cache.
        {
            let cleanup_cache = rag_service.cache();
            let cleanup_capacity = config.response_cache_capacity;
            let cleanup_interval = config.cache_cleanup_interval;
            tokio::spawn(async move {
                cache::run_cache_cleanup_loop(cleanup_cache, cleanup_capacity, cleanup_interval)
                    .await;
            });
        }

        // Background scheduler for user-defined scheduled reports.
        {
            let pool_loop = pool.clone();
            let chat_loop = chat_service.clone();
            let runtime_loop = runtime_state.clone();
            let docs_loop = document_service.clone();
            let backup_cap = config.backup_max_operations;
            let shell_t = config.shell_timeout;
            tokio::spawn(async move {
                scheduler::run_scheduler_loop(
                    pool_loop,
                    chat_loop,
                    runtime_loop,
                    docs_loop,
                    backup_cap,
                    shell_t,
                )
                .await;
            });
        }

        if runtime_settings.auto_index {
            let scan_dir = active_dir.clone();
            let scan_service = document_service.clone();
            tokio::spawn(async move {
                info!(dir = ?scan_dir, "Running initial background document scan (auto_index enabled)");
                let (ing, upd, mov, skip, rem, fail) =
                    scan_and_reconcile(&scan_dir, &scan_service).await;
                info!(
                    ingested = ing,
                    updated = upd,
                    moved = mov,
                    skipped = skip,
                    removed = rem,
                    failed = fail,
                    "Initial background scan complete"
                );
            });
        } else {
            info!(dir = ?active_dir, "auto_index is disabled; skipping automatic startup indexing");
        }

        // Durable background ingestion queue workers (PDF/DOCX/HTML/etc.),
        // scoped to the active workspace. Fail stale jobs from any previously
        // configured workspace before workers start claiming work.
        let ingestion_queue = IngestionQueue::new(
            pool.clone(),
            Arc::new(document_service.clone()),
            IngestionQueueConfig::from_app_config(&config),
            active_dir.clone(),
        );
        if let Err(e) = ingestion_queue.purge_foreign_jobs().await {
            warn!(error = %format!("{e:#}"), "Failed to purge ingestion jobs outside active workspace on startup");
        }
        let ingestion_worker_handles = ingestion_queue.start();
        let ingestion_queue_shutdown = ingestion_queue.clone();

        let app_state = AppState {
            pool,
            gemini_provider: provider,
            document_service,
            ingestion_queue,
            rag_service,
            chat_service,
            runtime: runtime_state,
            jobs: api::jobs::JobStore::new(),
            embedding_model_name: config.embedding_model,
            parser_version: config.parser_version,
            backup_max_operations: config.backup_max_operations,
            shell_timeout: config.shell_timeout,
        };

        let router = api::build_router(app_state);
        let addr: SocketAddr = format!("{}:{}", config.api_host, config.api_port).parse()?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        info!(%addr, "Folio RAG API server listening");

        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
                info!("Shutting down Folio RAG API server gracefully");
            })
            .await?;

        // Stop queue workers; in-flight jobs are cancelled and released back
        // to `queued` without consuming an attempt.
        ingestion_queue_shutdown.shutdown();
        for mut handle in ingestion_worker_handles {
            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
            }
        }

        return Ok(());
    }

    // 8. CLI mode: synchronously scan, ingest/update, and reconcile files deleted while offline
    println!(
        "\nScanning {:?} for supported documents (PDF, DOCX, TXT, MD, PPTX, HTML, XLSX, CSV)...",
        active_dir
    );
    let (ingested, updated, moved, skipped, removed_stale, failed) =
        scan_and_reconcile(&active_dir, &document_service).await;

    println!(
        "Scan complete: {} new, {} updated, {} moved, {} unchanged, {} removed (stale), {} failed.",
        ingested, updated, moved, skipped, removed_stale, failed
    );

    println!("\nPersonal AI Knowledge Assistant is ready!");
    println!("Commands: '/undo' reverts last file action, '/backups' lists snapshots, '/clear' resets chat history, 'exit' (or Ctrl+C) quits.");

    // 9. Multi-turn chat loop with graceful Ctrl+C shutdown
    let mut history = ConversationHistory::new(config.max_history_turns);
    let mut stdin_lines = BufReader::new(tokio::io::stdin()).lines();

    loop {
        print!("\nYou > ");
        io::stdout().flush()?;

        let line = tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\nShutting down gracefully...");
                break;
            }
            res = stdin_lines.next_line() => {
                match res? {
                    Some(l) => l,
                    None => break,
                }
            }
        };

        let question = line.trim();
        if question.is_empty() {
            continue;
        }
        if question.eq_ignore_ascii_case("exit") || question.eq_ignore_ascii_case("quit") {
            println!("Goodbye!");
            break;
        }
        if question.eq_ignore_ascii_case("/clear") {
            history.clear();
            println!("Conversation history cleared.");
            continue;
        }
        if question.eq_ignore_ascii_case("/backups") {
            match backups.list_backups() {
                Ok(list) if list.is_empty() => println!("No backups recorded yet."),
                Ok(list) => {
                    println!("Recent backup operations ({}):", list.len());
                    for m in list.iter().take(15) {
                        println!("  {} | {} | {}", m.operation_id, m.tool, m.summary);
                    }
                }
                Err(e) => println!("Error listing backups: {}", e),
            }
            continue;
        }
        if question.eq_ignore_ascii_case("/undo") {
            match action_service.undo_last().await {
                Ok(Some(res)) => {
                    println!(
                        "Reverted '{}' ({}): restored {} file(s), removed {} created file(s).",
                        res.summary,
                        res.operation_id,
                        res.restored_paths.len(),
                        res.removed_created_paths.len()
                    );
                }
                Ok(None) => println!("Nothing to undo."),
                Err(e) => println!("Error during undo: {}", e),
            }
            continue;
        }

        match chat_service.answer(question, &mut history, None, None).await {
            Ok(resp) => {
                println!("\nAssistant > {}\n", resp.answer);

                if let Some(q) = resp.effective_query.as_deref() {
                    if q != question {
                        println!("  (Searched as: \"{}\")", q);
                    }
                }

                if !resp.sources.is_empty() {
                    println!("Sources:");
                    for (i, src) in resp.sources.iter().enumerate() {
                        let location = src.section_label.as_deref().unwrap_or("");
                        let heading = src.heading.as_deref().unwrap_or("");
                        let mut detail = Vec::new();
                        if !location.is_empty() {
                            detail.push(location);
                        }
                        if !heading.is_empty() {
                            detail.push(heading);
                        }
                        let detail_str = if detail.is_empty() {
                            String::new()
                        } else {
                            format!(" — {}", detail.join(" | "))
                        };
                        let score_str = src
                            .vector_distance
                            .map(|d| format!(" (sim {:.2})", 1.0 - d))
                            .unwrap_or_default();
                        println!(
                            "  [{}] {}{}{}",
                            i + 1,
                            src.file_name,
                            detail_str,
                            score_str
                        );
                    }
                }
            }
            Err(e) => {
                warn!(error = %e, "Failed to generate answer");
                println!("\nError: {}", e);
            }
        }
    }

    Ok(())
}
