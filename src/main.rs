mod pdf;
mod store;
mod watcher;


use std::env;
use std::fs;
use std::io;
use std::sync::Arc;

use rig_agent::prelude::*;
use rig_core::providers::gemini::{self, Gemini};

use tokio::sync::RwLock;

use pdf::{load_initial_pdfs, Embedder};
use store::KnowledgeBase;
use sqlx::postgres::{PgPoolOptions};
use watcher::start_watcher;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();

    let database_url = env::var("DATABASE_URL").expect("Database url not in env");

    

    let connection_pool = PgPoolOptions::new()
                            .max_connections(5)
                            .connect(&database_url)
                            .await;

    let pool = match connection_pool {
        Ok(pool) => {   
            println!("Connection successful to postgree");
            pool
        }
        Err(_e) => {
            println!("Error in connecting");
            std::process::exit(1);
        }
    };


    env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY not found in .env");

    let provider = Gemini::from_env()?;

    let directory = "C:/assistant";
    fs::create_dir_all(directory)?;

    let embedding_model: Embedder = provider.embedding(gemini::EMBEDDING_001, None).erase();
    let initial_docs = load_initial_pdfs(directory, &embedding_model).await?;

    let knowledge_base = Arc::new(RwLock::new(KnowledgeBase::new(initial_docs)));

    start_watcher(directory, Arc::clone(&knowledge_base), embedding_model.clone())?;
    println!("Watching {} for changes...", directory);

    let model = provider.completion(gemini::completion::GEMINI_3_FLASH_PREVIEW);

    loop {
        println!("Ask question!");

        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .expect("Failed to read line");

        let index = knowledge_base
            .read()
            .await
            .index(embedding_model.clone());

        let agent = AgentBuilder::new(model.clone())
            .preamble(
                "You are a helpful study assistant.
                 Answer questions using the provided lecture notes.
                 Use retrieved context to answer accurately.
                 Do not invent information.
                 If the answer is not available in the notes,
                 clearly state that.",
            )
            .dynamic_context(3, index)
            .build();

        let response = agent.prompt(input).await?;

        println!("\n========== GEMINI ANSWER ==========\n");
        println!("{}", response.output());
    }
}
