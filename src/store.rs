use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rig_core::vector_store::in_memory_store::{InMemoryVectorStore, InMemoryVectorIndex};

use crate::pdf::{DocEmbeddings, Embedder};

pub struct KnowledgeBase {
    docs_by_file: HashMap<PathBuf, DocEmbeddings>,
    store: InMemoryVectorStore<String>,
}

impl KnowledgeBase {
    pub fn new(docs_by_file: HashMap<PathBuf, DocEmbeddings>) -> Self {
        let store = Self::build_store(&docs_by_file);
        Self {
            docs_by_file,
            store,
        }
    }

    fn build_store(docs_by_file: &HashMap<PathBuf, DocEmbeddings>) -> InMemoryVectorStore<String> {
        let all_docs: DocEmbeddings = docs_by_file
            .values()
            .flat_map(|docs| docs.iter().cloned())
            .collect();
        InMemoryVectorStore::from_documents(all_docs)
    }

    pub fn upsert(&mut self, path: PathBuf, embeddings: DocEmbeddings) {
        self.docs_by_file.insert(path, embeddings);
        self.store = Self::build_store(&self.docs_by_file);
    }

    pub fn remove(&mut self, path: &Path) -> bool {
        if self.docs_by_file.remove(path).is_some() {
            self.store = Self::build_store(&self.docs_by_file);
            true
        } else {
            false
        }
    }

    pub fn index(&self, embedding_model: Embedder) -> InMemoryVectorIndex<String> {
        self.store.clone().index(embedding_model)
    }
}
