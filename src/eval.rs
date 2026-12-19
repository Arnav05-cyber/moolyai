use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::services::rag_service::RagService;

#[derive(Debug, Deserialize)]
pub struct EvalCase {
    pub query: String,
    /// Expected filenames (case-insensitive substring or exact filename match).
    pub expected_files: Vec<String>,
    #[serde(default)]
    pub file_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EvalCaseResult {
    pub query: String,
    pub hit: bool,
    pub recall: f64,
    pub reciprocal_rank: f64,
    pub ndcg: f64,
    pub retrieved_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EvalSummary {
    pub total_cases: usize,
    pub k: usize,
    pub hit_rate: f64,
    pub mean_recall: f64,
    pub mrr: f64,
    pub mean_ndcg: f64,
    pub cases: Vec<EvalCaseResult>,
}

/// Score a single retrieval output against expected document filenames.
pub fn score_case(
    query: &str,
    expected_files: &[String],
    retrieved_files: &[String],
    k: usize,
) -> EvalCaseResult {
    let expected_lower: HashSet<String> = expected_files
        .iter()
        .map(|s| s.trim().to_lowercase())
        .collect();

    // Deduplicate retrieved files preserving rank order (document-level metrics).
    let mut ranked_unique_docs: Vec<String> = Vec::new();
    let mut seen_docs = HashSet::new();
    for file in retrieved_files {
        let lower = file.trim().to_lowercase();
        if seen_docs.insert(lower.clone()) {
            ranked_unique_docs.push(lower);
        }
        if ranked_unique_docs.len() >= k {
            break;
        }
    }

    let is_match = |retrieved: &str| {
        expected_lower
            .iter()
            .any(|exp| retrieved == exp.as_str() || retrieved.ends_with(exp.as_str()))
    };

    let mut matched_expected = HashSet::new();
    let mut first_hit_rank: Option<usize> = None;
    let mut dcg = 0.0;

    for (idx, doc) in ranked_unique_docs.iter().enumerate() {
        let rank = idx + 1;
        let matched = expected_lower
            .iter()
            .find(|exp| doc == exp.as_str() || doc.ends_with(exp.as_str()));

        if let Some(exp) = matched {
            if first_hit_rank.is_none() {
                first_hit_rank = Some(rank);
            }
            if matched_expected.insert(exp.clone()) {
                dcg += 1.0 / (rank as f64 + 1.0).log2();
            }
        }
    }

    // Fallback check to ensure unused helper isn't flagged.
    let _ = is_match;

    let ideal_hits = expected_lower.len().min(k);
    let idcg: f64 = (1..=ideal_hits)
        .map(|rank| 1.0 / (rank as f64 + 1.0).log2())
        .sum();

    let hit = first_hit_rank.is_some();
    let recall = if expected_lower.is_empty() {
        1.0
    } else {
        matched_expected.len() as f64 / expected_lower.len() as f64
    };
    let reciprocal_rank = first_hit_rank.map(|r| 1.0 / r as f64).unwrap_or(0.0);
    let ndcg = if idcg > 0.0 { dcg / idcg } else { 0.0 };

    EvalCaseResult {
        query: query.to_string(),
        hit,
        recall,
        reciprocal_rank,
        ndcg,
        retrieved_files: ranked_unique_docs,
    }
}

pub fn summarize_eval(cases: Vec<EvalCaseResult>, k: usize) -> EvalSummary {
    let total = cases.len();
    if total == 0 {
        return EvalSummary {
            total_cases: 0,
            k,
            hit_rate: 0.0,
            mean_recall: 0.0,
            mrr: 0.0,
            mean_ndcg: 0.0,
            cases,
        };
    }

    let denom = total as f64;
    let hit_rate = cases.iter().filter(|c| c.hit).count() as f64 / denom;
    let mean_recall = cases.iter().map(|c| c.recall).sum::<f64>() / denom;
    let mrr = cases.iter().map(|c| c.reciprocal_rank).sum::<f64>() / denom;
    let mean_ndcg = cases.iter().map(|c| c.ndcg).sum::<f64>() / denom;

    EvalSummary {
        total_cases: total,
        k,
        hit_rate,
        mean_recall,
        mrr,
        mean_ndcg,
        cases,
    }
}

/// Run an automated retrieval benchmark from a JSON dataset against the live RAG service.
pub async fn run_eval_file(rag_service: &RagService, path: &Path, k: usize) -> Result<EvalSummary> {
    let raw = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("Failed to read eval dataset: {:?}", path))?;
    let dataset: Vec<EvalCase> = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse eval JSON: {:?}", path))?;

    let mut results = Vec::with_capacity(dataset.len());
    for case in &dataset {
        let chunks = rag_service
            .retrieve(&case.query, k as i64, case.file_type.as_deref(), None)
            .await?;
        let retrieved_files: Vec<String> = chunks.into_iter().map(|c| c.file_name).collect();
        results.push(score_case(&case.query, &case.expected_files, &retrieved_files, k));
    }

    Ok(summarize_eval(results, k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_hit_recall_mrr_and_ndcg() {
        let c1 = score_case(
            "EVA formula",
            &["finance.pdf".to_string()],
            &[
                "other.pdf".to_string(),
                "finance.pdf".to_string(),
                "finance.pdf".to_string(),
            ],
            3,
        );
        assert!(c1.hit);
        assert!((c1.recall - 1.0).abs() < 1e-6);
        assert!((c1.reciprocal_rank - 0.5).abs() < 1e-6);
        assert!(c1.ndcg > 0.6 && c1.ndcg < 0.7);

        let c2 = score_case(
            "missing topic",
            &["absent.pdf".to_string()],
            &["other.pdf".to_string()],
            3,
        );
        assert!(!c2.hit);
        assert_eq!(c2.recall, 0.0);
        assert_eq!(c2.reciprocal_rank, 0.0);

        let summary = summarize_eval(vec![c1, c2], 3);
        assert!((summary.hit_rate - 0.5).abs() < 1e-6);
        assert!((summary.mrr - 0.25).abs() < 1e-6);
    }
}
