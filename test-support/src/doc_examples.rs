//! Load and validate examples marked in user-facing Markdown.
//!
//! A user-facing document marks each fenced block with an HTML comment such as
//! `<!-- tested-example: install-packages -->` on the line immediately before
//! the opening fence. [`parse`] enforces that contract and returns the examples
//! so tests can exercise the shipped text instead of a copied fixture.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;

const MARKER_PREFIX: &str = "<!-- tested-example: ";
const MARKER_SUFFIX: &str = " -->";
/// Minimum number of marker characters in a fenced block.
const MIN_FENCE_LENGTH: usize = 3;

/// The marker character and run length of a fenced block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fence {
    /// The fence marker, either a backtick or a tilde.
    marker: char,
    /// Number of marker characters in the opening fence.
    length: usize,
}

impl Fence {
    /// Parse an opening fence and return it with its language identifier.
    fn opening(line: &str) -> Option<(Self, &str)> {
        let trimmed = fence_line(line)?;
        let marker = trimmed.chars().next()?;
        if marker != '`' && marker != '~' {
            return None;
        }
        let length = trimmed.chars().take_while(|ch| *ch == marker).count();
        if length < MIN_FENCE_LENGTH {
            return None;
        }
        let language = trimmed.get(length..)?.trim();
        Some((Self { marker, length }, language))
    }

    /// Report whether `line` closes this fence.
    fn closes(self, line: &str) -> bool {
        let Some(trimmed) = fence_line(line) else {
            return false;
        };
        let trimmed = trimmed.trim_end();
        let marker_run = self.marker.to_string().repeat(self.length);
        let Some(remainder) = trimmed.strip_prefix(&marker_run) else {
            return false;
        };
        remainder
            .trim_start_matches(self.marker)
            .chars()
            .all(char::is_whitespace)
    }
}

/// Return a fence line after at most three leading spaces.
fn fence_line(line: &str) -> Option<&str> {
    let leading_spaces = line.chars().take_while(|ch| *ch == ' ').count();
    if leading_spaces > 3 {
        return None;
    }
    line.get(leading_spaces..)
}

/// Report whether a line opens a fence inside a Markdown container.
fn container_fence(line: &str) -> bool {
    let Some(mut rest) = fence_line(line) else {
        return false;
    };
    let mut stripped = false;
    loop {
        let next = strip_quote(rest).or_else(|| strip_list_marker(rest));
        let Some(after) = next else {
            break;
        };
        rest = after.trim_start();
        stripped = true;
    }
    stripped && Fence::opening(rest).is_some()
}

/// Strip one block-quote marker and its optional space.
fn strip_quote(line: &str) -> Option<&str> {
    let after = line.strip_prefix('>')?;
    Some(after.strip_prefix(' ').unwrap_or(after))
}

/// Strip one unordered or ordered list marker and its following space.
fn strip_list_marker(line: &str) -> Option<&str> {
    let mut characters = line.chars();
    let first = characters.next()?;
    if matches!(first, '-' | '*' | '+') {
        return line.get(1..)?.strip_prefix(' ');
    }
    if !first.is_ascii_digit() {
        return None;
    }
    let digits = line.chars().take_while(|ch| ch.is_ascii_digit()).count();
    let rest = line.get(digits..)?;
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}

/// One fenced example from a Markdown document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocExample {
    /// Stable identifier from the marker comment.
    pub identifier: String,
    /// Language identifier from the opening fence.
    pub language: String,
    /// Lines between the fences, joined with newlines.
    pub body: String,
}

/// Error returned when a document violates the example contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocExampleError {
    message: String,
}

impl DocExampleError {
    /// Build an error anchored to a one-based source line.
    fn new(line: usize, detail: impl Into<String>) -> Self {
        Self {
            message: format!("line {line}: {}", detail.into()),
        }
    }
}

impl fmt::Display for DocExampleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for DocExampleError {}

/// Extract every marked fenced example from `markdown`.
///
/// # Errors
///
/// Returns an error when a fence is unmarked or unterminated, when a marker is
/// not followed by a fence, when a fence has no language identifier, or when
/// two markers share an identifier.
///
/// # Examples
///
/// ```
/// use test_support::doc_examples::parse;
///
/// let markdown = concat!(
///     "<!-- tested-example: demo -->\n",
///     "```sh\n",
///     "true\n",
///     "```\n",
/// );
/// let examples = parse(markdown).expect("valid examples");
/// assert_eq!(examples.len(), 1);
/// assert_eq!(examples[0].identifier, "demo");
/// ```
pub fn parse(markdown: &str) -> Result<Vec<DocExample>, DocExampleError> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut examples = Vec::new();
    let mut identifiers = HashSet::new();
    let mut in_list = false;
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        update_list_context(line, &mut in_list);
        let Some((example, next_index)) =
            parse_marked_example(&lines, index, line, &mut identifiers)?
        else {
            reject_unmarked_example(line, index, in_list)?;
            index += 1;
            continue;
        };
        examples.push(example);
        index = next_index;
    }
    Ok(examples)
}

