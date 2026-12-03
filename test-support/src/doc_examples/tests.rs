//! Unit tests for the example contract.
//!
//! The rejection tables cover unmarked, unterminated, malformed, duplicate,
//! and empty examples, including fences in lists, block quotes, comments, and
//! Setext headings. The acceptance cases cover indented code, inline code
//! spans, and fence body extraction. Every case calls `super::parse`, the unit
//! under test; generated cases live in `properties.rs`.

use super::parse;
use rstest::rstest;

fn error_message(markdown: &str) -> String {
    match parse(markdown) {
        Ok(_) => panic!("expected the example contract to reject the document"),
        Err(error) => error.to_string(),
    }
}

#[rstest]
#[case("```", "```")]
#[case("~~~", "~~~")]
#[case("```", "````")]
#[case("```", "   ```")]
fn parses_a_marked_example(#[case] opener: &str, #[case] closer: &str) {
    let markdown = format!("<!-- tested-example: demo -->\n{opener}bash\ntrue\n{closer}\n");
    let examples = match parse(&markdown) {
        Ok(examples) => examples,
        Err(error) => panic!("expected a valid example: {error}"),
    };
    let example = match examples.first() {
        Some(example) => example,
        None => panic!("expected one example"),
    };
    assert_eq!(example.identifier, "demo");
    assert_eq!(example.language, "bash");
    assert_eq!(example.body, "true");
}

#[rstest]
#[case("```bash\ntrue\n```\n", "no tested-example marker")]
#[case("~~~bash\ntrue\n~~~\n", "no tested-example marker")]
#[case("<!-- tested-example: demo -->\n```bash\ntrue\n", "not terminated")]
#[case(
    concat!(
        "<!-- tested-example: demo -->\n",
        "```bash\n",
        "true\n",
        "```\n",
        "<!-- tested-example: demo -->\n",
        "```bash\n",
        "true\n",
        "```\n",
    ),
    "duplicate identifier 'demo'"
)]
#[case(
    "<!-- tested-example:  -->\n```bash\ntrue\n```\n",
    "marker has no identifier"
)]
#[case(
    "<!-- tested-example:   -->\n```bash\ntrue\n```\n",
    "marker has no identifier"
)]
#[case(
    concat!(
        "<!-- tested-example: demo -->\n",
        "```bash\n",
        "true\n",
        "```\n",
        "<!-- tested-example:  demo -->\n",
        "```bash\n",
        "true\n",
        "```\n",
    ),
    "duplicate identifier 'demo'"
)]
#[case(
    "<!-- tested-example: demo -->\n```\ntrue\n```\n",
    "fence has no language identifier"
)]
#[case("<!-- tested-example: demo -->\n", "marker is not followed by a fence")]
#[case(
    "<!-- tested-example: demo-->\n```bash\ntrue\n```\n",
    "malformed tested-example marker"
)]
#[case(
    "<!-- tested-example: demo -->\n```bash\ntrue\n```x\n",
    "not terminated"
)]
#[case(
    "<!-- tested-example: demo -->\n```bash\ntrue\n    ```\n",
    "not terminated"
)]
#[case("> ~~~bash\n> true\n> ~~~\n", "no tested-example marker")]
#[case("1. ~~~bash\n   true\n   ~~~\n", "no tested-example marker")]
#[case(
    "- item\n\n    ```bash\n    true\n    ```\n",
    "no tested-example marker"
)]
#[case(
    "- item\n\n    > ```bash\n    > true\n    > ```\n",
    "no tested-example marker"
)]
#[case("-\n    ~~~bash\n    true\n    ~~~\n", "no tested-example marker")]
#[case("1.\n    ~~~bash\n    true\n    ~~~\n", "no tested-example marker")]
#[case("- item\n\n\t```bash\n\ttrue\n\t```\n", "no tested-example marker")]
#[case(
    "- item\ncontinuation\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "-\titem\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "1.\titem\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- item\n  # Heading\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- outer\n    - inner\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- outer\n    - inner\n\n      ~~~bash\n      true\n      ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- outer\n    - inner\n\n      Paragraph.\n\n      ~~~bash\n      true\n      ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- item\n  ***\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "> - item\n>\n>     ~~~bash\n>     true\n>     ~~~\n",
    "no tested-example marker"
)]
#[case(
    " > - item\n >\n >     ~~~bash\n >     true\n >     ~~~\n",
    "no tested-example marker"
)]
#[case("-    \n    ~~~bash\n    true\n    ~~~\n", "no tested-example marker")]
#[case(
    "<!-- tested-example: demo -->\n~~~bash\ntrue\n~~~\u{a0}\nfalse\n",
    "not terminated"
)]
#[case(
    "123456789. ~~~bash\n           true\n           ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- item\n  > quote\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(">\t~~~bash\n>\ttrue\n>\t~~~\n", "no tested-example marker")]
