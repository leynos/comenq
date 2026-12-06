//! Human-readable and step-summary reporting for smoke scenarios.
//!
//! Reports are written to standard error and, when GitHub sets
//! `GITHUB_STEP_SUMMARY`, appended there as Markdown. Cleanup actions and
//! unexpected artefacts are part of the report: an artefact left behind by a
//! dry run is evidence, so the harness names it instead of deleting it.

use std::{
    fmt::Write as _,
    fs::OpenOptions,
    io::{self, Write as _},
    path::Path,
    process::ExitCode,
};

/// The process exit status a run reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitStatus {
    /// Every scenario passed.
    Pass,
    /// A workflow failed or an assertion was not met.
    Failure,
    /// Configuration was missing or the live opt-in was refused.
    Config,
    /// A run stayed queued without a runner.
    RunnerUnavailable,
}

impl ExitStatus {
    /// The process exit code for this status.
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::Failure => 1,
            Self::Config => 2,
            Self::RunnerUnavailable => 3,
        }
    }

    /// Keep the more severe of two scenario statuses.
    pub(crate) fn merge(self, other: Self) -> Self {
        if self.code() > other.code() {
            self
        } else {
            other
        }
    }
}

impl From<ExitStatus> for ExitCode {
    fn from(status: ExitStatus) -> Self {
        Self::from(status.code())
    }
}

/// One job as the report presents it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JobReport {
    /// The job name GitHub reports.
    pub(crate) name: String,
    /// The job status.
    pub(crate) status: String,
    /// The job conclusion, or a dash when it has none.
    pub(crate) conclusion: String,
    /// The runner GitHub assigned, or a dash when it has none.
    pub(crate) runner_name: String,
    /// The runner group GitHub reports, or a dash.
    pub(crate) runner_group: String,
    /// The labels GitHub reports for the job.
    pub(crate) labels: Vec<String>,
}

/// The report for one scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScenarioReport {
    /// The scenario name.
    pub(crate) scenario: String,
    /// The correlation token.
    pub(crate) token: String,
    /// The run identifier.
    pub(crate) run_id: u64,
    /// The run's web URL, when known.
    pub(crate) html_url: Option<String>,
    /// The last observed run status.
    pub(crate) status: String,
    /// The last observed run conclusion, or a dash.
    pub(crate) conclusion: String,
    /// The jobs the run reported.
    pub(crate) jobs: Vec<JobReport>,
    /// The names of jobs that were skipped.
    pub(crate) skipped_jobs: Vec<String>,
    /// The failed steps, as `job / step`.
    pub(crate) failed_steps: Vec<String>,
    /// The cleanup actions taken.
    pub(crate) cleanup: Vec<String>,
    /// Extra evidence, such as unexpected artefact identifiers.
    pub(crate) notes: Vec<String>,
}

impl ScenarioReport {
    /// Render the report as Markdown.
    pub(crate) fn to_markdown(&self) -> String {
        let mut output = String::new();
        let _ = writeln!(output, "## workflow-smoke: {}", self.scenario);
        let _ = writeln!(output);
        let _ = writeln!(output, "- Token: `{}`", self.token);
        match self.html_url.as_deref() {
            Some(url) => {
                let _ = writeln!(output, "- Run: [{0}]({1})", self.run_id, url);
            }
            None => {
                let _ = writeln!(output, "- Run: {}", self.run_id);
            }
        }
        let _ = writeln!(output, "- Status: {}", self.status);
        let _ = writeln!(output, "- Conclusion: {}", self.conclusion);
        self.render_jobs(&mut output);
        render_list(&mut output, "Skipped jobs", &self.skipped_jobs);
        render_list(&mut output, "Failed steps", &self.failed_steps);
        render_list(&mut output, "Cleanup", &self.cleanup);
        render_list(&mut output, "Notes", &self.notes);
        output
    }

    fn render_jobs(&self, output: &mut String) {
        if self.jobs.is_empty() {
            return;
        }
        let _ = writeln!(output);
        let _ = writeln!(output, "### Jobs");
        let _ = writeln!(output);
        let _ = writeln!(
            output,
            "| Job | Status | Conclusion | Runner | Group | Labels |"
        );
        let _ = writeln!(output, "| --- | --- | --- | --- | --- | --- |");
        for job in &self.jobs {
            let labels = job.labels.join(", ");
            let _ = writeln!(
                output,
                "| {} | {} | {} | {} | {} | {} |",
                job.name, job.status, job.conclusion, job.runner_name, job.runner_group, labels
            );
        }
    }

    /// Write the report to standard error and, when set, the step summary.
    pub(crate) fn emit(&self, summary_path: Option<&Path>) {
        write_line(&self.to_markdown());
        if let Some(path) = summary_path
            && let Err(error) = append(path, &self.to_markdown())
        {
            write_line(&format!(
                "workflow-smoke: could not write the step summary: {error}"
            ));
        }
    }
}

/// Write one line to standard error.
///
/// A closed standard error is not a reason to change a scenario's outcome, so
/// the write error is deliberately ignored.
pub(crate) fn write_line(line: &str) {
    let stderr = io::stderr();
    let mut lock = stderr.lock();
    let _ = writeln!(lock, "{line}");
}

/// Append `text` to `path`, creating the file when needed.
fn append(path: &Path, text: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(text.as_bytes())
}

fn render_list(output: &mut String, heading: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(output);
    let _ = writeln!(output, "### {heading}");
    let _ = writeln!(output);
    for item in items {
        let _ = writeln!(output, "- {item}");
    }
}

/// The path in `GITHUB_STEP_SUMMARY`, when GitHub set it.
pub(crate) fn step_summary_path() -> Option<std::path::PathBuf> {
    std::env::var_os("GITHUB_STEP_SUMMARY").map(std::path::PathBuf::from)
}

#[cfg(test)]
mod tests;
