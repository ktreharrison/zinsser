use crate::types::{Diagnostic, Severity};

/// Penalty contribution (in warning-equivalents) from suggestion-severity
/// lint findings.
///
/// Spelling/vocabulary findings (`Harper.Spelling`) never affect the grade:
/// unknown project words are a dictionary-coverage issue, not a
/// prose-quality issue, and a project the curated dictionary does not know
/// should not see its score sink on vocabulary alone. Other suggestions
/// (grammar, style) pull the grade down at half weight, capped at one
/// letter, so a suggestion flood cannot sink otherwise clean prose.
pub fn suggestion_penalty(diagnostics: &[Diagnostic]) -> usize {
    let non_spelling = diagnostics
        .iter()
        .filter(|d| matches!(d.severity, Severity::Suggestion))
        .filter(|d| d.rule_id != "Harper.Spelling")
        .count();
    (non_spelling / 2).min(1)
}

/// Grade-A thresholds. The scorecard prints these same values as its
/// targets, so the printed target and the grading rule cannot drift apart.
pub const A_MIN_STDDEV: f64 = 5.0;
/// Short-sentence prose (average below `A_SHORT_AVG_LEN`) needs only this much variation.
pub const A_MIN_STDDEV_SHORT: f64 = 1.0;
pub const A_SHORT_AVG_LEN: f64 = 10.0;
pub const A_MAX_ABSTRACT_PCT: f64 = 4.0;
pub const A_MAX_SV_DISTANCE: f64 = 6.0;
pub const A_MAX_AVG_LEN: f64 = 25.0;

/// Compatibility wrapper for the pre-round-5 six-argument `compute_grade`
/// (CHANGELOG 0.2.0 tracks this crate's public functions as library API;
/// round 5 added a parameter here with no such entry, breaking external
/// callers compiled against the old signature -- round-5 bug-bash Sourcery
/// follow-up). `warnings` is capped at one letter on its own, same as
/// `compute_grade_with_steps`'s `warnings` argument: a caller that used to
/// pre-combine a suggestion penalty into this single argument now sees
/// that combined value capped too, which matches `#13`'s fix (the point of
/// that fix was exactly to stop an uncapped `warnings` count from sinking
/// the grade) rather than the pre-`#13` uncapped behavior. Prefer
/// `compute_grade_with_steps`, which tracks the suggestion penalty
/// separately so each cap applies independently.
pub fn compute_grade(
    avg_len: f64,
    stddev: f64,
    abs_pct: f64,
    avg_sv: f64,
    warnings: usize,
    errors: usize,
) -> char {
    compute_grade_with_steps(avg_len, stddev, abs_pct, avg_sv, warnings, 0, errors)
}

/// Grade computation for `zinsser score`.
///
/// The base grade comes from the rhythm metrics (sentence-length variation,
/// abstraction density, subject-verb distance, average length). Lint findings
/// then pull the grade down: real `Warning`-severity findings cost at most
/// one letter in total (the same protection `suggestion_penalty` already
/// gives non-spelling suggestions, passed in here as `suggestion_steps`), and
/// every error costs two letters, uncapped. Capping warnings keeps a long,
/// otherwise rhythmically excellent document from being indistinguishable
/// from genuinely bad prose the moment it is long enough to contain a
/// handful of ordinary findings; errors stay uncapped as the more severe
/// signal.
pub fn compute_grade_with_steps(
    avg_len: f64,
    stddev: f64,
    abs_pct: f64,
    avg_sv: f64,
    warnings: usize,
    suggestion_steps: usize,
    errors: usize,
) -> char {
    let base = if (stddev >= A_MIN_STDDEV
        || (avg_len < A_SHORT_AVG_LEN && stddev >= A_MIN_STDDEV_SHORT))
        && abs_pct <= A_MAX_ABSTRACT_PCT
        && avg_sv <= A_MAX_SV_DISTANCE
        && avg_len <= A_MAX_AVG_LEN
    {
        'A'
    } else if (stddev >= 3.0 || (avg_len < 15.0 && stddev >= 0.5))
        && abs_pct <= 7.0
        && avg_sv <= 8.0
        && avg_len <= 30.0
    {
        'B'
    } else if (stddev >= 1.0 || avg_len < 20.0) && abs_pct <= 12.0 && avg_len <= 40.0 {
        'C'
    } else {
        'F'
    };

    downgrade(base, warnings.min(1) + suggestion_steps.min(1) + 2 * errors)
}

fn downgrade(grade: char, steps: usize) -> char {
    let mut grade = grade;
    for _ in 0..steps {
        grade = match grade {
            'A' => 'B',
            'B' => 'C',
            'C' => 'F',
            other => other,
        };
    }
    grade
}

#[cfg(test)]
mod tests {
    use super::{compute_grade, compute_grade_with_steps};

    #[test]
    fn clean_short_prose_grades_a() {
        // Mirrors fixtures/clean_craft.md
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 0, 0, 0), 'A');
    }

    #[test]
    fn bloated_prose_cannot_grade_b() {
        // Mirrors fixtures/slop.md: long sentences, high S-V distance.
        assert_eq!(compute_grade_with_steps(30.2, 3.6, 4.0, 7.6, 0, 0, 0), 'C');
    }

    #[test]
    fn lint_warnings_pull_grade_down_by_at_most_one_letter() {
        // A single real warning still costs its one letter...
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 1, 0, 0), 'B');
        // ...and so does a whole handful of them: a rhythmically excellent
        // document with several ordinary findings must not collapse past
        // one letter, the same protection `suggestion_penalty` already has
        // (round-5 bug-bash #13).
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 2, 0, 0), 'B');
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 50, 0, 0), 'B');
    }

    #[test]
    fn suggestion_steps_are_capped_independently_of_warnings() {
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 0, 1, 0), 'B');
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 0, 50, 0), 'B');
        // Both caps apply at once: one step from warnings, one from
        // suggestions, same as today when each was already at its own cap.
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 1, 1, 0), 'C');
    }

    #[test]
    fn lint_errors_cost_double_and_are_not_capped() {
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 0, 0, 1), 'C');
        assert_eq!(compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 0, 0, 2), 'F');
    }

    #[test]
    fn broken_metrics_fail() {
        assert_eq!(
            compute_grade_with_steps(50.0, 0.5, 15.0, 20.0, 0, 0, 0),
            'F'
        );
    }

    /// Round-5 bug-bash added a 7th parameter to `compute_grade` with no
    /// compatibility path, so a downstream library caller compiled against
    /// the pre-round-5 six-argument signature would fail to build (Sourcery
    /// review of PR #23). The six-argument name must still exist and work.
    #[test]
    fn six_argument_compute_grade_still_compiles_and_caps_warnings() {
        assert_eq!(compute_grade(6.2, 2.8, 4.0, 1.4, 0, 0), 'A');
        assert_eq!(compute_grade(6.2, 2.8, 4.0, 1.4, 1, 0), 'B');
        // Matches compute_grade_with_steps(..., warnings, 0, errors): the
        // single `warnings` argument is capped at one letter on its own,
        // same as passing it through the new function with no suggestion
        // steps.
        assert_eq!(
            compute_grade(6.2, 2.8, 4.0, 1.4, 7, 0),
            compute_grade_with_steps(6.2, 2.8, 4.0, 1.4, 7, 0, 0)
        );
    }
}
