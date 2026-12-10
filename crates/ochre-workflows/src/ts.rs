//! TypeScript to JavaScript: strips types only (T3 runs files with Node's type stripping).

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use std::path::Path;

/// Strips the types from a `.ts` file. Errors name the first problem.
pub fn strip_types(name: &str, source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let path = Path::new(name);
    let shown = path
        .file_name()
        .map_or_else(|| name.to_owned(), |n| n.to_string_lossy().into_owned());
    let source_type = SourceType::ts().with_module(true);
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if let Some(first) = parsed.diagnostics.first() {
        return Err(format!("{shown}: {first}"));
    }
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().build(&program);
    let scoping = semantic.semantic.into_scoping();
    let options = TransformOptions::default();
    let out =
        Transformer::new(&allocator, path, &options).build_with_scoping(scoping, &mut program);
    if let Some(first) = out.diagnostics.first() {
        return Err(format!("{shown}: {first}"));
    }
    Ok(Codegen::new().build(&program).code)
}
