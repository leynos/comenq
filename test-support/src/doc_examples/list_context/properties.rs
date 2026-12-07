//! Property tests for list-marker columns and list-context block state.
//!
//! The fixed examples in `tests.rs` show representative lines; these
//! properties generate whitespace runs, ordered-marker digit counts, and short
//! line sequences so the column arithmetic and the context transitions are
//! exercised across the input space.

use proptest::prelude::*;

use super::ListContext;
use super::markers::list_markers;

/// Advance a column over spaces and tabs using four-column tab stops.
fn tab_stop(mut column: usize, text: &str) -> usize {
    for character in text.chars() {
        column += match character {
            ' ' => 1,
            '\t' => 4 - column % 4,
            _ => 0,
        };
    }
    column
}

/// Generate one line representative of the block kinds the context tracks.
fn generated_line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("- item".to_owned()),
        Just("    indented".to_owned()),
        Just("    ```".to_owned()),
        "[a-z]{0,6}".prop_map(String::from),
    ]
}

proptest! {
    #[test]
    fn marker_content_column_uses_four_column_tabs(leading in "[ \t]{0,12}") {
        let line = format!("{leading}- x");
        let markers = list_markers(&line);
        prop_assert_eq!(markers.len(), 1);
        // The marker occupies one column and the separator space one more.
        let expected = tab_stop(0, &leading) + 2;
        prop_assert_eq!(markers[0].content_column, expected);
    }

    #[test]
    fn wide_separator_has_content_without_nesting(extra in 5usize..=12) {
        let line = format!("-{}x", " ".repeat(extra));
        let markers = list_markers(&line);
        prop_assert_eq!(markers.len(), 1);
        prop_assert!(markers[0].has_content);
        // Excess indentation resets the content column to just after the marker.
        prop_assert_eq!(markers[0].content_column, 2);
    }

    #[test]
    fn ordered_marker_digit_cap(
        digits in "[0-9]{1,12}",
        delimiter in prop_oneof![Just('.'), Just(')')],
    ) {
        let line = format!("{digits}{delimiter} x");
        let markers = list_markers(&line);
        if digits.len() <= 9 {
            prop_assert_eq!(markers.len(), 1);
            let value: u32 = digits.parse().expect("nine digits fit in u32");
            prop_assert_eq!(markers[0].start, Some(value));
        } else {
            prop_assert!(markers.is_empty());
        }
    }

    #[test]
    fn context_accepts_generated_line_sequences(
        lines in prop::collection::vec(generated_line(), 0..10),
    ) {
        let mut context = ListContext::default();
        for line in &lines {
            context.update(line);

            // Open items stay ordered outermost to innermost.
            prop_assert!(context.items.windows(2).all(|pair| pair[0] < pair[1]));

            // A fence at the innermost item's content column is rejected
            // exactly while that item is open.
            let innermost = context.items.last().copied();
            let fence = innermost.map(|column| format!("{}```", " ".repeat(column)));
            prop_assert_eq!(
                fence.is_some_and(|line| context.rejects_fence(&line)),
                innermost.is_some(),
            );

            // An ordered marker other than 1 may open only outside a paragraph.
            prop_assert_eq!(
                context.allows_container_fence("2. item"),
                !context.paragraph_open,
            );
        }
    }

    #[test]
    fn blank_then_unindented_text_closes_the_open_item(
        marker in prop_oneof![Just("- item"), Just("* item"), Just("1. item")],
    ) {
        let mut context = ListContext::default();
        context.update(marker);
        prop_assert_eq!(context.items.len(), 1);
        context.update("");
        prop_assert_eq!(context.items.len(), 1);
        context.update("text");
        prop_assert!(context.items.is_empty());
        prop_assert!(!context.rejects_fence("  ```"));
    }
}
