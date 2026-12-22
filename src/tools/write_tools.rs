use std::future::Future;

use rig_core::tool::{args_schema, Tool, ToolContext};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::actions::{pdf_ops, ActionService};

use super::ToolMsgError;

// ---------- write_text_file ----------

#[derive(Deserialize, JsonSchema)]
pub struct WriteTextFileArgs {
    /// Target file path relative to workspace root.
    pub path: String,
    /// Full UTF-8 content to write.
    pub content: String,
}

pub struct WriteTextFileTool {
    pub actions: ActionService,
}

impl Tool for WriteTextFileTool {
    const NAME: &'static str = "write_text_file";
    type Args = WriteTextFileArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Create or overwrite a plain text, Markdown, HTML, code, or CSV file inside the workspace (shows a diff and asks user confirmation).".to_string()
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
        async move { Ok(actions.write_text_file(&args.path, &args.content).await?) }
    }
}

// ---------- patch_text_file ----------

#[derive(Deserialize, JsonSchema)]
pub struct PatchTextFileArgs {
    /// Target file path relative to workspace root.
    pub path: String,
    /// Exact literal text to find.
    pub find: String,
    /// Replacement text.
    pub replace: String,
    /// Replace every occurrence when true (default false: first occurrence only).
    pub replace_all: Option<bool>,
}

pub struct PatchTextFileTool {
    pub actions: ActionService,
}

impl Tool for PatchTextFileTool {
    const NAME: &'static str = "patch_text_file";
    type Args = PatchTextFileArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Perform a targeted search-and-replace edit in a text/Markdown/HTML/CSV file with a unified diff preview and user confirmation.".to_string()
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
            Ok(actions
                .replace_in_file(
                    &args.path,
                    &args.find,
                    &args.replace,
                    args.replace_all.unwrap_or(false),
                )
                .await?)
        }
    }
}

// ---------- create_document ----------

#[derive(Deserialize, JsonSchema)]
pub struct CreateDocumentArgs {
    /// Destination path ending in .pdf, .docx, .html, .md, or .txt.
    pub path: String,
    /// Document title.
    pub title: String,
    /// Formatted document body written in Markdown (headings, bullets, paragraphs, code blocks, tables).
    pub markdown_content: String,
}

pub struct CreateDocumentTool {
    pub actions: ActionService,
}

impl Tool for CreateDocumentTool {
    const NAME: &'static str = "create_document";
    type Args = CreateDocumentArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Generate a formatted PDF, DOCX, HTML, Markdown, or TXT deliverable (e.g., reports, summaries, study guides) from Markdown content.".to_string()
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
            Ok(actions
                .create_document(&args.path, &args.title, &args.markdown_content)
                .await?)
        }
    }
}

// ---------- create_spreadsheet ----------

#[derive(Deserialize, JsonSchema)]
pub struct CreateSpreadsheetArgs {
    /// Destination path ending in .xlsx or .csv.
    pub path: String,
    /// Worksheet name (for .xlsx).
    pub sheet_name: Option<String>,
    /// Column header names.
    pub headers: Vec<String>,
    /// Data rows matching header order.
    pub rows: Vec<Vec<String>>,
}

pub struct CreateSpreadsheetTool {
    pub actions: ActionService,
}

impl Tool for CreateSpreadsheetTool {
    const NAME: &'static str = "create_spreadsheet";
    type Args = CreateSpreadsheetArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Create a formatted .xlsx Excel workbook or .csv spreadsheet from structured headers and rows.".to_string()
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
            Ok(actions
                .create_spreadsheet(
                    &args.path,
                    args.sheet_name.as_deref().unwrap_or("Sheet1"),
                    args.headers,
                    args.rows,
                )
                .await?)
        }
    }
}

// ---------- convert_document ----------

#[derive(Deserialize, JsonSchema)]
pub struct ConvertDocumentArgs {
    /// Source file path relative to workspace root.
    pub source_path: String,
    /// Target file path with desired output extension (.md, .txt, .html, .pdf, .docx, .csv, .xlsx).
    pub target_path: String,
}

pub struct ConvertDocumentTool {
    pub actions: ActionService,
}

impl Tool for ConvertDocumentTool {
    const NAME: &'static str = "convert_document";
    type Args = ConvertDocumentArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Convert a workspace document between supported formats (e.g., MD->PDF/DOCX/HTML, CSV<->XLSX, DOCX->MD/PDF).".to_string()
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
        async move { Ok(actions.convert_file(&args.source_path, &args.target_path).await?) }
    }
}

// ---------- edit_pdf ----------

