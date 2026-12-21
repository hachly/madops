// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod dates;
mod issue;
mod js;
mod json_schema;
mod parse;
mod rules;

pub use dates::{SANE_YEAR_PATTERN, SANE_YEARS_FROM, SANE_YEARS_TO, bounded_instant, bounded_local_date, bounded_month, bounded_offset_instant, bounding_dates, in_sane_years, with_sane_years};
pub use issue::{ErrorMap, Given, Issue, MONTH_WORDS, PathItem, format_of_pattern, locale, plain_words, prettify_error};
pub use js::{JsRegex, number_string, number_value, string_to_number, trim as js_trim, value_string};
pub use json_schema::Io;
pub use parse::Ctx;
pub use rules::{
    BIG_INTEGER_FORMAT, FORMS_SAID, OBJECT_PROTOTYPE, EditDistance, FieldProblem, INTEGER_MAX, INTEGER_MIN, InputError, InternalField, PART_OF_REFUSED, big_whole_number, big_whole_number_in, field_problems, instants_in_utc, internal_field, internal_fields_of,
    internal_given, model_call, names_part_of, nul_characters, parse_input, platform_field, platform_fields_of, query_boolean, unknown_fields, whole_number, whole_number_in, with_booleans_read, without_fields,
    without_internal,
};
pub use serde_json::Value;

use std::sync::{Arc, OnceLock};

pub type RefineFn = Arc<dyn Fn(Option<&Value>) -> bool + Send + Sync>;
pub type SuperRefineFn = Arc<dyn Fn(Option<&Value>, &mut Ctx) + Send + Sync>;
pub type TransformFn = Arc<dyn Fn(Option<Value>, &mut Ctx) -> Option<Value> + Send + Sync>;
pub type OverwriteFn = Arc<dyn Fn(Value) -> Value + Send + Sync>;
pub type CatchFn = Arc<dyn Fn(&[Issue], Option<&Value>) -> Value + Send + Sync>;
pub type Getter = Arc<dyn Fn() -> Schema + Send + Sync>;

pub const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
pub const MIN_SAFE_INTEGER: f64 = -9_007_199_254_740_991.0;

#[derive(Clone)]
pub struct Schema(pub Arc<Node>);

#[derive(Clone)]
pub struct Node {
    pub def: Def,
    pub checks: Vec<Arc<Check>>,
    pub meta: Vec<(String, Value)>,
    pub error: Option<ErrorMap>,
    pub internal: Option<Vec<String>>,
    pub platform: bool,
}

#[derive(Clone)]
pub struct Lazy {
    pub getter: Getter,
    pub cell: Arc<OnceLock<Schema>>,
}

impl Lazy {
    pub fn inner(&self) -> &Schema {
        self.cell.get_or_init(|| (self.getter)())
    }
}

#[derive(Clone)]
pub enum Def {
    String { coerce: bool },
    Number { coerce: bool },
    Boolean { coerce: bool },
    Null,
    Any,
    Unknown,
    Never,
    Enum(Vec<Value>),
    Literal(Vec<Value>),
    Array(Schema),
    Object { shape: Vec<(String, Schema)>, catchall: Option<Schema> },
    Record { key: Schema, value: Schema, partial: bool, loose: bool },
    Union(Vec<Schema>),
    DiscriminatedUnion { discriminator: String, options: Vec<Schema>, fallback: bool },
    Intersection(Schema, Schema),
    Tuple { items: Vec<Schema>, rest: Option<Schema> },
    Optional(Schema),
    Nullable(Schema),
    Default(Schema, Value),
    Prefault(Schema, Value),
    Catch(Schema, CatchFn),
    NonOptional(Schema),
    Readonly(Schema),
    Pipe(Schema, Schema),
    Transform(TransformFn),
    Lazy(Lazy),
    Custom,
}

#[derive(Clone)]
pub struct Check {
    pub kind: CheckKind,
    pub error: Option<ErrorMap>,
    pub abort: bool,
}

