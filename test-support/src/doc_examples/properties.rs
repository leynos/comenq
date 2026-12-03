//! Property tests for the documented-example parser.

use proptest::prelude::*;

use super::parse;

proptest! {
    #[test]
    fn marked_examples_round_trip(
        marker in prop_oneof![Just('`'), Just('~')],
        length in 3usize..10,
        language in "[a-z][a-z0-9-]{0,8}",
        body in "[a-z ]{0,40}",
    ) {
        let fence: String = std::iter::repeat(marker).take(length).collect();
        let markdown = format!(
            "<!-- tested-example: demo -->\n{fence}{language}\n{body}\n{fence}\n"
        );
        let examples = parse(&markdown).expect("valid example");
        prop_assert_eq!(examples.len(), 1);
        let example = examples.first().expect("one example");
        prop_assert_eq!(example.identifier.as_str(), "demo");
        prop_assert_eq!(example.language.as_str(), language.as_str());
        prop_assert_eq!(example.body.as_str(), body.as_str());
    }

    #[test]
    fn unmarked_fences_are_rejected(
        marker in prop_oneof![Just('`'), Just('~')],
        length in 3usize..10,
        language in "[a-z][a-z0-9-]{0,8}",
    ) {
        let fence: String = std::iter::repeat(marker).take(length).collect();
        let markdown = format!("{fence}{language}\ntrue\n{fence}\n");
        prop_assert!(parse(&markdown).is_err());
    }
}
