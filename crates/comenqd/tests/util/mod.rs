//! Shared helpers for adaptive test timeouts and task join diagnostics.
//!
//! The timeout constants and multipliers feed [`TestComplexity`] and
//! [`TimeoutConfig`], which [`timeout_with_retries`] uses to retry a future
//! under progressively longer timeouts. [`join_err`] turns a task
//! [`JoinError`] into a concise diagnostic.
//!
//! Test harnesses include this module with `mod util;`: `retry_helper.rs`
//! always, and `daemon.rs` when the `test-support` feature is enabled. The
//! module lives in a `util` subdirectory so `Cargo` does not compile it as a
//! standalone integration-test target.

use rstest::rstest;
use std::time::Duration;
use tokio::task::JoinError;

/// Shortest timeout, in seconds, any test is given.
pub const MIN_TIMEOUT_SECS: u64 = 10;

/// Longest timeout, in seconds, any test is given.
pub const MAX_TIMEOUT_SECS: u64 = 600;

/// Factor applied to a timeout in debug builds.
pub const DEBUG_MULTIPLIER: u64 = 2;

/// Factor applied to a timeout when running under coverage instrumentation.
pub const COVERAGE_MULTIPLIER: u64 = 5;

/// Factor applied to a timeout on CI runners.
pub const CI_MULTIPLIER: u64 = 2;

/// Percentages of the computed timeout used for successive retries.
pub const PROGRESSIVE_RETRY_PERCENTS: [u64; 3] = [50, 100, 150];

/// How much work a test does, which scales its base timeout.
#[derive(Debug, Clone)]
pub enum TestComplexity {
    /// Base timeout.
    Simple,
    /// Twice the base timeout.
    Moderate,
    /// Three times the base timeout.
    Complex,
}

/// Inputs to the adaptive timeout calculation.
#[derive(Debug, Clone)]
pub struct TimeoutConfig {
    base_seconds: u64,
    complexity: TestComplexity,
    /// Explicit CI flag; if None, reads from environment.
    ci: Option<bool>,
    /// Explicit coverage flag; if None, reads from environment.
    coverage: Option<bool>,
}

impl TimeoutConfig {
    /// Create a configuration with a base timeout and a complexity class.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let config = TimeoutConfig::new(30, TestComplexity::Moderate);
    /// ```
    pub const fn new(base_seconds: u64, complexity: TestComplexity) -> Self {
        Self {
            base_seconds,
            complexity,
            ci: None,
            coverage: None,
        }
    }

    /// Set explicit CI flag, avoiding environment reads.
    #[must_use]
    pub const fn with_ci(mut self, ci: bool) -> Self {
        self.ci = Some(ci);
        self
    }

    /// Set explicit coverage flag, avoiding environment reads.
    #[must_use]
    pub const fn with_coverage(mut self, coverage: bool) -> Self {
        self.coverage = Some(coverage);
        self
    }

    /// Compute the timeout after the complexity, build, coverage and CI factors,
    /// clamped to the minimum and maximum.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let timeout = TimeoutConfig::new(10, TestComplexity::Simple)
    ///     .with_ci(false)
    ///     .with_coverage(false)
    ///     .calculate_timeout();
    /// assert!(timeout.as_secs() >= MIN_TIMEOUT_SECS);
    /// ```
    pub fn calculate_timeout(&self) -> Duration {
        let mut timeout = self.base_seconds;
        timeout = timeout.saturating_mul(match self.complexity {
            TestComplexity::Simple => 1,
            TestComplexity::Moderate => 2,
            TestComplexity::Complex => 3,
        });
        #[cfg(debug_assertions)]
        {
            timeout = timeout.saturating_mul(DEBUG_MULTIPLIER);
        }
        let coverage = self
            .coverage
            .unwrap_or_else(|| std::env::var("LLVM_PROFILE_FILE").is_ok());
        if coverage {
            timeout = timeout.saturating_mul(COVERAGE_MULTIPLIER);
        }
        let ci = self.ci.unwrap_or_else(|| std::env::var("CI").is_ok());
        if ci {
            timeout = timeout.saturating_mul(CI_MULTIPLIER);
        }
        timeout = timeout.max(MIN_TIMEOUT_SECS);
        timeout = timeout.min(MAX_TIMEOUT_SECS);
        Duration::from_secs(timeout)
    }

    /// Return the timeouts for successive attempts, as percentages of the computed
    /// timeout.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let attempts = TimeoutConfig::new(10, TestComplexity::Simple).with_progressive_retry();
    /// assert_eq!(attempts.len(), PROGRESSIVE_RETRY_PERCENTS.len());
    /// ```
    pub fn with_progressive_retry(&self) -> Vec<Duration> {
        let base = self.calculate_timeout().as_secs();
        PROGRESSIVE_RETRY_PERCENTS
            .iter()
            .map(|p| Duration::from_secs(base * p / 100))
            .collect()
    }
}

