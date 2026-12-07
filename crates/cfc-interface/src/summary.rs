//! A run and a plan in one sentence, for whoever reads the result without reading
//! the JSON: a person at a terminal, the model behind a tool call.

use crate::json::{format_name, tokens_of_run, ConcatCounts, PlanCounts, TOKEN_ENCODING};
use cfc_core::{ConcatPlan, Report, ReportedFile, SkipReason};

/// What a run has put into its document: `5 files embedded, 1 skipped, 420 bytes`,
/// and the tokens of the document if they were counted, by the front end
/// (`tokens`) or by the run itself. A run with a budget of tokens says what
/// became of it: `…, 97 tokens (cl100k_base) of a budget of 100, 3 files over
/// the budget`.
pub fn of_run(report: &Report, tokens: Option<usize>) -> String {
    let counts = ConcatCounts::of(report);
    let mut summary = format!(
        "{} files embedded, {} skipped, {} bytes",
        counts.embedded, counts.skipped, report.bytes
    );
    if let Some(tokens) = tokens_of_run(report, tokens) {
        summary += &format!(", {tokens} tokens ({TOKEN_ENCODING})");
    }
    if let Some(budget) = report.token_budget {
        summary += &of_budget(budget, &report.files);
    }
    summary
}

/// What a plan expects of its run:
/// `5 files selected (310 bytes), 1 left out, about 420 bytes (plain)`. A plan with
/// a budget of tokens has read the files, and says what its run will say:
/// `…, 420 bytes (plain), 97 tokens (cl100k_base) of a budget of 100, 3 files over
/// the budget`.
pub fn of_plan(plan: &ConcatPlan<'_>) -> String {
    let counts = PlanCounts::of(plan);
    let mut summary = format!(
        "{} files selected ({} bytes), {} left out, ",
        counts.selected,
        plan.selected_bytes(),
        counts.left_out,
    );
    let format = format_name(plan.request().format);
    match (plan.tokens(), plan.token_budget()) {
        (Some(tokens), Some(budget)) => {
            summary += &format!(
                "{} bytes ({format}), {tokens} tokens ({TOKEN_ENCODING})",
                plan.estimated_size()
            );
            summary += &of_budget(budget, plan.left_out());
        }
        _ => summary += &format!("about {} bytes ({format})", plan.estimated_size()),
    }
    summary
}

/// What became of a budget of `budget` tokens, after the tokens of the document:
/// ` of a budget of 100, 3 files over the budget`.
fn of_budget(budget: u64, files: &[ReportedFile]) -> String {
    let over = files
        .iter()
        .filter(|file| file.skipped == Some(SkipReason::OverBudget))
        .count();
    format!(" of a budget of {budget}, {over} files over the budget")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfc_core::{Concat, Format, Header};

    #[test]
    fn a_run_and_its_plan_are_summed_up_in_a_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("b.txt"), "two\n").unwrap();
        std::fs::write(root.join("c.png"), [0u8, 1, 2]).unwrap();
        let concat = || {
            Concat::new(&root)
                .header(Header::None)
                .format(Format::Markdown)
        };

        let plan = concat().plan().unwrap();
        assert_eq!(
            of_plan(&plan),
            format!(
                "2 files selected (8 bytes), 1 left out, about {} bytes (markdown)",
                plan.estimated_size()
            )
        );
        let report = plan.run().unwrap().report;
        assert_eq!(
            of_run(&report, None),
            format!("2 files embedded, 1 skipped, {} bytes", report.bytes)
        );
        assert_eq!(
            of_run(&report, Some(7)),
            format!(
                "2 files embedded, 1 skipped, {} bytes, 7 tokens (cl100k_base)",
                report.bytes
            )
        );

        // With a budget of tokens, which one of the two files fits.
        let all = concat().token_budget(10_000).run().unwrap().report;
        let budget = all.tokens.unwrap() - 1;
        let plan = concat().token_budget(budget).plan().unwrap();
        let tokens = plan.tokens().unwrap();
        let said = format!(
            "{} bytes{{}}, {tokens} tokens (cl100k_base) of a budget of {budget}, 1 files \
             over the budget",
            plan.estimated_size()
        );
        assert_eq!(
            of_plan(&plan),
            format!(
                "1 files selected (4 bytes), 2 left out, {}",
                said.replace("{}", " (markdown)")
            )
        );
        let report = plan.run().unwrap().report;
        assert_eq!(
            of_run(&report, None),
            format!("1 files embedded, 2 skipped, {}", said.replace("{}", ""))
        );
    }
}