#[derive(Clone)]
pub enum CheckKind {
    LessThan { value: f64, inclusive: bool },
    GreaterThan { value: f64, inclusive: bool },
    MultipleOf(f64),
    NumberFormat(&'static str),
    MaxLength(usize),
    MinLength(usize),
    LengthEquals(usize),
    StringFormat(StringFormat),
    Overwrite(OverwriteFn),
    Refine { test: RefineFn, path: Vec<PathItem>, params: Option<Value> },
    SuperRefine(SuperRefineFn),
}

#[derive(Clone)]
pub struct StringFormat {
    pub format: String,
    pub pattern: Option<Arc<JsRegex>>,
    pub kind: FormatKind,
    pub lax: bool,
}

#[derive(Clone)]
pub enum FormatKind {
    Pattern,
    Url { protocol: Option<Arc<JsRegex>>, hostname: Option<Arc<JsRegex>>, normalize: bool },
    Includes { text: String, position: Option<usize> },
    StartsWith(String),
    EndsWith(String),
    Base64,
}

#[derive(Clone, Default)]
pub struct RefineParams {
    pub message: Option<String>,
    pub path: Vec<PathItem>,
    pub abort: bool,
    pub params: Option<Value>,
}

pub trait Num {
    fn num(self) -> f64;
}

macro_rules! num {
    ($($t:ty),*) => { $(impl Num for $t { fn num(self) -> f64 { self as f64 } })* };
}
num!(i32, i64, u32, u64, usize, f64);

#[derive(Clone, Debug)]
pub struct ParsedUrl {
    pub href: String,
    pub protocol: String,
    pub hostname: String,
}

static URL_PARSER: OnceLock<fn(&str) -> Option<ParsedUrl>> = OnceLock::new();

pub fn use_url_parser(parse: fn(&str) -> Option<ParsedUrl>) {
    let _ = URL_PARSER.set(parse);
}

pub(crate) fn url_parser() -> fn(&str) -> Option<ParsedUrl> {
    *URL_PARSER.get().expect("z.url() needs a WHATWG URL parser: call use_url_parser at start-up")
}

fn node(def: Def) -> Schema {
    Schema(Arc::new(Node { def, checks: Vec::new(), meta: Vec::new(), error: None, internal: None, platform: false }))
}

fn check(kind: CheckKind) -> Arc<Check> {
    Arc::new(Check { kind, error: None, abort: false })
}

fn format_check(format: &str, pattern: Option<&str>) -> Arc<Check> {
    check(CheckKind::StringFormat(StringFormat { format: format.into(), pattern: pattern.map(|p| Arc::new(JsRegex::new(p))), kind: FormatKind::Pattern, lax: false }))
}

fn string_format(format: &str, pattern: &str) -> Schema {
    string().with_check_arc(format_check(format, Some(pattern)))
}

pub(crate) const UUID_PATTERN: &str = "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$";
const GUID_PATTERN: &str = "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})$";
const EMAIL_PATTERN: &str = r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$";
const E164_PATTERN: &str = r"^\+[1-9]\d{6,14}$";
const DATE_SOURCE: &str = r"(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))";
const LOWERCASE_PATTERN: &str = "^[^A-Z]*$";
const UPPERCASE_PATTERN: &str = "^[^a-z]*$";

#[derive(Clone, Copy, Default)]
pub struct IsoOptions {
    pub offset: bool,
    pub local: bool,
    pub precision: Option<i32>,
}

fn time_source(precision: Option<i32>, seconds: bool) -> String {
    let hhmm = r"(?:[01]\d|2[0-3]):[0-5]\d";
    match precision {
        Some(-1) => hhmm.to_string(),
        Some(0) => format!(r"{hhmm}:[0-5]\d"),
        Some(p) => format!(r"{hhmm}:[0-5]\d\.\d{{{p}}}"),
        None if seconds => format!(r"{hhmm}:[0-5]\d(?:\.\d+)?"),
        None => format!(r"{hhmm}(?::[0-5]\d(?:\.\d+)?)?"),
    }
}

fn datetime_source(options: IsoOptions) -> String {
    let mut opts = vec!["Z".to_string()];
    if options.offset {
        opts.push(r"([+-](?:[01]\d|2[0-3]):[0-5]\d)".into());
    }
    let qualified = format!("{}(?:{})", time_source(options.precision, true), opts.join("|"));
    let time = if options.local { format!("{qualified}|{}", time_source(options.precision, false)) } else { qualified };
    format!("^{DATE_SOURCE}T(?:{time})$")
}

pub fn string() -> Schema {
    node(Def::String { coerce: false })
}

pub fn coerce_string() -> Schema {
    node(Def::String { coerce: true })
}

pub fn number() -> Schema {
    node(Def::Number { coerce: false })
}

pub fn coerce_number() -> Schema {
    node(Def::Number { coerce: true })
}

pub fn int() -> Schema {
    number().int()
}

pub fn int32() -> Schema {
    number().with_check(CheckKind::NumberFormat("int32"))
}

pub fn boolean() -> Schema {
    node(Def::Boolean { coerce: false })
}

pub fn coerce_boolean() -> Schema {
    node(Def::Boolean { coerce: true })
}

pub fn null() -> Schema {
    node(Def::Null)
}

pub fn any() -> Schema {
    node(Def::Any)
}

pub fn unknown() -> Schema {
    node(Def::Unknown)
}

pub fn never() -> Schema {
    node(Def::Never)
}

pub fn literal(value: impl Into<Value>) -> Schema {
    node(Def::Literal(vec![value.into()]))
}

pub fn literals<V: Into<Value>, I: IntoIterator<Item = V>>(values: I) -> Schema {
    node(Def::Literal(values.into_iter().map(Into::into).collect()))
}

pub fn enumeration<S: AsRef<str>>(values: &[S]) -> Schema {
    node(Def::Enum(values.iter().map(|v| Value::String(v.as_ref().to_string())).collect()))
}

pub fn enum_values<V: Into<Value>, I: IntoIterator<Item = V>>(values: I) -> Schema {
    node(Def::Enum(values.into_iter().map(Into::into).collect()))
}

pub fn array(item: Schema) -> Schema {
    node(Def::Array(item))
}

fn shape_of<'a, I: IntoIterator<Item = (&'a str, Schema)>>(fields: I) -> Vec<(String, Schema)> {
    let mut shape: Vec<(String, Schema)> = Vec::new();
    for (key, schema) in fields {
        match shape.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = schema,
            None => shape.push((key.to_string(), schema)),
        }
    }
    shape
}

