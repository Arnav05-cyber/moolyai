use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ActionTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub default_extension: &'static str,
    pub placeholders: &'static [&'static str],
}

pub const TEMPLATES: &[ActionTemplate] = &[
    ActionTemplate {
        id: "meeting_notes",
        name: "Meeting Notes",
        description: "Structured meeting notes with attendees, agenda, decisions, and action items.",
        default_extension: "md",
        placeholders: &["title", "date", "attendees", "context"],
    },
    ActionTemplate {
        id: "weekly_report",
        name: "Weekly Status Report",
        description: "Weekly summary with highlights, metrics, blockers, and next steps.",
        default_extension: "md",
        placeholders: &["title", "date", "context"],
    },
    ActionTemplate {
        id: "study_guide",
        name: "Study Guide",
        description: "Topic study guide with key concepts, definitions, examples, and review questions.",
        default_extension: "md",
        placeholders: &["title", "context"],
    },
    ActionTemplate {
        id: "project_plan",
        name: "Project Plan",
        description: "Project plan with goals, milestones, risks, owners, and timeline.",
        default_extension: "md",
        placeholders: &["title", "date", "context"],
    },
    ActionTemplate {
        id: "research_summary",
        name: "Research Summary",
        description: "Evidence-focused summary with findings, citations, open questions, and recommendations.",
        default_extension: "md",
        placeholders: &["title", "context"],
    },
];

pub fn list_templates() -> &'static [ActionTemplate] {
    TEMPLATES
}

pub fn render_template(
    template_id: &str,
    title: &str,
    date: &str,
    attendees: &str,
    context: &str,
) -> anyhow::Result<String> {
    let title = if title.trim().is_empty() {
        "Untitled Document"
    } else {
        title.trim()
    };
    let date = if date.trim().is_empty() {
        chrono::Utc::now().format("%Y-%m-%d").to_string()
    } else {
        date.trim().to_string()
    };
    let context = if context.trim().is_empty() {
        "_Add details here._"
    } else {
        context.trim()
    };
    let attendees = if attendees.trim().is_empty() {
        "- "
    } else {
        attendees.trim()
    };

    let body = match template_id {
        "meeting_notes" => format!(
            "# {title}\n\n**Date:** {date}\n\n## Attendees\n{attendees}\n\n## Agenda\n- \n\n## Discussion / Notes\n{context}\n\n## Decisions\n- \n\n## Action Items\n- [ ] Owner — Task (due )\n"
        ),
        "weekly_report" => format!(
            "# {title}\n\n**Week of:** {date}\n\n## Highlights\n{context}\n\n## Metrics\n| Metric | Value | Change |\n| --- | --- | --- |\n|  |  |  |\n\n## Blockers & Risks\n- \n\n## Next Week\n- \n"
        ),
        "study_guide" => format!(
            "# {title}\n\n## Overview\n{context}\n\n## Key Concepts\n| Term | Definition |\n| --- | --- |\n|  |  |\n\n## Worked Examples\n1. \n\n## Review Questions\n1. \n\n## Summary\n- \n"
        ),
        "project_plan" => format!(
            "# {title}\n\n**Date:** {date}\n\n## Goal\n{context}\n\n## Milestones\n| Milestone | Owner | Due | Status |\n| --- | --- | --- | --- |\n|  |  |  | Not started |\n\n## Risks & Mitigations\n- \n\n## Timeline\n1. \n"
        ),
        "research_summary" => format!(
            "# {title}\n\n## Question\n{context}\n\n## Findings\n- \n\n## Evidence & Sources\n- \n\n## Open Questions\n- \n\n## Recommendations\n- \n"
        ),
        other => anyhow::bail!(
            "Unknown template '{}'. Available: {}",
            other,
            TEMPLATES
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_known_templates_and_rejects_unknown() {
        let md = render_template("weekly_report", "Week 4", "", "", "Shipped cache").unwrap();
        assert!(md.contains("# Week 4"));
        assert!(md.contains("Shipped cache"));
        assert!(render_template("nope", "x", "", "", "").is_err());
    }
}
