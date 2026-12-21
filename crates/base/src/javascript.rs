// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use indexmap::IndexMap;
use oxc_allocator::Allocator;
pub use oxc_ast::ast;
pub use oxc_span::{GetSpan, Span};
use oxc_ast::ast::{Statement, WithClauseKeyword};
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;

fn parse(source: &str) -> Option<Vec<String>> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs())
        .with_options(ParseOptions { parse_regular_expression: true, ..Default::default() })
        .parse();
    if parsed.fatal_error || !parsed.diagnostics.is_empty() {
        return None;
    }
    let program = parsed.program;
    let mut imports = Vec::new();
    for statement in &program.body {
        let clause = match statement {
            Statement::ImportDeclaration(import) => {
                if import.phase.is_some() {
                    return None;
                }
                imports.push(import.source.value.display().to_string());
                &import.with_clause
            }
            Statement::ExportAllDeclaration(export) => &export.with_clause,
            Statement::ExportFromDeclaration(export) => &export.with_clause,
            _ => continue,
        };
        if clause.as_ref().is_some_and(|attrs| attrs.keyword == WithClauseKeyword::Assert) {
            return None;
        }
    }
    SemanticBuilder::new_compiler().build(&program).diagnostics.is_empty().then_some(imports)
}

fn on_parser_stack<T: Send>(source: &str, run: impl FnOnce() -> T + Send) -> Option<T> {
    let stack = source.len().checked_mul(32 * 1024)?.max(2 * 1024 * 1024);
    std::thread::scope(|scope| std::thread::Builder::new().stack_size(stack).spawn_scoped(scope, run).ok()?.join().ok())
}

pub fn module_imports(source: &str) -> Option<Vec<String>> {
    on_parser_stack(source, || parse(source))?
}