pub fn object<'a, I: IntoIterator<Item = (&'a str, Schema)>>(fields: I) -> Schema {
    node(Def::Object { shape: shape_of(fields), catchall: None })
}

pub fn strict_object<'a, I: IntoIterator<Item = (&'a str, Schema)>>(fields: I) -> Schema {
    node(Def::Object { shape: shape_of(fields), catchall: Some(never()) })
}

pub fn loose_object<'a, I: IntoIterator<Item = (&'a str, Schema)>>(fields: I) -> Schema {
    node(Def::Object { shape: shape_of(fields), catchall: Some(unknown()) })
}

pub fn record(key: Schema, value: Schema) -> Schema {
    node(Def::Record { key, value, partial: false, loose: false })
}

pub fn partial_record(key: Schema, value: Schema) -> Schema {
    node(Def::Record { key, value, partial: true, loose: false })
}

pub fn loose_record(key: Schema, value: Schema) -> Schema {
    node(Def::Record { key, value, partial: false, loose: true })
}

pub fn union(options: Vec<Schema>) -> Schema {
    node(Def::Union(options))
}

pub fn discriminated_union(discriminator: &str, options: Vec<Schema>) -> Schema {
    node(Def::DiscriminatedUnion { discriminator: discriminator.into(), options, fallback: false })
}

pub fn intersection(left: Schema, right: Schema) -> Schema {
    node(Def::Intersection(left, right))
}

