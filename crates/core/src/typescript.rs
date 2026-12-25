//! 把 TypeScript 去掉类型，得到可执行的 JS。不做类型检查。

use std::path::Path;

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};

/// 语法分析是递归的，畸形的源码能让栈溢出，所以只在沙箱的子进程里调用（`sandbox::strip_types`）。
pub(crate) fn strip_types(name: &str, source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let file = format!("{name}.ts");
    let parsed = Parser::new(&allocator, source, SourceType::ts().with_module(true)).parse();
    let fail = |errors: Vec<String>| Err(format!("有语法错误：\n{}", errors.join("\n")));
    let render =
        |d: oxc_diagnostics::OxcDiagnostic| format!("{:?}", d.with_source_code(source.to_string()));
    if !parsed.diagnostics.is_empty() {
        return fail(parsed.diagnostics.into_iter().map(render).collect());
    }
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new()
        .with_excess_capacity(2.0)
        .with_enum_eval(true)
        .build(&program);
    if !semantic.diagnostics.is_empty() {
        return fail(semantic.diagnostics.into_iter().map(render).collect());
    }
    let options = TransformOptions::default();
    let done = Transformer::new(&allocator, Path::new(&file), &options)
        .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    if !done.diagnostics.is_empty() {
        return fail(done.diagnostics.into_iter().map(render).collect());
    }
    Ok(Codegen::new().build(&program).code)
}
