use crate::scoring::{
    A_MAX_ABSTRACT_PCT, A_MAX_AVG_LEN, A_MAX_SV_DISTANCE, A_MIN_STDDEV, A_MIN_STDDEV_SHORT,
    A_SHORT_AVG_LEN,
};
use crate::types::{Diagnostic, DocumentScore};
use colored::*;

pub struct Reporter;

impl Reporter {
    pub fn print_diagnostics(diagnostics: &[Diagnostic]) {
        for diag in diagnostics {
            println!(
                "{}:{}:{}: {} [{}] {}",
                diag.file.green(),
                diag.line.to_string().yellow(),
                diag.column.to_string().yellow(),
                diag.severity.to_colored_string(),
                diag.rule_id.blue(),
                diag.message
            );
        }
    }

    pub fn print_scorecard(score: &DocumentScore) {
        println!("\n--- Craft Scorecard: {} ---", score.file.bold());
        println!(
            "Words: {} | Sentences: {}",
            score.word_count, score.sentence_count
        );
        if score.word_count == 0 && score.sentence_count == 0 {
            // No rhythm metric is meaningful on zero sentences: avg_len and
            // stddev are both 0.0, which otherwise satisfies compute_grade's
            // 'C' branch and prints a letter grade as if real, middling
            // prose had been measured (round-5 bug-bash #10).
            println!("No prose found to score.");
            println!("--------------------------------------------\n");
            return;
        }
        println!(
            "Avg Sentence Length: {:.1} (A needs <= {:.1})",
            score.avg_sentence_length, A_MAX_AVG_LEN
        );
        println!(
            "Sentence Length StdDev: {:.1} (A needs >= {:.1}, or >= {:.1} when avg length < {:.1})",
            score.sentence_length_stddev, A_MIN_STDDEV, A_MIN_STDDEV_SHORT, A_SHORT_AVG_LEN
        );
        println!(
            "Abstract Noun Density: {:.1}% (A needs <= {:.1}%)",
            score.abstract_noun_pct, A_MAX_ABSTRACT_PCT
        );
        println!(
            "Avg Subject-Verb Distance: {:.1} (A needs <= {:.1})",
            score.avg_sv_distance, A_MAX_SV_DISTANCE
        );
        println!("Lint Findings: {} warnings, {} errors, {} suggestions (warnings cost at most one letter in total, errors two each; spelling suggestions do not affect the grade)", score.lint_warnings, score.lint_errors, score.lint_suggestions);
        println!("Overall Grade: {}", score.grade.to_string().bold().green());
        println!("--------------------------------------------\n");
    }
}