pub fn tuple(items: Vec<Schema>) -> Schema {
    node(Def::Tuple { items, rest: None })
}

pub fn tuple_rest(items: Vec<Schema>, rest: Schema) -> Schema {
    node(Def::Tuple { items, rest: Some(rest) })
}

pub fn lazy(getter: impl Fn() -> Schema + Send + Sync + 'static) -> Schema {
    node(Def::Lazy(Lazy { getter: Arc::new(getter), cell: Arc::new(OnceLock::new()) }))
}

pub fn transform(f: impl Fn(Option<Value>, &mut Ctx) -> Option<Value> + Send + Sync + 'static) -> Schema {
    node(Def::Transform(Arc::new(f)))
}

pub fn preprocess(f: impl Fn(Option<Value>, &mut Ctx) -> Option<Value> + Send + Sync + 'static, schema: Schema) -> Schema {
    pipe(transform(f), schema)
}

pub fn pipe(input: Schema, output: Schema) -> Schema {
    node(Def::Pipe(input, output))
}

pub fn custom(test: impl Fn(Option<&Value>) -> bool + Send + Sync + 'static) -> Schema {
    node(Def::Custom).with_check(CheckKind::Refine { test: Arc::new(test), path: Vec::new(), params: None })
}

pub fn uuid() -> Schema {
    string_format("uuid", UUID_PATTERN)
}

pub fn guid() -> Schema {
    string_format("guid", GUID_PATTERN)
}

pub fn email() -> Schema {
    string_format("email", EMAIL_PATTERN)
}

pub fn e164() -> Schema {
    string_format("e164", E164_PATTERN)
}

pub(crate) const BASE64_CHARSET: &str = "^[0-9a-zA-Z+/]*={0,2}$";
pub(crate) const BASE64_EXACT: &str = "^$|^(?:[0-9a-zA-Z+/]{4})*(?:(?:[0-9a-zA-Z+/]{2}==)|(?:[0-9a-zA-Z+/]{3}=))?$";

pub fn base64() -> Schema {
    string().with_check(CheckKind::StringFormat(StringFormat { format: "base64".into(), pattern: Some(Arc::new(JsRegex::new(BASE64_CHARSET))), kind: FormatKind::Base64, lax: false }))
}

pub fn url() -> Schema {
    url_with(None, None)
}

pub fn url_with(protocol: Option<&str>, hostname: Option<&str>) -> Schema {
    string().with_check(CheckKind::StringFormat(StringFormat {
        format: "url".into(),
        pattern: None,
        kind: FormatKind::Url { protocol: protocol.map(|p| Arc::new(JsRegex::new(p))), hostname: hostname.map(|h| Arc::new(JsRegex::new(h))), normalize: false },
        lax: false,
    }))
}

pub fn datetime() -> Schema {
    iso_datetime(IsoOptions::default())
}

pub fn iso_datetime(options: IsoOptions) -> Schema {
    let lax = options.local || options.precision == Some(-1);
    string().with_check(CheckKind::StringFormat(StringFormat { format: "datetime".into(), pattern: Some(Arc::new(JsRegex::new(&datetime_source(options)))), kind: FormatKind::Pattern, lax }))
}

pub fn iso_date() -> Schema {
    string_format("date", &format!("^{DATE_SOURCE}$"))
}

pub fn iso_time(precision: Option<i32>) -> Schema {
    let lax = precision == Some(-1);
    string().with_check(CheckKind::StringFormat(StringFormat {
        format: "time".into(),
        pattern: Some(Arc::new(JsRegex::new(&format!("^{}$", time_source(precision, false))))),
        kind: FormatKind::Pattern,
        lax,
    }))
}

impl Schema {
    fn edit(self, f: impl FnOnce(&mut Node)) -> Self {
        let mut next = (*self.0).clone();
        next.meta.retain(|(k, _)| k != "id");
        next.internal = None;
        next.platform = false;
        f(&mut next);
        Schema(Arc::new(next))
    }