pub fn import_problem(source: &str) -> Option<String> {
    if !source.contains("import") {
        return None;
    }
    let name = module_imports(source)?.into_iter().next()?;
    Some(format!("The code imports {name}. A code step is one script: it cannot load files, packages or code from addresses; use fetch to a listed host, or tools.call."))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsxSyntax {
    Jsx,
    Tsx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub offset: usize,
    pub line: usize,
    pub column: usize,
}

pub fn location(source: &str, byte: u32) -> Location {
    let prefix = &source[..source.floor_char_boundary(byte as usize)];
    let line = 1 + prefix.bytes().filter(|&b| b == b'\n').count();
    let column = prefix.rsplit('\n').next().unwrap_or_default().encode_utf16().count();
    Location { offset: prefix.encode_utf16().count(), line, column }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub message: String,
    pub span: Span,
}

pub fn parse_jsx<T: Send>(
    source: &str,
    syntax: JsxSyntax,
    read: impl FnOnce(&ast::Program<'_>) -> T + Send,
) -> Result<T, Vec<Diagnostic>> {
    let failed = || vec![Diagnostic { message: "it does not parse".into(), span: Span::default() }];
    on_parser_stack(source, || {
        let allocator = Allocator::default();
        let language = match syntax {
            JsxSyntax::Jsx => SourceType::jsx(),
            JsxSyntax::Tsx => SourceType::tsx(),
        };
        let parsed = Parser::new(&allocator, source, language)
            .with_options(ParseOptions { preserve_parens: false, ..Default::default() })
            .parse();
        if !parsed.diagnostics.is_empty() {
            return Err(parsed.diagnostics.iter().map(|error| {
                let span = error.labels.first().map(|label| {
                    let start = label.offset() as u32;
                    Span::new(start, start + label.len() as u32)
                }).unwrap_or_default();
                Diagnostic { message: error.message.to_string(), span }
            }).collect());
        }
        if parsed.fatal_error {
            return Err(failed());
        }
        Ok(read(&parsed.program))
    }).ok_or_else(failed)?
}

pub fn module_source(statement: &Statement<'_>) -> Option<String> {
    let source = match statement {
        Statement::ImportDeclaration(import) => &import.source,
        Statement::ExportAllDeclaration(export) => &export.source,
        Statement::ExportFromDeclaration(export) => &export.source,
        _ => return None,
    };
    Some(source.value.display().to_string())
}

pub fn is_default_export(statement: &Statement<'_>) -> bool {
    let specifiers = match statement {
        Statement::ExportDefaultDeclaration(_) => return true,
        Statement::ExportNamedDeclaration(export) => &export.specifiers,
        Statement::ExportFromDeclaration(export) => &export.specifiers,
        _ => return false,
    };
    specifiers.iter().any(|s| !matches!(s.exported, ast::ModuleExportName::StringLiteral(_)) && s.exported.name() == "default")
}

pub fn exported_variables<'s, 'a>(statement: &'s Statement<'a>) -> &'s [ast::VariableDeclarator<'a>] {
    if let Statement::ExportDeclaration(export) = statement
        && let ast::Declaration::VariableDeclaration(vars) = &export.declaration
    {
        return &vars.declarations;
    }
    &[]
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    BigInt(String),
    RegExp(String),
    String(String),
    Array(Vec<Literal>),
    Object(IndexMap<String, Literal>),
}

pub fn literal(expression: &ast::Expression<'_>) -> Literal {
    use ast::{Expression, ObjectPropertyKind, PropertyKey};
    match expression {
        Expression::NullLiteral(_) => Literal::Null,
        Expression::BooleanLiteral(v) => Literal::Boolean(v.value),
        Expression::NumericLiteral(v) => Literal::Number(v.value),
        Expression::BigIntLiteral(v) => Literal::BigInt(v.value.to_string()),
        Expression::RegExpLiteral(v) => Literal::RegExp(v.raw.map(|s| s.to_string()).unwrap_or_default()),
        Expression::StringLiteral(v) => Literal::String(v.value.display().to_string()),
        Expression::TemplateLiteral(v) if v.expressions.is_empty() => v.quasis.first()
            .and_then(|q| q.value.cooked)
            .map_or(Literal::Undefined, |text| Literal::String(text.display().to_string())),
        Expression::UnaryExpression(v) if v.operator.as_str() == "-" => match literal(&v.argument) {
            Literal::Number(n) => Literal::Number(-n),
            _ => Literal::Undefined,
        },
        Expression::TSAsExpression(v) => literal(&v.expression),
        Expression::TSSatisfiesExpression(v) => literal(&v.expression),
        Expression::ArrayExpression(v) => Literal::Array(v.elements.iter().map(|element| {
            element.as_expression().map_or(Literal::Undefined, literal)
        }).collect()),
        Expression::ObjectExpression(v) => {
            let mut fields = IndexMap::new();
            for property in &v.properties {
                let (key, value) = match property {
                    ObjectPropertyKind::ObjectProperty(p) => (&p.key, Some(&p.value)),
                    ObjectPropertyKind::MethodProperty(p) => (&p.key, None),
                    ObjectPropertyKind::SpreadProperty(_) => return Literal::Undefined,
                };
                let name = match key {
                    PropertyKey::StaticIdentifier(k) => k.name.to_string(),
                    PropertyKey::StaticStringLiteral(k) => k.value.display().to_string(),
                    PropertyKey::StaticNumericLiteral(k) => crate::shared::js::number_string(k.value),
                    PropertyKey::StaticBigIntLiteral(k) => k.value.to_string(),
                    _ => return Literal::Undefined,
                };
                if name != "__proto__" {
                    fields.insert(name, value.map_or(Literal::Undefined, literal));
                }
            }
            fields.sort_by_cached_key(|name, _| name.parse::<u32>().ok().filter(|n| n.to_string() == *name).unwrap_or(u32::MAX));
            Literal::Object(fields)
        }
        _ => Literal::Undefined,
    }
}
