# Adaptive timeouts for asynchronous tests

Fixed timeouts often cause flaky tests, particularly on slower machines, under
coverage instrumentation, or in continuous integration environments. To address
this, the `comenqd` integration tests share timeout helpers from
`crates/comenqd/tests/util/mod.rs`. The `daemon` harness (with `test-support`
enabled) and the `retry_helper` harness include the module with `mod util;`.
Tunable constants expose the multipliers and bounds, allowing projects to tweak
behaviour without touching call sites. Constants: `MIN_TIMEOUT_SECS`,
`MAX_TIMEOUT_SECS`, `DEBUG_MULTIPLIER`, `COVERAGE_MULTIPLIER`, `CI_MULTIPLIER`,
and `PROGRESSIVE_RETRY_PERCENTS`.

`TimeoutConfig` pairs a base timeout with a `TestComplexity` class. The class
scales the base timeout: `Simple` is 1×, `Moderate` is 2× and `Complex` is 3×.
Debug builds, coverage and continuous integration each apply their own
multiplier, and the result is clamped to `MIN_TIMEOUT_SECS` and
`MAX_TIMEOUT_SECS`.

The `timeout_with_retries` helper executes an operation with a progressively
increasing timeout. By default, it retries with 50%, 100%, and 150% of the
calculated timeout, offering clearer diagnostics while avoiding spurious
failures from transient delays.

Note: coverage scaling activates when the environment variable
`LLVM_PROFILE_FILE` is set.

Note: CI scaling activates when the environment variable `CI` is set.

```rust
mod util;

use util::{TestComplexity, TimeoutConfig, timeout_with_retries};

#[tokio::test]
async fn worker_timeout() {
    let config = TimeoutConfig::new(10, TestComplexity::Simple)
        .with_ci(false)
        .with_coverage(false);

    timeout_with_retries(config, "worker join", || async { Ok(()) })
        .await
        .expect("worker completed");
}
```

By centralizing these rules, the tests remain concise yet adapt to differing
runtime conditions.