    fn wrap(self, def: impl FnOnce(Schema) -> Def) -> Self {
        node(def(self))
    }

    pub fn node(&self) -> &Node {
        &self.0
    }

    pub fn def(&self) -> &Def {
        &self.0.def
    }

    pub fn same(&self, other: &Schema) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn with_check(self, kind: CheckKind) -> Self {
        self.with_check_arc(check(kind))
    }

    fn with_check_arc(self, check: Arc<Check>) -> Self {
        self.edit(|n| n.checks.push(check))
    }

    pub(crate) fn marked(self, internal: Option<Vec<String>>, platform: bool) -> Self {
        let mut next = (*self.0).clone();
        next.meta.retain(|(k, _)| k != "id");
        next.internal = internal;
        next.platform = platform;
        Schema(Arc::new(next))
    }

    pub fn optional(self) -> Self {
        self.wrap(Def::Optional)
    }

    pub fn nullable(self) -> Self {
        self.wrap(Def::Nullable)
    }

    pub fn nullish(self) -> Self {
        self.nullable().optional()
    }

    pub fn default(self, value: impl Into<Value>) -> Self {
        let value = value.into();
        self.wrap(|s| Def::Default(s, value))
    }

    pub fn prefault(self, value: impl Into<Value>) -> Self {
        let value = value.into();
        self.wrap(|s| Def::Prefault(s, value))
    }

    pub fn catch(self, value: impl Into<Value>) -> Self {
        let value = value.into();
        self.wrap(|s| Def::Catch(s, Arc::new(move |_, _| value.clone())))
    }

    pub fn catch_with(self, f: impl Fn(&[Issue], Option<&Value>) -> Value + Send + Sync + 'static) -> Self {
        self.wrap(|s| Def::Catch(s, Arc::new(f)))
    }

    pub fn nonoptional(self) -> Self {
        self.wrap(Def::NonOptional)
    }

    pub fn readonly(self) -> Self {
        self.wrap(Def::Readonly)
    }

    pub fn pipe(self, next: Schema) -> Self {
        pipe(self, next)
    }

    pub fn array(self) -> Self {
        array(self)
    }

    pub fn or(self, other: Schema) -> Self {
        union(vec![self, other])
    }

    pub fn and(self, other: Schema) -> Self {
        intersection(self, other)
    }

    pub fn brand(self) -> Self {
        self
    }

    pub fn describe(self, text: &str) -> Self {
        self.meta(serde_json::json!({ "description": text }))
    }

    pub fn description(&self) -> Option<&str> {
        self.0.meta.iter().find(|(k, _)| k == "description").and_then(|(_, v)| v.as_str())
    }

    pub fn meta(self, value: Value) -> Self {
        self.edit(|n| {
            if let Value::Object(map) = value {
                for (key, v) in map {
                    match n.meta.iter_mut().find(|(k, _)| *k == key) {
                        Some(slot) => slot.1 = v,
                        None => n.meta.push((key, v)),
                    }
                }
            }
        })
    }

    pub fn error(self, message: &str) -> Self {
        let map = issue::fixed(message);
        self.edit(|n| n.error = Some(map))
    }

    pub fn error_map(self, map: ErrorMap) -> Self {
        self.edit(|n| n.error = Some(map))
    }

    pub fn message(self, message: &str) -> Self {
        let map = issue::fixed(message);
        self.edit(|n| match n.checks.pop() {
            Some(last) => n.checks.push(Arc::new(Check { error: Some(map), ..(*last).clone() })),
            None => n.error = Some(map),
        })
    }

    pub fn abort(self) -> Self {
        self.edit(|n| {
            if let Some(last) = n.checks.pop() {
                n.checks.push(Arc::new(Check { abort: true, ..(*last).clone() }));
            }
        })
    }

    fn is_sized(&self) -> bool {
        matches!(self.0.def, Def::String { .. } | Def::Array(_))
    }

