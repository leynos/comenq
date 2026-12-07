//! Generated round-trip checks for the guide's systemd environment decoder.
//!
//! Each case passes a generated queue path to the fixture's `systemctl` stub,
//! which encodes it as systemd prints an `Environment` value. The foreground
//! example then decodes the path through its own helpers, and the daemon stub
//! reports the value it received.

use proptest::prelude::*;
use std::path::Path;
use std::sync::OnceLock;
use test_support::doc_examples::parse;
use test_support::fixture_fs::read_file;
use tokio::runtime::Runtime;

use super::doc_examples_operational::{expected_invocations_with_queue, stub_invocations};
use super::doc_examples_support::{Fixture, run_operational_example_with_env};
use super::{USERS_GUIDE, foreground_run_example};

/// Runtime shared by the generated cases.
fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Runtime::new().expect("create test runtime"))
}

/// Generate a queue path containing the bytes systemd escapes.
fn queue_path() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just(' '),
            Just('$'),
            Just('\\'),
            Just('"'),
            Just('`'),
            Just('\n'),
            Just('\t'),
            Just('\u{1b}'),
            Just('\u{7f}'),
            Just('\u{1}'),
            Just('a'),
            Just('/'),
            Just('é'),
            Just('日'),
        ],
        1..24,
    )
    .prop_map(|characters| characters.into_iter().collect())
}

/// Generate a neighbouring assignment that cannot name the queue path.
fn assignment() -> impl Strategy<Value = String> {
    ("[A-Z][A-Z0-9_]{1,6}", "[a-z]{1,6}").prop_map(|(key, value)| format!("{key}={value}"))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn foreground_run_round_trips_generated_queue_paths(
        path in queue_path(),
        before in assignment(),
        after in assignment(),
    ) {
        let examples = parse(USERS_GUIDE).expect("guide parses");
        let example = foreground_run_example(&examples).expect("foreground example");
        let fixture = runtime().block_on(Fixture::new()).expect("fixture");
        let output = runtime()
            .block_on(run_operational_example_with_env(
                example,
                &fixture,
                &[
                    ("STUB_QUEUE_PATH", path.as_str()),
                    ("STUB_QUEUE_BEFORE", before.as_str()),
                    ("STUB_QUEUE_AFTER", after.as_str()),
                ],
            ))
            .expect("example runs");
        prop_assert!(
            output.status.success(),
            "example failed: {}",
            String::from_utf8_lossy(&output.stderr),
        );
        let log = read_file(&fixture.stub_log()).expect("stub log");
        let log = String::from_utf8(log).expect("stub log is UTF-8");
        prop_assert_eq!(
            stub_invocations(&log),
            expected_invocations_with_queue(
                example,
                fixture.root(),
                &fixture.home(),
                Path::new(&path),
            ),
        );
    }
}
