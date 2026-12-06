//! Load and validate examples marked in user-facing Markdown.
//!
//! A user-facing document marks each fenced block with an HTML comment such as
//! `<!-- tested-example: install-packages -->` on the line immediately before
//! the opening fence. [`parse`] enforces that contract and returns the examples
//! so tests can exercise the shipped text instead of a copied fixture.
//!
//! The `fence` submodule recognises fences and their containers, the
//! `list_context` submodule decides whether a fence belongs to an open list
//! item, and this module owns the marker contract, the public [`DocExample`]
//! and [`DocExampleError`] types, and the line-by-line [`parse`] loop.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;

mod fence;
mod list_context;
#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;

use self::fence::{
    Fence, MAX_BLOCK_INDENT, container_fence, fence_body, leading_spaces, split_quote,
};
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
    let mut state = ParseState::default();
    let mut in_comment = false;
    let mut comment_depth = 0;
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        let (depth, content) = split_quote(line);
        if in_comment && depth < comment_depth {
            in_comment = false;
        }
        match comment_action(&content, &mut in_comment) {
            CommentAction::Inside => {
                index += 1;
                continue;
            }
            CommentAction::Opened => {
                state.update(depth, line, &content);
                comment_depth = depth;
                index += 1;
                continue;
            }
            CommentAction::Malformed => {
                return Err(DocExampleError::new(
                    index + 1,
                    "malformed tested-example marker",
                ));
            }
            CommentAction::Process => {}
        }
        let allow_container = state.allows_container(depth, line, &content);
        state.update(depth, line, &content);
        let Some((example, next_index)) =
            parse_marked_example(&lines, index, line, &mut identifiers)?
        else {
            reject_unmarked_example(line, &content, index, &state, depth, allow_container)?;
            index += 1;
            continue;
        };
        examples.push(example);
        index = next_index;
    }
    Ok(examples)
}

/// Report whether container content opens a multiline HTML comment.
fn opens_comment(content: &str) -> bool {
    leading_spaces(content) <= MAX_BLOCK_INDENT && is_unclosed_comment(content.trim_start())
}

/// Report whether a trimmed line starts an HTML comment it does not close.
fn is_unclosed_comment(trimmed: &str) -> bool {
    trimmed.starts_with("<!--") && !trimmed.contains("-->")
}

/// How a line interacts with a multiline HTML comment.
enum CommentAction {
    /// The line is inside the open comment.
    Inside,
    /// The line opens a multiline comment.
    Opened,
    /// The line starts a malformed tested-example marker.
    Malformed,
    /// The line is ordinary Markdown.
    Process,
}

/// Classify container content against the current multiline-comment state.
fn comment_action(content: &str, in_comment: &mut bool) -> CommentAction {
    if *in_comment {
        *in_comment = !content.contains("-->");
        return CommentAction::Inside;
    }
    if !opens_comment(content) {
        return CommentAction::Process;
    }
    if content.trim_start().starts_with("<!-- tested-example:") {
        return CommentAction::Malformed;
    }
    *in_comment = true;
    CommentAction::Opened
}

/// Block state for the document and each open block-quote depth.
#[derive(Debug, Default)]
struct ParseState {
    /// Context for top-level blocks.
    context: ListContext,
    /// Contexts for open block quotes, outermost first.
    quotes: Vec<ListContext>,
}

impl ParseState {
    /// Report whether a container fence on this line may be recognized.
    fn allows_container(&self, depth: usize, line: &str, content: &str) -> bool {
        if depth == 0 {
            return self.context.allows_container_fence(line);
        }
        match self.quotes.get(depth - 1) {
            Some(quoted) => quoted.allows_container_fence(content),
            None => true,
        }
    }

    /// Update the context for this line's block-quote depth.
    fn update(&mut self, depth: usize, line: &str, content: &str) {
        if depth == 0 {
            // An unquoted line closes every open block quote.
            self.quotes.clear();
            self.context.update(line);
            return;
        }
        // A block quote only closes the items it does not sit inside.
        self.context.ends_block(leading_spaces(line));
        self.quotes.truncate(depth);
        while self.quotes.len() < depth {
            self.quotes.push(ListContext::default());
        }
        if let Some(quoted) = self.quotes.get_mut(depth - 1) {
            quoted.update(content);
        }
    }

    /// Report whether the line is an unmarked fence at this depth.
    fn rejects_fence(&self, depth: usize, content: &str) -> bool {
        if depth == 0 {
            return self.context.rejects_fence(content);
        }
        match self.quotes.get(depth - 1) {
            Some(quoted) => quoted.rejects_fence(content),
            None => false,
        }
    }
}

/// Reject an unmarked fence, including a list continuation line.
fn reject_unmarked_example(
    line: &str,
    content: &str,
    index: usize,
    state: &ParseState,
    depth: usize,
    allow_container: bool,
) -> Result<(), DocExampleError> {
    reject_stray_fence(line, index, allow_container)?;
    if state.rejects_fence(depth, content) {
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

/// Report whether `line` carries a fence with no preceding example marker.
fn is_stray_fence(line: &str, allow_container: bool) -> bool {
    if Fence::opening(line).is_some() {
        return true;
    }
    allow_container && container_fence(line)
}

/// Reject a fence or malformed marker that has no preceding example marker.
fn reject_stray_fence(
    line: &str,
    index: usize,
    allow_container: bool,
) -> Result<(), DocExampleError> {
    if is_stray_fence(line, allow_container) {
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