    pub fn min(self, n: impl Num) -> Self {
        let n = n.num();
        if self.is_sized() { self.with_check(CheckKind::MinLength(n as usize)) } else { self.gte(n) }
    }

    pub fn max(self, n: impl Num) -> Self {
        let n = n.num();
        if self.is_sized() { self.with_check(CheckKind::MaxLength(n as usize)) } else { self.lte(n) }
    }

    pub fn length(self, n: usize) -> Self {
        self.with_check(CheckKind::LengthEquals(n))
    }

    pub fn nonempty(self) -> Self {
        self.with_check(CheckKind::MinLength(1))
    }

    pub fn gt(self, n: impl Num) -> Self {
        self.with_check(CheckKind::GreaterThan { value: n.num(), inclusive: false })
    }

    pub fn gte(self, n: impl Num) -> Self {
        self.with_check(CheckKind::GreaterThan { value: n.num(), inclusive: true })
    }

    pub fn lt(self, n: impl Num) -> Self {
        self.with_check(CheckKind::LessThan { value: n.num(), inclusive: false })
    }

    pub fn lte(self, n: impl Num) -> Self {
        self.with_check(CheckKind::LessThan { value: n.num(), inclusive: true })
    }

    pub fn positive(self) -> Self {
        self.gt(0)
    }

    pub fn nonnegative(self) -> Self {
        self.gte(0)
    }

    pub fn negative(self) -> Self {
        self.lt(0)
    }

    pub fn nonpositive(self) -> Self {
        self.lte(0)
    }

    pub fn multiple_of(self, n: impl Num) -> Self {
        self.with_check(CheckKind::MultipleOf(n.num()))
    }

    pub fn int(self) -> Self {
        self.with_check(CheckKind::NumberFormat("safeint"))
    }

    pub fn finite(self) -> Self {
        self
    }

    pub fn regex(self, pattern: &str, message: Option<&str>) -> Self {
        self.regex_flags(pattern, "", message)
    }

    pub fn regex_flags(self, pattern: &str, flags: &str, message: Option<&str>) -> Self {
        self.with_check_arc(Arc::new(Check {
            kind: CheckKind::StringFormat(StringFormat { format: "regex".into(), pattern: Some(Arc::new(JsRegex::with_flags(pattern, flags))), kind: FormatKind::Pattern, lax: false }),
            error: message.map(issue::fixed),
            abort: false,
        }))
    }

    pub fn includes(self, text: &str, position: Option<usize>) -> Self {
        let source = match position {
            Some(p) => format!("^.{{{p},}}{}", js::escape_regex(text)),
            None => js::escape_regex(text),
        };
        self.with_check(CheckKind::StringFormat(StringFormat { format: "includes".into(), pattern: Some(Arc::new(JsRegex::new(&source))), kind: FormatKind::Includes { text: text.into(), position }, lax: false }))
    }

    pub fn starts_with(self, prefix: &str) -> Self {
        let source = format!("^{}.*", js::escape_regex(prefix));
        self.with_check(CheckKind::StringFormat(StringFormat { format: "starts_with".into(), pattern: Some(Arc::new(JsRegex::new(&source))), kind: FormatKind::StartsWith(prefix.into()), lax: false }))
    }

    pub fn ends_with(self, suffix: &str) -> Self {
        let source = format!(".*{}$", js::escape_regex(suffix));
        self.with_check(CheckKind::StringFormat(StringFormat { format: "ends_with".into(), pattern: Some(Arc::new(JsRegex::new(&source))), kind: FormatKind::EndsWith(suffix.into()), lax: false }))
    }

    pub fn lowercase(self) -> Self {
        self.with_check_arc(format_check("lowercase", Some(LOWERCASE_PATTERN)))
    }

    pub fn uppercase(self) -> Self {
        self.with_check_arc(format_check("uppercase", Some(UPPERCASE_PATTERN)))
    }

    pub fn email(self) -> Self {
        self.with_check_arc(format_check("email", Some(EMAIL_PATTERN)))
    }

