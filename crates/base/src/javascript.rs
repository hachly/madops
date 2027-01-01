// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::sync::LazyLock;

use indexmap::IndexMap;
use oxc_allocator::Allocator;
pub use oxc_ast::ast;
pub use oxc_span::{GetSpan, Span};
use oxc_ast::ast::Statement;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;
use regex::Regex;

fn on_parser_stack<T: Send>(source: &str, run: impl FnOnce() -> T + Send) -> Option<T> {
    let stack = source.len().checked_mul(32 * 1024)?.max(2 * 1024 * 1024);
    std::thread::scope(|scope| std::thread::Builder::new().stack_size(stack).spawn_scoped(scope, run).ok()?.join().ok())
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

pub fn script_problem(source: &str) -> Option<String> {
    on_parser_stack(source, || {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::script()).parse();
        let error = parsed.diagnostics.first()?;
        let line = error.labels.first().map_or(1, |label| location(source, label.offset() as u32).line);
        Some(format!("{} (line {line})", error.message))
    })?
}

pub fn defines(source: &str, name: &str) -> Option<bool> {
    let options = ParseOptions { allow_return_outside_function: true, ..Default::default() };
    on_parser_stack(source, || {
        let allocator = Allocator::default();
        let parsed = [SourceType::script(), SourceType::mjs()].into_iter().map(|kind| Parser::new(&allocator, source, kind).with_options(options).parse()).find(|parsed| parsed.diagnostics.is_empty())?;
        Some(parsed.program.body.iter().any(|statement| match statement {
            Statement::FunctionDeclaration(function) => function.id.as_ref().is_some_and(|id| id.name == name),
            Statement::VariableDeclaration(vars) => vars.declarations.iter().any(|var| var.id.get_binding_identifiers().iter().any(|id| id.name == name)),
            Statement::ExpressionStatement(set) => match &set.expression {
                ast::Expression::AssignmentExpression(set) => match &set.left {
                    ast::AssignmentTarget::AssignmentTargetIdentifier(id) => id.name == name,
                    ast::AssignmentTarget::StaticMemberExpression(member) => member.property.name == name,
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }))
    })?
}

pub fn as_run(source: &str) -> Cow<'_, str> {
    static EXPORTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(\s*)export\s+(?:default\s+)?((?:async\s+)?function\b|class\b|const\b|let\b|var\b)").expect("a regex"));
    EXPORTS.replace_all(source, "${1}${2}")
}

pub fn no_main(source: &str, of: &str, form: &str) -> Option<String> {
    (defines(&as_run(source), "main") == Some(false)).then(|| format!("The code has no function main, so the {of} has nothing to run. It must be one script that defines {form}."))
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
