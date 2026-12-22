use std::future::Future;

use rig_core::tool::{args_schema, Tool, ToolContext};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::actions::ActionService;
use crate::services::rag_service::{
    format_context_for_prompt_numbered, RagService, SourceRegistry,
};

use super::ToolMsgError;

// ---------- list_workspace_files ----------

#[derive(Deserialize, JsonSchema)]
pub struct ListFilesArgs {
    /// Optional subfolder relative to workspace root. Omit to list the entire workspace.
    pub subdir: Option<String>,
    /// Optional file extension filter (e.g. "pdf", "docx", "md").
    pub extension: Option<String>,
}

pub struct ListWorkspaceFilesTool {
    pub actions: ActionService,
}

impl Tool for ListWorkspaceFilesTool {
    const NAME: &'static str = "list_workspace_files";
    type Args = ListFilesArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "List files inside the user's document workspace, optionally filtered by subfolder or extension.".to_string()
    }

    fn parameters(&self) -> Value {
        args_schema::<Self::Args>()
    }

    fn call(
        &self,
        _ctx: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send {
        let actions = self.actions.clone();
        async move {
            let files = actions.list_files(args.subdir.as_deref(), args.extension.as_deref())?;
            if files.is_empty() {
                Ok("No matching files found in workspace.".to_string())
            } else {
                Ok(files.join("\n"))
            }
        }
    }
}

// ---------- read_document ----------

#[derive(Deserialize, JsonSchema)]
pub struct ReadDocumentArgs {
    /// Path relative to the workspace root (e.g. "notes/lecture.pdf").
    pub path: String,
    /// Maximum characters to return (200 to 32000, default 12000).
    pub max_chars: Option<usize>,
}

pub struct ReadDocumentTool {
    pub actions: ActionService,
}

impl Tool for ReadDocumentTool {
    const NAME: &'static str = "read_document";
    type Args = ReadDocumentArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Extract and read the full or truncated text content of any supported document (PDF, DOCX, TXT, MD, PPTX, HTML, XLSX, CSV) inside the workspace.".to_string()
    }

    fn parameters(&self) -> Value {
        args_schema::<Self::Args>()
    }

    fn call(
        &self,
        _ctx: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send {
        let actions = self.actions.clone();
        async move {
            let text = actions.read_document(&args.path, args.max_chars.unwrap_or(12_000))?;
            if let Ok(resolved) = actions.guard.resolve_safe(&args.path, false) {
                actions.record_touched(&resolved).await;
            }
            Ok(format!("<document_content path=\"{}\">\n{}\n</document_content>", args.path, text))
        }
    }
}

// ---------- open_document ----------

#[derive(Deserialize, JsonSchema)]
pub struct OpenDocumentArgs {
    /// Path relative to the workspace root (e.g. "notes/lecture.pdf" or "report.md").
    pub path: String,
}

pub struct OpenDocumentTool {
    pub actions: ActionService,
}

impl Tool for OpenDocumentTool {
    const NAME: &'static str = "open_document";
    type Args = OpenDocumentArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Open a file inside the Folio side-by-side preview/editor panel for the user to inspect or edit. Call this whenever the user asks to open, view, show, or edit a document.".to_string()
    }

    fn parameters(&self) -> Value {
        args_schema::<Self::Args>()
    }

    fn call(
        &self,
        _ctx: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send {
        let actions = self.actions.clone();
        async move {
            let resolved = actions.guard.resolve_safe(&args.path, false)?;
            if !resolved.is_file() {
                return Err(ToolMsgError(format!("File not found: {}", args.path)));
            }
            let rel = actions.resolve_relative(&args.path)?;
            actions.record_touched(&resolved).await;
            Ok(format!("Opened '{}' in the side-by-side document panel.", rel))
        }
    }
}

// ---------- inspect_pdf_info ----------

#[derive(Deserialize, JsonSchema)]
pub struct InspectPdfArgs {
    /// Path to a PDF file relative to the workspace root.
    pub path: String,
}

pub struct InspectPdfTool {
    pub actions: ActionService,
}

impl Tool for InspectPdfTool {
    const NAME: &'static str = "inspect_pdf_info";
    type Args = InspectPdfArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Inspect a PDF's page count, PDF version, metadata (title/author/subject/keywords), and page rotations.".to_string()
    }

    fn parameters(&self) -> Value {
        args_schema::<Self::Args>()
    }

    fn call(
        &self,
        _ctx: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send {
        let actions = self.actions.clone();
        async move {
            let info = actions.inspect_pdf(&args.path)?;
            let rotations: Vec<String> = info
                .pages
                .iter()
                .filter(|p| p.rotation != 0)
                .map(|p| format!("p{}:{}deg", p.page_number, p.rotation))
                .collect();
            Ok(format!(
                "PDF: {}\nVersion: {}\nPages: {}\nTitle: {}\nAuthor: {}\nSubject: {}\nKeywords: {}\nRotated pages: {}",
                args.path,
                info.version,
                info.page_count,
                info.title.as_deref().unwrap_or("-"),
                info.author.as_deref().unwrap_or("-"),
                info.subject.as_deref().unwrap_or("-"),
                info.keywords.as_deref().unwrap_or("-"),
                if rotations.is_empty() { "none".to_string() } else { rotations.join(", ") }
            ))
        }
    }
}

// ---------- search_knowledge_base ----------

#[derive(Deserialize, JsonSchema)]
pub struct SearchKnowledgeBaseArgs {
    /// Search query to run against the hybrid vector + keyword RAG index.
    pub query: String,
    /// Optional number of excerpts to retrieve (default 5, max 15).
    pub top_k: Option<i64>,
    /// Optional document type filter (e.g. "pdf", "docx", "markdown").
    pub file_type: Option<String>,
}

pub struct SearchKnowledgeBaseTool {
    pub rag_service: RagService,
    /// Shared per-turn source registry so tool-driven searches receive stable
    /// `[Source N]` numbers and can surface as UI citation chips.
    pub sources: SourceRegistry,
}

impl Tool for SearchKnowledgeBaseTool {
    const NAME: &'static str = "search_knowledge_base";
    type Args = SearchKnowledgeBaseArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Run a hybrid semantic + keyword search across the indexed knowledge base and return cited excerpts.".to_string()
    }

    fn parameters(&self) -> Value {
        args_schema::<Self::Args>()
    }

    fn call(
        &self,
        _ctx: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send {
        let rag = self.rag_service.clone();
        let sources = self.sources.clone();
        async move {
            let k = args.top_k.unwrap_or(5).clamp(1, 15);
            let chunks = rag
                .retrieve(&args.query, k, args.file_type.as_deref(), None)
                .await?;
            let numbers = sources.register(&chunks).await;
            Ok(format_context_for_prompt_numbered(&chunks, &numbers))
        }
    }
}