/// Run `operation` under each retry timeout in turn.
///
/// An attempt that completes returns at once, with its result or its error; an
/// attempt that times out is retried under the next, longer timeout.
///
/// # Errors
/// Returns the operation's own error, or a message naming `operation_name` when
/// every attempt times out.
///
/// # Examples
///
/// ```ignore
/// let config = TimeoutConfig::new(10, TestComplexity::Simple);
/// let value = timeout_with_retries(config, "fetch", || async { Ok::<_, String>(42) }).await?;
/// assert_eq!(value, 42);
/// ```
pub async fn timeout_with_retries<F, Fut, T>(
    config: TimeoutConfig,
    operation_name: &str,
    mut operation: F,
) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>> + Send,
    T: Send,
{
    let timeouts = config.with_progressive_retry();
    for timeout_duration in &timeouts {
        match tokio::time::timeout(*timeout_duration, operation()).await {
            Ok(Ok(result)) => return Ok(result),
            Ok(Err(e)) => return Err(e),
            Err(_) => {}
        }
    }
    Err(format!(
        "{operation_name} timed out after all retry attempts"
    ))
}

/// Tests that each complexity class scales the base timeout by its documented
/// factor.
#[rstest]
#[case::simple(TestComplexity::Simple, 1)]
#[case::moderate(TestComplexity::Moderate, 2)]
#[case::complex(TestComplexity::Complex, 3)]
fn complexity_scales_timeout_by_documented_factor(
    #[case] complexity: TestComplexity,
    #[case] factor: u64,
) {
    let timeout_for = |complexity| {
        TimeoutConfig::new(20, complexity)
            .with_ci(false)
            .with_coverage(false)
            .calculate_timeout()
    };

    let simple = timeout_for(TestComplexity::Simple);
    assert_eq!(timeout_for(complexity).as_secs(), simple.as_secs() * factor);
}

/// Tests that explicit `with_ci(true)` applies the CI multiplier.
#[test]
fn with_ci_true_applies_multiplier() {
    // Use explicit flags to avoid environment dependency
    let base = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(false)
        .with_coverage(false)
        .calculate_timeout()
        .as_secs();

    let with_ci = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(true)
        .with_coverage(false)
        .calculate_timeout()
        .as_secs();

    assert_eq!(with_ci, base * CI_MULTIPLIER);
}

/// Tests that explicit `with_coverage(true)` applies the coverage multiplier.
#[test]
fn with_coverage_true_applies_multiplier() {
    // Use explicit flags to avoid environment dependency
    let base = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(false)
        .with_coverage(false)
        .calculate_timeout()
        .as_secs();

    let with_cov = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(false)
        .with_coverage(true)
        .calculate_timeout()
        .as_secs();

    assert_eq!(with_cov, base * COVERAGE_MULTIPLIER);
}

/// Tests that explicit flags override environment variables.
#[test]
fn explicit_flags_override_environment() {
    // Even if environment variables are set, explicit false should disable multipliers
    let base = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(false)
        .with_coverage(false)
        .calculate_timeout()
        .as_secs();

    // Calculate expected value without any environment-based multipliers
    #[cfg(debug_assertions)]
    let expected = 10 * DEBUG_MULTIPLIER;
    #[cfg(not(debug_assertions))]
    let expected = 10u64;

    assert_eq!(base, expected.max(MIN_TIMEOUT_SECS));
}

/// Tests that both CI and coverage multipliers stack when both are enabled.
#[test]
fn ci_and_coverage_multipliers_stack() {
    let base = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(false)
        .with_coverage(false)
        .calculate_timeout()
        .as_secs();

    let with_both = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(true)
        .with_coverage(true)
        .calculate_timeout()
        .as_secs();

    assert_eq!(with_both, base * CI_MULTIPLIER * COVERAGE_MULTIPLIER);
}

/// Map a task [`JoinError`] into a concise diagnostic message.
///
/// ```ignore
/// let handle = tokio::spawn(async {});
/// handle.abort();
/// let err = handle.await.unwrap_err();
/// assert_eq!(join_err("worker", err), "worker task cancelled");
/// ```
pub(crate) fn join_err(name: &str, e: JoinError) -> String {
    if e.is_panic() {
        format!("{name} task panicked")
    } else if e.is_cancelled() {
        format!("{name} task cancelled")
    } else {
        format!("{name} task failed: {e}")
    }
}

#[derive(Debug, Clone)]
enum JoinScenario {
    Cancelled,
    Panicked,
}

#[rstest]
#[case::cancelled(
    JoinScenario::Cancelled,
    "failed to join cancelled task",
    "worker task cancelled"
)]
#[case::panicked(
    JoinScenario::Panicked,
    "failed to join panicked task",
    "worker task panicked"
)]
#[tokio::test]
async fn join_err_maps_panic_and_cancel(
    #[case] scenario: JoinScenario,
    #[case] join_msg: &str,
    #[case] expected: &str,
) {
    let handle = match scenario {
        JoinScenario::Cancelled => {
            let h = tokio::spawn(async {
                tokio::task::yield_now().await;
            });
            h.abort();
            h
        }
        JoinScenario::Panicked => tokio::spawn(async { panic!("boom") }),
    };
    let err = handle.await.expect_err(join_msg);
    assert_eq!(join_err("worker", err), expected);
}
