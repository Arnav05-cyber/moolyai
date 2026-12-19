mod actions;
mod cache;
mod config;
mod db;
mod eval;
mod extractors;
mod models;
mod processing;
mod repository;
mod services;
mod tools;
mod watcher;

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rig_core::providers::gemini::Gemini;
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{info, warn};

use actions::backup::BackupManager;
use actions::confirm::CliConfirmationHandler;
use actions::guard::WorkspaceGuard;
use actions::ActionService;
use cache::RagCache;
use config::AppConfig;
use extractors::SupportedFormat;
use processing::embedder::Embedder;
use services::chat_service::{ChatService, ConversationHistory};
use services::document_service::{DocumentService, IngestOutcome, PathLocks};
use services::rag_service::RagService;

fn collect_supported_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");

        // Never descend into hidden folders or `.assistant_backups/`.
        if name.starts_with('.') {
            continue;
        }

        if path.is_dir() {
            collect_supported_files(&path, out)?;
        } else if path.is_file() && SupportedFormat::is_supported_path(&path) {
            out.push(path);
        }
    }
    Ok(())
}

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
    let completion_model = provider.completion(&config.completion_model).erase();

    // 5. Build shared application services (ready for future Axum AppState reuse)
    let cache = Arc::new(RagCache::new(
        config.query_cache_capacity,
        config.query_cache_ttl,
        config.retrieval_cache_capacity,
        config.retrieval_cache_ttl,
    ));
    let path_locks = Arc::new(PathLocks::default());

    let document_service = DocumentService::new(
        pool.clone(),
        embedding_model.clone(),
        &config,
        cache.clone(),
        path_locks,
    );
    let rag_service = RagService::new(pool.clone(), embedding_model, &config, cache);

    // 5b. Set up sandboxed workspace action service (preview -> confirm -> backup -> re-index)
    let guard = Arc::new(WorkspaceGuard::new(&config.assistant_dir)?);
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
        config.retrieval_top_k,
    );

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

    // 6. Set up workspace directory
    fs::create_dir_all(&config.assistant_dir)?;

    // 7. Start recursive filesystem watcher (serialized via shared PathLocks)
    watcher::start_watcher(&config.assistant_dir, document_service.clone())?;
    info!(dir = ?config.assistant_dir, "Recursive filesystem watcher started");

    // 8. Recursively scan, ingest/update, and reconcile files deleted while offline
    println!("\nScanning {:?} for supported documents (PDF, DOCX, TXT, MD, PPTX, HTML, XLSX, CSV)...", config.assistant_dir);

    let mut files = Vec::new();
    collect_supported_files(&config.assistant_dir, &mut files)?;
    files.sort();

    let mut ingested = 0usize;
    let mut updated = 0usize;
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for path in &files {
        match document_service.ingest_document(path).await {
            Ok(IngestOutcome::Ingested) => ingested += 1,
            Ok(IngestOutcome::Updated) => updated += 1,
            Ok(IngestOutcome::Moved) => moved += 1,
            Ok(IngestOutcome::Skipped) => skipped += 1,
            Err(e) => {
                failed += 1;
                warn!(path = ?path, error = %e, "Failed to ingest document during startup scan");
            }
        }
    }

    let removed_stale = document_service
        .reconcile_missing_files(&config.assistant_dir, &files)
        .await?;

    println!(
        "Scan complete: {} new, {} updated, {} moved, {} unchanged, {} removed (stale), {} failed ({} total).",
        ingested,
        updated,
        moved,
        skipped,
        removed_stale,
        failed,
        files.len()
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