    pub fn uuid(self) -> Self {
        self.with_check_arc(format_check("uuid", Some(UUID_PATTERN)))
    }

    pub fn url(self) -> Self {
        self.with_check(CheckKind::StringFormat(StringFormat { format: "url".into(), pattern: None, kind: FormatKind::Url { protocol: None, hostname: None, normalize: false }, lax: false }))
    }

    pub fn overwrite(self, f: impl Fn(Value) -> Value + Send + Sync + 'static) -> Self {
        self.with_check(CheckKind::Overwrite(Arc::new(f)))
    }

    pub fn trim(self) -> Self {
        self.overwrite(|v| match v {
            Value::String(s) => Value::String(js::trim(&s).to_string()),
            other => other,
        })
    }

    pub fn to_lower_case(self) -> Self {
        self.overwrite(|v| match v {
            Value::String(s) => Value::String(s.to_lowercase()),
            other => other,
        })
    }

    pub fn to_upper_case(self) -> Self {
        self.overwrite(|v| match v {
            Value::String(s) => Value::String(s.to_uppercase()),
            other => other,
        })
    }

    pub fn refine(self, test: impl Fn(&Value) -> bool + Send + Sync + 'static, message: &str) -> Self {
        self.refine_with(move |v| test(v.unwrap_or(&Value::Null)), RefineParams { message: Some(message.into()), ..RefineParams::default() })
    }

    pub fn refine_with(self, test: impl Fn(Option<&Value>) -> bool + Send + Sync + 'static, params: RefineParams) -> Self {
        self.with_check_arc(Arc::new(Check {
            kind: CheckKind::Refine { test: Arc::new(test), path: params.path, params: params.params },
            error: params.message.as_deref().map(issue::fixed),
            abort: params.abort,
        }))
    }

    pub fn super_refine(self, f: impl Fn(&Value, &mut Ctx) + Send + Sync + 'static) -> Self {
        self.with_check(CheckKind::SuperRefine(Arc::new(move |v, ctx| f(v.unwrap_or(&Value::Null), ctx))))
    }

    pub fn transform(self, f: impl Fn(Value) -> Value + Send + Sync + 'static) -> Self {
        self.pipe(transform(move |v, _| v.map(&f)))
    }

    pub fn transform_with(self, f: impl Fn(Option<Value>, &mut Ctx) -> Option<Value> + Send + Sync + 'static) -> Self {
        self.pipe(transform(f))
    }

    fn object_parts(&self) -> (&[(String, Schema)], Option<&Schema>) {
        match &self.0.def {
            Def::Object { shape, catchall } => (shape, catchall.as_ref()),
            _ => panic!("not an object schema"),
        }
    }

    fn derive_object(&self, shape: Vec<(String, Schema)>, catchall: Option<Schema>, keep_checks: bool) -> Self {
        Schema(Arc::new(Node {
            def: Def::Object { shape, catchall },
            checks: if keep_checks { self.0.checks.clone() } else { Vec::new() },
            meta: Vec::new(),
            error: self.0.error.clone(),
            internal: None,
            platform: false,
        }))
    }

    pub fn strict(self) -> Self {
        let (shape, _) = self.object_parts();
        self.derive_object(shape.to_vec(), Some(never()), true)
    }

    pub fn passthrough(self) -> Self {
        let (shape, _) = self.object_parts();
        self.derive_object(shape.to_vec(), Some(unknown()), true)
    }

    pub fn loose(self) -> Self {
        self.passthrough()
    }

    pub fn strip(self) -> Self {
        let (shape, _) = self.object_parts();
        self.derive_object(shape.to_vec(), None, true)
    }

    pub fn catchall(self, schema: Schema) -> Self {
        let (shape, _) = self.object_parts();
        self.derive_object(shape.to_vec(), Some(schema), true)
    }

