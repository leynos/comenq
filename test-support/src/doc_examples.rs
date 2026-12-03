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
        let trimmed = line.trim_start();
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
        let trimmed = line.trim();
        let mut characters = trimmed.chars();
        let length = characters
            .by_ref()
            .take_while(|character| *character == self.marker)
            .count();
        length >= self.length && characters.all(char::is_whitespace)
    }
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
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        let Some((example, next_index)) =
            parse_marked_example(&lines, index, line, &mut identifiers)?
        else {
            reject_stray_fence(line, index)?;
            index += 1;
            continue;
        };
        examples.push(example);
        index = next_index;
    }
    Ok(examples)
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
    if Fence::opening(line).is_some() {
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

    fn error_message(markdown: &str) -> String {
        match parse(markdown) {
            Ok(_) => panic!("expected the example contract to reject the document"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn parses_a_marked_example() {
        let markdown = concat!(
            "<!-- tested-example: demo -->\n",
            "```bash\n",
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
        assert_eq!(example.identifier, "demo");
        assert_eq!(example.language, "bash");
        assert_eq!(example.body, "true");
    }

    #[test]
    fn parses_a_tilde_fenced_example() {
        let markdown = concat!(
            "<!-- tested-example: demo -->\n",
            "~~~bash\n",
            "true\n",
            "~~~\n",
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
        assert_eq!(example.body, "true");
    }

    #[test]
    fn rejects_an_unmarked_tilde_fence() {
        assert!(error_message("~~~bash\ntrue\n~~~\n").contains("no tested-example marker"));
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
    fn rejects_an_unmarked_fence() {
        assert!(error_message("```bash\ntrue\n```\n").contains("no tested-example marker"));
    }

    #[test]
    fn rejects_an_unterminated_fence() {
        assert!(
            error_message("<!-- tested-example: demo -->\n```bash\ntrue\n")
                .contains("not terminated")
        );
    }

    #[test]
    fn rejects_a_duplicate_identifier() {
        let markdown = concat!(
            "<!-- tested-example: demo -->\n",
            "```bash\n",
            "true\n",
            "```\n",
            "<!-- tested-example: demo -->\n",
            "```bash\n",
            "true\n",
            "```\n",
        );
        assert!(error_message(markdown).contains("duplicate identifier 'demo'"));
    }

    #[test]
    fn rejects_an_empty_identifier() {
        assert!(
            error_message("<!-- tested-example:  -->\n```bash\ntrue\n```\n")
                .contains("marker has no identifier")
        );
    }

    #[test]
    fn rejects_a_fence_without_a_language() {
        assert!(
            error_message("<!-- tested-example: demo -->\n```\ntrue\n```\n")
                .contains("fence has no language identifier")
        );
    }

    #[test]
    fn rejects_a_marker_without_a_fence() {
        assert!(
            error_message("<!-- tested-example: demo -->\n")
                .contains("marker is not followed by a fence")
        );
    }

    #[test]
    fn rejects_a_malformed_marker() {
        assert!(
            error_message("<!-- tested-example: demo-->\n```bash\ntrue\n```\n")
                .contains("malformed tested-example marker")
        );
    }
}
