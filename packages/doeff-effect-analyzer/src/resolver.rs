use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use doeff_indexer::python_syntax::source_and_module;
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::TextRange;

use crate::{source, SourceSpan, TargetKind};

#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    pub dotted_path: String,
    pub module: String,
    pub symbol: String,
    pub file_path: PathBuf,
    pub kind: TargetKind,
    pub definition_span: Option<SourceSpan>,
}

pub fn resolve(root: &Path, dotted_path: &str) -> Result<ResolvedTarget> {
    let dotted_path = dotted_path.trim();
    let (module, symbol) = dotted_path
        .rsplit_once('.')
        .context("expected dotted path in the form module.symbol")?;

    let file_path = resolve_module_file(root, module)?;

    let (source, module_ast) = source_and_module(&file_path)
        .with_context(|| format!("failed to read module '{module}'"))?;

    let mut resolved = None;
    for statement in &module_ast.body {
        if let Some(info) = classify_statement(statement, symbol, &source, &file_path) {
            resolved = Some(info);
            break;
        }
    }

    let Some((kind, span)) = resolved else {
        bail!("symbol '{symbol}' not found in module '{module}'");
    };

    Ok(ResolvedTarget {
        dotted_path: dotted_path.to_string(),
        module: module.to_string(),
        symbol: symbol.to_string(),
        file_path,
        kind,
        definition_span: Some(span),
    })
}

/// The file of `module`, or an error that tells where it was looked for.
pub fn resolve_module_file(root: &Path, module: &str) -> Result<PathBuf> {
    module_file(root, module).with_context(|| {
        format!(
            "could not resolve module file for '{module}' relative to root '{}'",
            root.display()
        )
    })
}

/// The file of `module` under `root`, or None when the module is not there (the standard library, an installed package).
pub fn module_file(root: &Path, module: &str) -> Option<PathBuf> {
    let module_path = module.replace('.', "/");
    [
        root.join(format!("{module_path}.py")),
        root.join(&module_path).join("__init__.py"),
    ]
    .into_iter()
    .find(|file| file.exists())
}

fn classify_statement(
    statement: &Stmt,
    symbol: &str,
    source: &str,
    file_path: &Path,
) -> Option<(TargetKind, SourceSpan)> {
    match statement {
        Stmt::FunctionDef(func) => {
            if func.name.as_str() != symbol {
                return None;
            }
            let kind = if func.decorator_list.iter().any(|d| is_do_decorator(&d.expression)) {
                TargetKind::KleisliProgram
            } else {
                TargetKind::Other
            };
            let span = span_from_range(func.range, source, file_path);
            Some((kind, span))
        }
        Stmt::Assign(assign) => {
            if !assign.targets.iter().any(|expr| is_symbol(expr, symbol)) {
                return None;
            }
            let kind = if matches!(assign.value.as_ref(), Expr::Call(_)) {
                TargetKind::ProgramValue
            } else {
                TargetKind::Other
            };
            let span = span_from_range(assign.range, source, file_path);
            Some((kind, span))
        }
        Stmt::AnnAssign(assign) => {
            if !is_symbol(&assign.target, symbol) {
                return None;
            }
            let kind = assign
                .value
                .as_deref()
                .map(|expr| matches!(expr, Expr::Call(_)))
                .map(|is_call| {
                    if is_call {
                        TargetKind::ProgramValue
                    } else {
                        TargetKind::Other
                    }
                })
                .unwrap_or(TargetKind::Other);
            let span = span_from_range(assign.range, source, file_path);
            Some((kind, span))
        }
        _ => None,
    }
}

fn is_symbol(expr: &Expr, symbol: &str) -> bool {
    match expr {
        Expr::Name(name) => name.id.as_str() == symbol,
        _ => false,
    }
}

fn is_do_decorator(expr: &Expr) -> bool {
    match expr {
        Expr::Name(name) => name.id.as_str() == "do",
        Expr::Attribute(attr) => attr.attr.as_str() == "do",
        Expr::Call(call) => is_do_decorator(&call.func),
        _ => false,
    }
}

fn span_from_range(
    range: TextRange,
    source: &str,
    file_path: &Path,
) -> SourceSpan {
    let start = usize::from(range.start());
    let (line, column) = source::line_col_at(source, start);
    SourceSpan {
        file: file_path.to_string_lossy().into_owned(),
        line,
        column,
    }
}