#[derive(Deserialize, JsonSchema)]
pub struct EditPdfArgs {
    /// Operation: "merge", "extract_pages", "delete_pages", "rotate_pages", "edit_metadata", "watermark", or "annotate".
    pub operation: String,
    /// Source PDF path(s). Pass 2+ paths for "merge", or 1 path for all other operations.
    pub sources: Vec<String>,
    /// Output PDF path relative to workspace root (may match source for in-place backed-up edit).
    pub output_path: String,
    /// 1-based page specification like "1-3,5" or "all" (for extract_pages, delete_pages, rotate_pages, watermark).
    pub pages: Option<String>,
    /// Rotation angle: 90, 180, 270, or -90 (for rotate_pages).
    pub degrees: Option<i64>,
    /// Watermark text or annotation note text.
    pub text: Option<String>,
    /// 1-based target page number (for annotate).
    pub page_number: Option<u32>,
    /// Annotation X coordinate in PDF points (default 72).
    pub x: Option<f32>,
    /// Annotation Y coordinate in PDF points (default 720).
    pub y: Option<f32>,
    /// Metadata fields (for edit_metadata).
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
}

pub struct EditPdfTool {
    pub actions: ActionService,
}

impl Tool for EditPdfTool {
    const NAME: &'static str = "edit_pdf";
    type Args = EditPdfArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Edit PDFs inside the workspace: merge PDFs, extract/reorder pages, delete pages, rotate pages, edit metadata, add diagonal text watermark, or add sticky-note annotation. Always previews and asks user confirmation before modifying files.".to_string()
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
            if args.sources.is_empty() {
                return Err(ToolMsgError("At least one source PDF path is required".to_string()));
            }
            let out = actions.guard.resolve_safe(&args.output_path, false)?;
            let mut resolved_sources = Vec::with_capacity(args.sources.len());
            for s in &args.sources {
                resolved_sources.push(actions.guard.resolve_safe(s, false)?);
            }
            let op = args.operation.trim().to_ascii_lowercase();
            let overwrite = out.is_file();

