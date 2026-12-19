mod db;
mod extractors;
mod models;
mod processing;
mod repository;
mod services;
mod watcher;

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rig_agent::prelude::*;
use rig_core::providers::gemini::{self, Gemini};

use extractors::SupportedFormat;
use processing::embedder::Embedder;
use services::document_service::ingest_document;
use services::rag_service::retrieve_relevant_chunks;

fn collect_supported_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_dir() {
            collect_supported_files(&path, out)?;
        } else if path.is_file() && SupportedFormat::is_supported_path(&path) {
            out.push(path);
        }
    }
    Ok(())
}

fn should_use_rag(question: &str) -> bool {
    let question = question
        .trim()
        .to_lowercase()
        .trim_end_matches(['!', '.', '?', ','])
        .to_string();

    let conversational_messages = [
        "hi",
        "hello",
        "hey",
        "hii",
        "good morning",
        "good afternoon",
        "good evening",
        "how are you",
        "how are you doing",
        "thanks",
        "thank you",
        "thank you so much",
        "bye",
        "goodbye",
        "see you",
    ];

    !conversational_messages.contains(&question.as_str())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    dotenvy::dotenv().ok();

    // 1. Connect to PostgreSQL
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL not found in .env");

    let pool = db::connections::connect_to_database(&database_url).await?;

    println!("Connected to PostgreSQL!");

    // 2. Run database migrations
    sqlx::migrate!("./migrations").run(&pool).await?;

    println!("Migrations completed!");

    // 3. Initialize Gemini
    env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY not found in .env");

    let provider = Gemini::from_env()?;

    let embedding_model: Embedder = provider
        .embedding(gemini::EMBEDDING_001, Some(1536))
        .erase();
    let model = provider.completion(gemini::completion::GEMINI_3_FLASH_PREVIEW);

    // 4. Set up document directory
    let directory = "C:/assistant";

    fs::create_dir_all(directory)?;

    // 5. Start recursive filesystem watcher
    watcher::start_watcher(directory, pool.clone(), embedding_model.clone())?;

    println!("Recursive filesystem watcher started!");

    // 6. Recursively scan and ingest existing supported documents
    println!("\nScanning for supported documents (PDF, DOCX, TXT, MD, PPTX, HTML, XLSX, CSV)...");

    let mut files = Vec::new();
    collect_supported_files(Path::new(directory), &mut files)?;
    files.sort();

    let mut ingested_count = 0usize;
    let mut skipped_count = 0usize;
    let mut failed_count = 0usize;

    for path in &files {
        match ingest_document(&pool, path, &embedding_model).await {
            Ok(true) => ingested_count += 1,
            Ok(false) => skipped_count += 1,
            Err(e) => {
                failed_count += 1;
                eprintln!("Warning: Failed to ingest {:?}: {}", path, e);
            }
        }
    }

    println!(
        "\nDocument scan completed: {} ingested/updated, {} unchanged, {} failed ({} total).",
        ingested_count,
        skipped_count,
        failed_count,
        files.len()
    );

    println!("\nDesktop RAG Assistant is ready!");
    println!("You can add, modify, rename, or delete supported documents anywhere inside C:/assistant.");
    println!("Type 'exit' to quit.");

    // 7. Chat loop
    loop {
        println!("\n==================================");
        println!("Ask your question:");

        let mut input = String::new();

        io::stdin().read_line(&mut input)?;

        let question = input.trim();

        if question.eq_ignore_ascii_case("exit") {
            break;
        }

        if question.is_empty() {
            continue;
        }

        // 8. Retrieve document context only when needed
        let context = if should_use_rag(question) {
            let chunks = retrieve_relevant_chunks(&pool, &embedding_model, question, 5).await?;

            println!("\nRetrieved {} relevant chunks.", chunks.len());

            if chunks.is_empty() {
                "No relevant information was retrieved from the user's documents.".to_string()
            } else {
                chunks
                    .iter()
                    .enumerate()
                    .map(|(index, chunk)| {
                        let meta = match (&chunk.section_label, &chunk.heading) {
                            (Some(s), Some(h)) => format!(" ({} | {})", s, h),
                            (Some(s), None) => format!(" ({})", s),
                            (None, Some(h)) => format!(" ({})", h),
                            (None, None) => String::new(),
                        };
                        format!(
                            "Document Chunk {}{}:\n{}",
                            index + 1,
                            meta,
                            chunk.content
                        )
                    })
                    .collect::<Vec<String>>()
                    .join("\n\n")
            }
        } else {
            println!("\nConversational message detected. Skipping RAG retrieval.");

            "No document retrieval was performed for this conversational message.".to_string()
        };

        // 9. Build the assistant
        let agent = AgentBuilder::new(model.clone())
            .preamble(
                r#"
You are a general-purpose personal desktop AI assistant.

You can help the user with a wide range of tasks, including:
- Answering questions and explaining concepts.
- Reasoning, problem-solving, and brainstorming.
- Writing, summarizing, and analyzing information.
- Helping with programming and technical topics.
- Finding and synthesizing information from the user's personal documents.
- Connecting information across multiple documents.

You have access to a retrieval-augmented generation (RAG) system.
The application may provide retrieved excerpts from the user's documents
as context alongside each question.

Follow these rules:

1. When the retrieved context contains information relevant to the
   user's question, prioritize it as the source of truth about the
   user's documents.

2. Do not invent facts, quotations, or information supposedly found
   in the user's documents.

3. If the retrieved context does not contain the answer, clearly
   distinguish between information from general knowledge and
   information found in the user's documents.

4. You may use your general knowledge to answer questions even when
   no relevant document context is available.

5. If the user specifically asks what their documents say, and the
   retrieved context does not contain the answer, explain that you
   could not find the information in the available document context.

6. When multiple retrieved excerpts are relevant, synthesize them
   into a coherent answer rather than treating each excerpt separately.

7. Be conversational, clear, accurate, and helpful. Adapt the level
   of detail to the user's question.

8. Never claim to have accessed files, applications, or information
   that was not actually provided to you.

You are a general-purpose desktop assistant with access to the
user's document knowledge base.
"#,
            )
            .build();

        // 10. Construct prompt
        let prompt = format!(
            r#"
Retrieved document context:

{}

User's question:

{}
"#,
            context, question
        );

        // 11. Generate response
        let response = agent.prompt(prompt).await?;

        println!("\n========== ASSISTANT ==========\n");
        println!("{}", response.output());
    }

    Ok(())
}