#[case("> \t~~~bash\n> \ttrue\n> \t~~~\n", "no tested-example marker")]
#[case(
    "Paragraph.\n1. item\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case(
    "- - item\n\n      ~~~bash\n      true\n      ~~~\n",
    "no tested-example marker"
)]
#[case(
    "> - item\n>   > nested quote\n>\n>     ~~~bash\n>     true\n>     ~~~\n",
    "no tested-example marker"
)]
#[case("2. ~~~bash\n   true\n   ~~~\n", "no tested-example marker")]
#[case("2. ~~~bash\n", "no tested-example marker")]
#[case(
    "Title\n=====\n2. item\n\n    ~~~bash\n    true\n    ~~~\n",
    "no tested-example marker"
)]
#[case("<!-- tested-example: demo\n-->\n", "malformed tested-example marker")]
#[case("    <!--\n~~~bash\ntrue\n~~~\n-->\n", "no tested-example marker")]
#[case(
    "- # Heading\n  2. item\n\n      ~~~bash\n      true\n      ~~~\n",
    "no tested-example marker"
)]
#[case("> <!--\n\n```bash\ntrue\n```\n", "no tested-example marker")]
fn rejects_invalid_examples(#[case] markdown: &str, #[case] diagnostic: &str) {
    assert!(error_message(markdown).contains(diagnostic));
}

#[rstest]
#[case("    ```bash\n    true\n    ```\n")]
#[case("    - item\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- item\n\nParagraph.\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- item\n# Heading\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- item\n***\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- item\n> quote\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- item\n\n      ~~~bash\n      true\n      ~~~\n")]
#[case("- outer\n    - inner\n\n          ~~~bash\n          true\n          ~~~\n")]
#[case("- outer\n    - inner\n\n    Paragraph.\n\n      ~~~bash\n      true\n      ~~~\n")]
#[case(">     ~~~bash\n>     true\n>     ~~~\n")]
#[case("> - item\n\n>     ~~~bash\n>     true\n>     ~~~\n")]
#[case("> <!--\n> ~~~bash\n> true\n> ~~~\n> -->\n")]
#[case("> > - item\n> # Heading\n> >     ~~~bash\n> >     true\n> >     ~~~\n")]
#[case("-\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("-word\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("1234567890. ~~~bash\ntrue\n")]
#[case("Paragraph.\n2. item\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- item\n---\n\n    ~~~bash\n    true\n    ~~~\n")]
#[case("- outer\n    - inner\n    ***\n\n      ~~~bash\n      true\n      ~~~\n")]
#[case("Paragraph.\n2. ~~~bash\n")]
#[case("-     - item\n\n      ~~~bash\n      true\n      ~~~\n")]
fn ignores_indented_code_blocks_without_a_list(#[case] markdown: &str) {
    let examples = match parse(markdown) {
        Ok(examples) => examples,
        Err(error) => panic!("expected an indented code block: {error}"),
    };
    assert!(examples.is_empty());
}

#[test]
fn removes_the_opening_fence_indentation_from_bodies() {
    let markdown = concat!(
        "<!-- tested-example: demo -->\n",
        "  ```bash\n",
        "  true\n",
        "    indented\n",
        "  ```\n",
    );
    let examples = match parse(markdown) {
        Ok(examples) => examples,
        Err(error) => panic!("expected a valid example: {error}"),
    };
    let example = match examples.first() {
        Some(example) => example,
        None => panic!("expected one example"),
    };
    assert_eq!(example.body, "true\n  indented");
}

#[test]
fn matches_the_closing_fence_length() {
    let markdown = concat!(
        "<!-- tested-example: demo -->\n",
        "````bash\n",
        "```\n",
        "true\n",
        "````\n",
    );
    let examples = match parse(markdown) {
        Ok(examples) => examples,
        Err(error) => panic!("expected a valid example: {error}"),
    };
    let example = match examples.first() {
        Some(example) => example,
        None => panic!("expected one example"),
    };
    assert_eq!(example.body, "```\ntrue");
}

#[test]
fn ignores_fences_inside_multiline_comments() {
    let examples = match parse("<!--\n~~~bash\ntrue\n~~~\n-->\n") {
        Ok(examples) => examples,
        Err(error) => panic!("expected comment content: {error}"),
    };
    assert!(examples.is_empty());
}

#[test]
fn overlong_numeric_markers_are_ordinary_prose() {
    let examples = match parse("4294967296\n") {
        Ok(examples) => examples,
        Err(error) => panic!("expected ordinary prose: {error}"),
    };
    assert!(examples.is_empty());
}

#[test]
fn a_marked_example_closes_a_preceding_list_item() {
    let markdown = concat!(
        "- item\n",
        "<!-- tested-example: demo -->\n",
        "~~~bash\n",
        "true\n",
        "~~~\n",
        "\n",
        "    ~~~bash\n",
        "    true\n",
        "    ~~~\n",
    );
    let examples = match parse(markdown) {
        Ok(examples) => examples,
        Err(error) => panic!("expected a valid example: {error}"),
    };
    assert_eq!(examples.len(), 1);
}

#[test]
fn ignores_inline_backtick_spans() {
    let examples = match parse("``` `comenq list` ```\n") {
        Ok(examples) => examples,
        Err(error) => panic!("expected inline code: {error}"),
    };
    assert!(examples.is_empty());
}

#[test]
fn uses_the_first_info_string_word_as_the_language() {
    let markdown = concat!(
        "<!-- tested-example: demo -->\n",
        "```bash title=demo\n",
        "true\n",
        "```\n",
    );
    let examples = match parse(markdown) {
        Ok(examples) => examples,
        Err(error) => panic!("expected a valid example: {error}"),
    };
    let example = match examples.first() {
        Some(example) => example,
        None => panic!("expected one example"),
    };
    assert_eq!(example.language, "bash");
}
