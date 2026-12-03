//! Property tests for the documented-example parser.
//!
//! The properties cover marker round trips, closing-fence length control,
//! duplicate identifiers, and unmarked fences. Each runs against
//! `super::parse`, complementing the `rstest` cases in `tests.rs`.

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
        let fence: String = std::iter::repeat_n(marker, length).collect();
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
    fn closing_run_length_controls_the_body(
        marker in prop_oneof![Just('`'), Just('~')],
        opening in 3usize..10,
        closing in 1usize..12,
    ) {
        let open: String = std::iter::repeat_n(marker, opening).collect();
        let run: String = std::iter::repeat_n(marker, closing).collect();
        let tail = if closing >= opening { "" } else { open.as_str() };
        let markdown = format!(
            "<!-- tested-example: demo -->\n{open}bash\n{run}\ntrue\n{tail}\n"
        );
        let examples = parse(&markdown).expect("valid example");
        prop_assert_eq!(examples.len(), 1);
        let body = examples.first().expect("one example").body.as_str();
        if closing >= opening {
            prop_assert_eq!(body, "");
        } else {
            let expected = format!("{run}\ntrue");
            prop_assert_eq!(body, expected.as_str());
        }
    }

    #[test]
    fn duplicate_identifiers_are_rejected(id in "[a-z]{1,8}") {
        let markdown = format!(
            "<!-- tested-example: {id} -->\n```bash\ntrue\n```\n\
             <!-- tested-example:  {id}  -->\n```bash\ntrue\n```\n"
        );
        match parse(&markdown) {
            Ok(_) => prop_assert!(false, "expected duplicate identifier rejection"),
            Err(error) => prop_assert!(error.to_string().contains("duplicate identifier")),
        }
    }

    #[test]
    fn unmarked_fences_are_rejected(
        marker in prop_oneof![Just('`'), Just('~')],
        length in 3usize..10,
        language in "[a-z][a-z0-9-]{0,8}",
    ) {
        let fence: String = std::iter::repeat_n(marker, length).collect();
        let markdown = format!("{fence}{language}\ntrue\n{fence}\n");
        prop_assert!(parse(&markdown).is_err());
    }
}