            match op.as_str() {
                "merge" => {
                    let preview = format!(
                        "Merge {} PDF(s) in order:\n{}\nInto: {}",
                        args.sources.len(),
                        args.sources.join("\n"),
                        args.output_path
                    );
                    let targets = [resolved_sources.clone(), vec![out.clone()]].concat();
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:merge",
                            format!("Merge {} PDFs into '{}'", args.sources.len(), args.output_path),
                            targets,
                            out,
                            preview,
                            overwrite,
                            move |dest| {
                                let refs: Vec<&std::path::Path> =
                                    resolved_sources.iter().map(|p| p.as_path()).collect();
                                let pages = pdf_ops::merge_pdfs(&refs, dest)?;
                                Ok(format!("Merged PDF ({} total pages)", pages))
                            },
                        )
                        .await?)
                }
                "extract_pages" => {
                    let src = resolved_sources[0].clone();
                    let spec = args.pages.unwrap_or_else(|| "all".to_string());
                    let preview = format!("Extract pages [{}] from '{}' -> '{}'", spec, args.sources[0], args.output_path);
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:extract_pages",
                            format!("Extract pages [{}] from '{}'", spec, args.sources[0]),
                            vec![src.clone(), out.clone()],
                            out,
                            preview,
                            overwrite,
                            move |dest| {
                                let count = pdf_ops::extract_pages(&src, &spec, dest)?;
                                Ok(format!("Extracted {} page(s)", count))
                            },
                        )
                        .await?)
                }
                "delete_pages" => {
                    let src = resolved_sources[0].clone();
                    let spec = args
                        .pages
                        .ok_or_else(|| ToolMsgError("'pages' is required for delete_pages".to_string()))?;
                    let preview = format!("Delete pages [{}] from '{}' -> '{}'", spec, args.sources[0], args.output_path);
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:delete_pages",
                            format!("Delete pages [{}] from '{}'", spec, args.sources[0]),
                            vec![src.clone(), out.clone()],
                            out,
                            preview,
                            true,
                            move |dest| {
                                let remaining = pdf_ops::delete_pages(&src, &spec, dest)?;
                                Ok(format!("Deleted pages ({} remaining)", remaining))
                            },
                        )
                        .await?)
                }
                "rotate_pages" => {
                    let src = resolved_sources[0].clone();
                    let spec = args.pages.unwrap_or_else(|| "all".to_string());
                    let deg = args.degrees.unwrap_or(90);
                    let preview = format!("Rotate pages [{}] by {} deg in '{}' -> '{}'", spec, deg, args.sources[0], args.output_path);
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:rotate_pages",
                            format!("Rotate pages [{}] by {} deg", spec, deg),
                            vec![src.clone(), out.clone()],
                            out,
                            preview,
                            overwrite,
                            move |dest| {
                                let count = pdf_ops::rotate_pages(&src, &spec, deg, dest)?;
                                Ok(format!("Rotated {} page(s) by {} deg", count, deg))
                            },
                        )
                        .await?)
                }
                "edit_metadata" => {
                    let src = resolved_sources[0].clone();
                    let preview = format!(
                        "Update metadata on '{}' -> '{}'\n  Title: {:?}\n  Author: {:?}\n  Subject: {:?}\n  Keywords: {:?}",
                        args.sources[0], args.output_path, args.title, args.author, args.subject, args.keywords
                    );
                    let title = args.title;
                    let author = args.author;
                    let subject = args.subject;
                    let keywords = args.keywords;
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:edit_metadata",
                            format!("Edit PDF metadata on '{}'", args.sources[0]),
                            vec![src.clone(), out.clone()],
                            out,
                            preview,
                            overwrite,
                            move |dest| {
                                pdf_ops::edit_metadata(
                                    &src,
                                    title.as_deref(),
                                    author.as_deref(),
                                    subject.as_deref(),
                                    keywords.as_deref(),
                                    dest,
                                )?;
                                Ok("Updated PDF metadata".to_string())
                            },
                        )
                        .await?)
                }
                "watermark" => {
                    let src = resolved_sources[0].clone();
                    let text = args
                        .text
                        .ok_or_else(|| ToolMsgError("'text' is required for watermark".to_string()))?;
                    let spec = args.pages.unwrap_or_else(|| "all".to_string());
                    let preview = format!("Add watermark \"{}\" on pages [{}] of '{}' -> '{}'", text, spec, args.sources[0], args.output_path);
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:watermark",
                            format!("Watermark '{}' with \"{}\"", args.sources[0], text),
                            vec![src.clone(), out.clone()],
                            out,
                            preview,
                            overwrite,
                            move |dest| {
                                let count = pdf_ops::add_watermark(&src, &text, &spec, dest)?;
                                Ok(format!("Watermarked {} page(s)", count))
                            },
                        )
                        .await?)
                }
                "annotate" => {
                    let src = resolved_sources[0].clone();
                    let page_num = args.page_number.unwrap_or(1);
                    let note = args
                        .text
                        .ok_or_else(|| ToolMsgError("'text' is required for annotate".to_string()))?;
                    let x = args.x.unwrap_or(72.0);
                    let y = args.y.unwrap_or(720.0);
                    let preview = format!("Add sticky note on page {} ({}, {}) of '{}' -> '{}':\n\"{}\"", page_num, x, y, args.sources[0], args.output_path, note);
                    Ok(actions
                        .execute_pdf_op(
                            "edit_pdf:annotate",
                            format!("Annotate page {} of '{}'", page_num, args.sources[0]),
                            vec![src.clone(), out.clone()],
                            out,
                            preview,
                            overwrite,
                            move |dest| {
                                pdf_ops::add_annotation(&src, page_num, &note, x, y, dest)?;
                                Ok(format!("Added annotation to page {}", page_num))
                            },
                        )
                        .await?)
                }
                other => Err(ToolMsgError(format!(
                    "Unknown PDF operation '{}'. Supported: merge, extract_pages, delete_pages, rotate_pages, edit_metadata, watermark, annotate",
                    other
                ))),
            }
        }
    }
}

// ---------- File organization tools ----------

#[derive(Deserialize, JsonSchema)]
pub struct PathPairArgs {
    /// Source path relative to workspace root.
    pub source_path: String,
    /// Destination path relative to workspace root.
    pub destination_path: String,
}

pub struct MoveFileTool {
    pub actions: ActionService,
}

impl Tool for MoveFileTool {
    const NAME: &'static str = "move_or_rename_file";
    type Args = PathPairArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Move or rename a file inside the workspace (preserves RAG embeddings via hash reuse and backs up originals).".to_string()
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
        async move { Ok(actions.move_or_rename(&args.source_path, &args.destination_path).await?) }
    }
}

pub struct CopyFileTool {
    pub actions: ActionService,
}

impl Tool for CopyFileTool {
    const NAME: &'static str = "copy_file";
    type Args = PathPairArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Copy a file inside the workspace (asks confirmation and creates a backup if overwriting).".to_string()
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
        async move { Ok(actions.copy_file(&args.source_path, &args.destination_path).await?) }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct SinglePathArgs {
    /// Target path relative to workspace root.
    pub path: String,
}

pub struct CreateDirectoryTool {
    pub actions: ActionService,
}

impl Tool for CreateDirectoryTool {
    const NAME: &'static str = "create_directory";
    type Args = SinglePathArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Create a folder (including nested subfolders) inside the workspace.".to_string()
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
        async move { Ok(actions.create_directory(&args.path).await?) }
    }
}

