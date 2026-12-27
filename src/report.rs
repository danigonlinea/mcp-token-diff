use crate::mcp::ServerReport;

pub enum SortBy {
    Tokens,
    Tools,
    Name,
}

pub fn sort_reports(reports: &mut [ServerReport], sort: SortBy) {
    match sort {
        SortBy::Tokens => reports.sort_by_key(|a| std::cmp::Reverse(a.total_tokens)),
        SortBy::Tools => reports.sort_by_key(|a| std::cmp::Reverse(a.tool_count)),
        SortBy::Name => reports.sort_by(|a, b| a.server.cmp(&b.server)),
    }
}

pub fn print_json(reports: &[ServerReport], budget: u64, exact: bool) {
    let summary_tokens: usize = reports.iter().map(|r| r.total_tokens).sum();
    let failed: usize = reports.iter().filter(|r| !r.ok).count();
    let doc = serde_json::json!({
        "budget": budget,
        "mode": if exact { "exact (cl100k_base)" } else { "heuristic (~4 chars/token)" },
        "total_definition_tokens": summary_tokens,
        "budget_pct": if budget == 0 { 0.0 } else { (summary_tokens as f64) * 100.0 / (budget as f64) },
        "failed_servers": failed,
        "servers": reports,
    });
    println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
}

pub fn print_table(reports: &[ServerReport], budget: u64, exact: bool, sort: SortBy) {
    let mut rows: Vec<ServerReport> = reports.to_vec();
    sort_reports(&mut rows, sort);

    println!(
        "Budget: {} tokens | Mode: {}",
        budget,
        if exact {
            "exact (cl100k_base)"
        } else {
            "heuristic (~4 chars/token)"
        }
    );
    println!(
        "{:<22} {:<7} {:<7} {:<11} {:<11} {:<10} NOTES",
        "SERVER", "TOOLS", "RES/P", "DEF TOKENS", "AVG/TOOL", "% BUDGET"
    );
    println!("{}", "-".repeat(108));

    for r in &rows {
        if r.ok {
            let pct_text = format!("{:.2}%", r.budget_pct);
            println!(
                "{:<22} {:<7} {:<7} {:<11} {:<11.1} {:<10} {}",
                truncate(&r.server, 22),
                r.tool_count,
                format!("{}/{}", r.resource_count, r.prompt_count),
                r.total_tokens,
                r.avg_tokens_per_tool,
                pct_text,
                if r.warnings.is_empty() {
                    "-".to_string()
                } else {
                    r.warnings.join("; ")
                }
            );
        } else {
            println!(
                "{:<22} {:<7} {:<7} {:<11} {:<11} {:<10} {}",
                truncate(&r.server, 22),
                "-",
                "-",
                "FAILED",
                "-",
                "-",
                r.error.as_deref().unwrap_or("unknown error")
            );
        }
    }

    let total_tokens: usize = rows.iter().map(|r| r.total_tokens).sum();
    let total_tools: usize = rows.iter().map(|r| r.tool_count).sum();
    let pct = if budget == 0 {
        0.0
    } else {
        (total_tokens as f64) * 100.0 / (budget as f64)
    };
    println!("{}", "-".repeat(108));
    println!(
        "TOTAL: {} definition tokens (tools + resources + prompts) across {} tools = {:.2}% of {} budget",
        total_tokens, total_tools, pct, budget
    );
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}
