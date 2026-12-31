//! What the fuzz targets share. The invariant they check: for any input the
//! compiler succeeds or reports diagnostics; it never panics, hangs or
//! overflows its stack.

pub mod mutate;

use paco_diag::Reporter;
use paco_span::FileId;
use paco_syntax::ast::Module;
use paco_syntax::lex::{Comment, lex_with_comments};
use paco_syntax::parse::parse_module;

/// The tree and the comments of a source without errors.
pub fn parse(source: &str) -> Option<(Module, Vec<Comment>)> {
    let mut reporter = Reporter::new();
    let (tokens, comments) = lex_with_comments(source, FileId::ROOT, &mut reporter);
    let module = parse_module(&tokens, &mut reporter).ok()?;
    (!reporter.has_errors()).then_some((module, comments))
}