/// Track whether a list-item block is open at the current line.
fn update_list_context(line: &str, in_list: &mut bool) {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return;
    }
    if strip_list_marker(trimmed).is_some() {
        *in_list = true;
        return;
    }
    if line.len() == trimmed.len() {
        *in_list = false;
    }
}

/// Reject an unmarked fence, including a list continuation line.
fn reject_unmarked_example(line: &str, index: usize, in_list: bool) -> Result<(), DocExampleError> {
    reject_stray_fence(line, index)?;
    if in_list && indented_fence(line) {
        return Err(DocExampleError::new(
            index + 1,
            "fence has no tested-example marker",
        ));
    }
    Ok(())
}

/// Report whether a line is a fence indented into list-item content.
fn indented_fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    let indentation = line.len().saturating_sub(trimmed.len());
    indentation >= 4 && Fence::opening(trimmed).is_some()
}

/// Parse the marked example starting at `index`, if the line is a marker.
fn parse_marked_example(
    lines: &[&str],
    index: usize,
    line: &str,
    identifiers: &mut HashSet<String>,
) -> Result<Option<(DocExample, usize)>, DocExampleError> {
    let Some(identifier) = marker_identifier(line) else {
        return Ok(None);
    };
    if identifier.is_empty() {
        return Err(DocExampleError::new(index + 1, "marker has no identifier"));
    }
    let fence_index = index + 1;
    let fence_line = lines
        .get(fence_index)
        .ok_or_else(|| DocExampleError::new(index + 1, "marker is not followed by a fence"))?;
    let (fence, language) = Fence::opening(fence_line).ok_or_else(|| {
        DocExampleError::new(fence_index + 1, "marker is not followed by a fence")
    })?;
    if language.is_empty() {
        return Err(DocExampleError::new(
            fence_index + 1,
            "fence has no language identifier",
        ));
    }
    if !identifiers.insert(identifier.to_owned()) {
        return Err(DocExampleError::new(
            index + 1,
            format!("duplicate identifier '{identifier}'"),
        ));
    }
    let (body, next_index) = fence_body(lines, fence_index, fence)?;
    Ok(Some((
        DocExample {
            identifier: identifier.to_owned(),
            language: language.to_owned(),
            body,
        },
        next_index,
    )))
}

/// Reject a fence or malformed marker that has no preceding example marker.
fn reject_stray_fence(line: &str, index: usize) -> Result<(), DocExampleError> {
    if Fence::opening(line).is_some() || container_fence(line) {
        return Err(DocExampleError::new(
            index + 1,
            "fence has no tested-example marker",
        ));
    }
    if line.trim_start().starts_with("<!-- tested-example:") {
        return Err(DocExampleError::new(
            index + 1,
            "malformed tested-example marker",
        ));
    }
    Ok(())
}

/// Return the identifier from a marker comment, if the line is one.
fn marker_identifier(line: &str) -> Option<&str> {
    line.strip_prefix(MARKER_PREFIX)?
        .strip_suffix(MARKER_SUFFIX)
        .map(str::trim)
}

/// Collect the body of a fence and return it with the index after the closing
/// fence.
fn fence_body(
    lines: &[&str],
    fence_index: usize,
    fence: Fence,
) -> Result<(String, usize), DocExampleError> {
    let mut body_lines = Vec::new();
    let mut index = fence_index + 1;
    while let Some(line) = lines.get(index) {
        if fence.closes(line) {
            return Ok((body_lines.join("\n"), index + 1));
        }
        body_lines.push(*line);
        index += 1;
    }
    Err(DocExampleError::new(
        fence_index + 1,
        "fence is not terminated",
    ))
}

#[cfg(test)]
mod tests {
    //! Unit tests for the example contract.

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
    fn rejects_invalid_examples(#[case] markdown: &str, #[case] diagnostic: &str) {
        assert!(error_message(markdown).contains(diagnostic));
    }

    #[test]
    fn ignores_indented_code_blocks_without_a_list() {
        let examples = match parse("    ```bash\n    true\n    ```\n") {
            Ok(examples) => examples,
            Err(error) => panic!("expected an indented code block: {error}"),
        };
        assert!(examples.is_empty());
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
}
