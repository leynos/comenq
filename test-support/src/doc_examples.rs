//! Load and validate examples marked in user-facing Markdown.
//!
//! A user-facing document marks each fenced block with an HTML comment such as
//! `<!-- tested-example: install-packages -->` on the line immediately before
//! the opening fence. [`parse`] enforces that contract and returns the examples
//! so tests can exercise the shipped text instead of a copied fixture.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;

use self::list_context::ListContext;

const MARKER_PREFIX: &str = "<!-- tested-example: ";
const MARKER_SUFFIX: &str = " -->";
/// Minimum number of marker characters in a fenced block.
const MIN_FENCE_LENGTH: usize = 3;
/// Maximum leading indentation, in columns, for a Markdown block marker.
const MAX_BLOCK_INDENT: usize = 3;

/// The marker character, run length, and indentation of a fenced block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fence {
    /// The fence marker, either a backtick or a tilde.
    marker: char,
    /// Number of marker characters in the opening fence.
    length: usize,
    /// Leading spaces before the opening fence.
    indent: usize,
}

impl Fence {
    /// Parse an opening fence and return it with its language identifier.
    fn opening(line: &str) -> Option<(Self, &str)> {
        let indent = leading_spaces(line);
        let trimmed = fence_line(line)?;
        let marker = trimmed.chars().next()?;
        if marker != '`' && marker != '~' {
            return None;
        }
        let length = trimmed.chars().take_while(|ch| *ch == marker).count();
        if length < MIN_FENCE_LENGTH {
            return None;
        }
        let info = trimmed.get(length..)?;
        if marker == '`' && info.contains('`') {
            return None;
        }
        let language = info.split_whitespace().next().unwrap_or_default();
        Some((
            Self {
                marker,
                length,
                indent,
            },
            language,
        ))
    }

    /// Report whether `line` closes this fence.
    fn closes(self, line: &str) -> bool {
        let Some(trimmed) = fence_line(line) else {
            return false;
        };
        let trimmed = trimmed.trim_end_matches([' ', '\t'].as_slice());
        let marker_run = self.marker.to_string().repeat(self.length);
        let Some(remainder) = trimmed.strip_prefix(&marker_run) else {
            return false;
        };
        remainder
            .trim_start_matches(self.marker)
            .chars()
            .all(|character| character == ' ' || character == '\t')
    }
}

/// Count leading spaces.
fn leading_spaces(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

/// Return a fence line after at most three leading spaces.
fn fence_line(line: &str) -> Option<&str> {
    let indent = leading_spaces(line);
    if indent > MAX_BLOCK_INDENT {
        return None;
    }
    line.get(indent..)
}

/// Remove up to `indent` leading spaces from a fenced block body line.
fn strip_fence_indent(line: &str, indent: usize) -> &str {
    let removable = leading_spaces(line).min(indent);
    line.get(removable..).unwrap_or(line)
}

/// Report whether a line opens a fence inside a Markdown container.
fn container_fence(line: &str) -> bool {
    let Some(mut rest) = fence_line(line) else {
        return false;
    };
    let mut stripped = false;
    loop {
        let indent = leading_spaces(rest);
        if indent > MAX_BLOCK_INDENT {
            break;
        }
        let Some(candidate) = rest.get(indent..) else {
            break;
        };
        let next = strip_quote(candidate).or_else(|| strip_list_marker(candidate));
        let Some(after) = next else {
            break;
        };
        rest = after;
        stripped = true;
    }
    stripped && Fence::opening(rest).is_some()
}

/// Strip one block-quote marker and its optional space or tab.
fn strip_quote(line: &str) -> Option<&str> {
    let after = line.strip_prefix('>')?;
    Some(
        after
            .strip_prefix(' ')
            .or_else(|| after.strip_prefix('\t'))
            .unwrap_or(after),
    )
}

/// Strip one unordered or ordered list marker and its following separator.
fn strip_list_marker(line: &str) -> Option<&str> {
    let mut characters = line.chars();
    let first = characters.next()?;
    if matches!(first, '-' | '*' | '+') {
        let rest = line.get(1..)?;
        return if rest.is_empty() {
            Some("")
        } else {
            strip_marker_separator(rest)
        };
    }
    if !first.is_ascii_digit() {
        return None;
    }
    let digits = line.chars().take_while(|ch| ch.is_ascii_digit()).count();
    if digits > 9 {
        return None;
    }
    let rest = line.get(digits..)?;
    let after_marker = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))?;
    if after_marker.is_empty() {
        return Some("");
    }
    strip_marker_separator(after_marker)
}

/// Strip the mandatory space or tab after a list marker.
fn strip_marker_separator(rest: &str) -> Option<&str> {
    rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))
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
            quote_context.update(content);
            &quote_context
        };
        quote_depth = depth;
        let Some((example, next_index)) =
            parse_marked_example(&lines, index, line, &mut identifiers)?
        else {
            reject_unmarked_example(line, content, index, active)?;
            index += 1;
            continue;
        };
        examples.push(example);
        index = next_index;
    }
    Ok(examples)
}

/// Split a line into its block-quote depth and inner content.
fn split_quote(line: &str) -> (usize, &str) {
    let mut depth = 0;
    let mut rest = line;
    loop {
        let indent = leading_spaces(rest);
        if indent > MAX_BLOCK_INDENT {
            break;
        }
        let Some(candidate) = rest.get(indent..) else {
            break;
        };
        let Some(after) = strip_quote(candidate) else {
            break;
        };
        depth += 1;
        rest = after;
    }
    (depth, rest)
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
        body_lines.push(strip_fence_indent(line, fence.indent));
        index += 1;
    }
    Err(DocExampleError::new(
        fence_index + 1,
        "fence is not terminated",
    ))
}

mod list_context;
#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;
