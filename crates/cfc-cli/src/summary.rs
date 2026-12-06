//! A run and a plan in one sentence, for whoever reads the result without reading
//! the JSON: a person in front of `cfc`, the model behind another front end.

use crate::json::{format_name, ConcatCounts, PlanCounts, TOKEN_ENCODING};
use cfc_core::{ConcatPlan, Report};

/// What a run has put into its document: `5 files embedded, 1 skipped, 420 bytes`,
/// and the tokens of the document if they were counted.
pub fn of_run(report: &Report, tokens: Option<usize>) -> String {
    let counts = ConcatCounts::of(report);
    let mut summary = format!(
        "{} files embedded, {} skipped, {} bytes",
        counts.embedded, counts.skipped, report.bytes
    );
    if let Some(tokens) = tokens {
        summary += &format!(", {tokens} tokens ({TOKEN_ENCODING})");
    }
    summary
}

/// What a plan expects of its run:
/// `5 files selected (310 bytes), 1 left out, about 420 bytes (plain)`.
pub fn of_plan(plan: &ConcatPlan<'_>) -> String {
    let counts = PlanCounts::of(plan);
    format!(
        "{} files selected ({} bytes), {} left out, about {} bytes ({})",
        counts.selected,
        plan.selected_bytes(),
        counts.left_out,
        plan.estimated_size(),
        format_name(plan.request().format)
    )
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
    }
}