    pub fn extend<'a, I: IntoIterator<Item = (&'a str, Schema)>>(self, more: I) -> Self {
        let (shape, catchall) = self.object_parts();
        let mut shape = shape.to_vec();
        for (key, schema) in more {
            match shape.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = schema,
                None => shape.push((key.to_string(), schema)),
            }
        }
        self.derive_object(shape, catchall.cloned(), false)
    }

    pub fn partial(self) -> Self {
        let (shape, catchall) = self.object_parts();
        let shape = shape.iter().map(|(k, s)| (k.clone(), s.clone().optional())).collect();
        self.derive_object(shape, catchall.cloned(), false)
    }

    pub fn partial_keys(self, keys: &[&str]) -> Self {
        let (shape, catchall) = self.object_parts();
        let shape = shape.iter().map(|(k, s)| (k.clone(), if keys.contains(&k.as_str()) { s.clone().optional() } else { s.clone() })).collect();
        self.derive_object(shape, catchall.cloned(), false)
    }

    pub fn required(self) -> Self {
        let (shape, catchall) = self.object_parts();
        let shape = shape.iter().map(|(k, s)| (k.clone(), s.clone().nonoptional())).collect();
        self.derive_object(shape, catchall.cloned(), false)
    }

    pub fn pick(self, keys: &[&str]) -> Self {
        let (shape, catchall) = self.object_parts();
        let shape = shape.iter().filter(|(k, _)| keys.contains(&k.as_str())).cloned().collect();
        self.derive_object(shape, catchall.cloned(), false)
    }

    pub fn pick_ordered(self, keys: &[&str]) -> Self {
        let (shape, catchall) = self.object_parts();
        let mut picked = Vec::new();
        for &key in keys {
            if !picked.iter().any(|(k, _): &(String, Schema)| k == key)
                && let Some(field) = shape.iter().find(|(k, _)| k == key)
            {
                picked.push(field.clone());
            }
        }
        picked.sort_by_key(|(key, _)| key.parse::<u32>().ok().filter(|i| i.to_string() == *key).unwrap_or(u32::MAX));
        self.derive_object(picked, catchall.cloned(), false)
    }

    pub fn omit(self, keys: &[&str]) -> Self {
        let (shape, catchall) = self.object_parts();
        let shape = shape.iter().filter(|(k, _)| !keys.contains(&k.as_str())).cloned().collect();
        self.derive_object(shape, catchall.cloned(), false)
    }

    pub fn shape(&self) -> Option<&[(String, Schema)]> {
        match &self.0.def {
            Def::Object { shape, .. } => Some(shape),
            _ => None,
        }
    }

    pub fn field(&self, key: &str) -> Option<&Schema> {
        self.shape()?.iter().find(|(k, _)| k == key).map(|(_, s)| s)
    }

    pub fn unwrap(&self) -> Option<&Schema> {
        match &self.0.def {
            Def::Optional(s) | Def::Nullable(s) | Def::Default(s, _) | Def::Prefault(s, _) | Def::Catch(s, _) | Def::NonOptional(s) | Def::Readonly(s) | Def::Array(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_optional(&self) -> bool {
        parse::run(self, None).issues.is_empty()
    }

    pub fn is_nullable(&self) -> bool {
        parse::run(self, Some(Value::Null)).issues.is_empty()
    }

    pub fn parse(&self, value: &Value) -> Result<Value, Vec<Issue>> {
        self.parse_owned(value.clone())
    }

    pub fn parse_owned(&self, value: Value) -> Result<Value, Vec<Issue>> {
        let out = parse::run(self, Some(value));
        if out.issues.is_empty() { Ok(out.value.unwrap_or(Value::Null)) } else { Err(out.issues) }
    }

    pub fn parse_opt(&self, value: Option<&Value>) -> Result<Option<Value>, Vec<Issue>> {
        let out = parse::run(self, value.cloned());
        if out.issues.is_empty() { Ok(out.value) } else { Err(out.issues) }
    }

    pub fn json_schema(&self) -> Value {
        json_schema::to_json_schema(self, Io::Input)
    }

    pub fn json_schema_io(&self, io: Io) -> Value {
        json_schema::to_json_schema(self, io)
    }
}