pub struct DeleteFileTool {
    pub actions: ActionService,
}

impl Tool for DeleteFileTool {
    const NAME: &'static str = "delete_file";
    type Args = SinglePathArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Delete a file inside the workspace after confirmation (saves a recoverable backup snapshot for /undo).".to_string()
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
        async move { Ok(actions.delete_file(&args.path).await?) }
    }
}

// ---------- run_command ----------

#[derive(Deserialize, JsonSchema)]
pub struct RunCommandArgs {
    /// Executable path/name (e.g. "python", "git") OR full shell command string when use_shell is true.
    pub command: String,
    /// Arguments passed directly to the executable (used when use_shell is false).
    pub args: Option<Vec<String>>,
    /// Set true only when shell syntax (pipes, redirects, wildcards) is required.
    pub use_shell: Option<bool>,
    /// Optional working subdirectory relative to workspace root.
    pub cwd: Option<String>,
}

pub struct RunCommandTool {
    pub actions: ActionService,
}

impl Tool for RunCommandTool {
    const NAME: &'static str = "run_command";
    type Args = RunCommandArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Run a command inside the workspace with sensitive env vars stripped, timeout enforcement, and mandatory user confirmation. Prefer direct executable + args over use_shell=true.".to_string()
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
            let output = actions
                .run_command(
                    &args.command,
                    &args.args.unwrap_or_default(),
                    args.use_shell.unwrap_or(false),
                    args.cwd.as_deref(),
                )
                .await?;
            Ok(format!(
                "Exit code: {:?}\nTimed out: {}\nTruncated: {}\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                output.exit_code, output.timed_out, output.truncated, output.stdout, output.stderr
            ))
        }
    }
}


// ---------- batch_patch_text_files ----------

#[derive(Deserialize, JsonSchema)]
pub struct BatchEditArg {
    /// Target file path relative to workspace root.
    pub path: String,
    /// Exact literal text to find.
    pub find: String,
    /// Replacement text.
    pub replace: String,
    /// Replace every occurrence when true (default first only).
    pub replace_all: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct BatchPatchArgs {
    /// List of search-and-replace edits across one or more workspace files.
    pub edits: Vec<BatchEditArg>,
}

pub struct BatchPatchTextFilesTool {
    pub actions: ActionService,
}

impl Tool for BatchPatchTextFilesTool {
    const NAME: &'static str = "batch_patch_text_files";
    type Args = BatchPatchArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Apply multiple search-and-replace edits across several files in one batch, with a combined unified diff preview, single user confirmation, and a grouped backup snapshot.".to_string()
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
            let edits = args
                .edits
                .into_iter()
                .map(|e| crate::actions::BatchPatchItem {
                    path: e.path,
                    find: e.find,
                    replace: e.replace,
                    replace_all: e.replace_all.unwrap_or(false),
                })
                .collect();
            Ok(actions.batch_patch(edits).await?)
        }
    }
}

// ---------- create_from_template ----------

#[derive(Deserialize, JsonSchema)]
pub struct CreateFromTemplateArgs {
    /// Template id: meeting_notes, weekly_report, study_guide, project_plan, or research_summary.
    pub template_id: String,
    /// Destination path ending in .pdf, .docx, .html, .md, or .txt.
    pub path: String,
    /// Document title.
    pub title: String,
    /// Optional date label (defaults to today).
    pub date: Option<String>,
    /// Optional attendee list (meeting notes).
    pub attendees: Option<String>,
    /// Optional initial context or notes to fill into the template.
    pub context: Option<String>,
}

pub struct CreateFromTemplateTool {
    pub actions: ActionService,
}

impl Tool for CreateFromTemplateTool {
    const NAME: &'static str = "create_from_template";
    type Args = CreateFromTemplateArgs;
    type Output = String;
    type Error = ToolMsgError;

    fn description(&self) -> String {
        "Create a polished document from a built-in template (meeting notes, weekly report, study guide, project plan, research summary) with diff preview and user confirmation.".to_string()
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
            Ok(actions
                .create_from_template(
                    &args.template_id,
                    &args.path,
                    &args.title,
                    args.date.as_deref().unwrap_or(""),
                    args.attendees.as_deref().unwrap_or(""),
                    args.context.as_deref().unwrap_or(""),
                )
                .await?)
        }
    }
}
