//! Load and validate examples marked in user-facing Markdown.
//!
//! A user-facing document marks each fenced block with an HTML comment such as
//! `<!-- tested-example: install-packages -->` on the line immediately before
//! the opening fence. [`parse`] enforces that contract and returns the examples
//! so tests can exercise the shipped text instead of a copied fixture.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;

use self::fence::{Fence, container_fence, fence_body, leading_spaces, split_quote};
use self::list_context::ListContext;

const MARKER_PREFIX: &str = "<!-- tested-example: ";
const MARKER_SUFFIX: &str = " -->";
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
    let mut context = ListContext::default();
    let mut quote_context = ListContext::default();
    let mut quote_depth = 0;
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        let (depth, content) = split_quote(line);
        let active = if depth == 0 {
            context.update(line);
            &context
        } else {
            // A block quote only closes the items it does not sit inside.
            context.ends_block(leading_spaces(line));
            if depth != quote_depth {
                quote_context = ListContext::default();
            }
            quote_context.update(&content);
            &quote_context
        };
        quote_depth = depth;
        let Some((example, next_index)) =
            parse_marked_example(&lines, index, line, &mut identifiers)?
        else {
            reject_unmarked_example(line, &content, index, active)?;
            index += 1;
            continue;
        };
        examples.push(example);
        index = next_index;
    }
    Ok(examples)
}

/// Reject an unmarked fence, including a list continuation line.
fn reject_unmarked_example(
    line: &str,
    content: &str,
    index: usize,
    context: &ListContext,
) -> Result<(), DocExampleError> {
    reject_stray_fence(line, index)?;
    if context.rejects_fence(content) {
        return Err(DocExampleError::new(
            index + 1,
            "fence has no tested-example marker",
        ));
    }
    Ok(())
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

mod fence;
mod list_context;
#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;
