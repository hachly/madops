// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;

use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricUnit {
    Count,
    Money,
    Seconds,
    Ratio,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactOf {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub at_other: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub currency: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub contact_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dims: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<bool>,
}

pub type ProjectFn = Arc<dyn Fn(&Map<String, Value>, &str) -> Option<FactOf> + Send + Sync>;

#[derive(Clone)]
pub struct Projection {
    pub event: String,
    pub fact: String,
    pub each: Option<String>,
    pub project: ProjectFn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Measure {
    Count,
    Sum(String),
    Distinct(String),
    Ratio { field: String, is: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordSource {
    pub kind: String,
    pub sum: Option<String>,
    pub filter: Option<Value>,
    pub aliases: Option<BTreeMap<String, String>>,
    pub latest: Option<BTreeMap<String, String>>,
    pub empty: Option<Vec<String>>,
    pub touch_fields: Option<BTreeMap<String, String>>,
    pub custom_fields: bool,
    pub without_imported: bool,
    pub dated: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactRecord {
    pub kind: String,
    pub sum: Option<String>,
    pub fields: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FactSource {
    pub fact: String,
    pub measure: Measure,
    pub running: bool,
    pub site_totals: bool,
    pub filter_where: Option<BTreeMap<String, Value>>,
    pub contact_fields: Option<BTreeMap<String, String>>,
    pub latest: Option<BTreeMap<String, String>>,
    pub record: Option<FactRecord>,
    pub ads: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormulaOp {
    Ratio,
    Sum,
    Difference,
    Product,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormulaSource {
    pub op: FormulaOp,
    pub metrics: [String; 2],
    pub scale: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetricSource {
    Records(RecordSource),
    Facts(FactSource),
    Formula(FormulaSource),
}

pub type RefInput = Arc<dyn Fn(&str) -> Map<String, Value> + Send + Sync>;
pub type RefHolds = Arc<dyn Fn(&Value, &str) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct MetricRef {
    pub word: String,
    pub tool: String,
    pub input: RefInput,
    pub holds: Option<RefHolds>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    pub id: String,
    pub since: Option<String>,
    pub reason: String,
}

pub type StoppedFn = Arc<dyn Fn(&Value, &str) -> Vec<Stopped> + Send + Sync>;

#[derive(Clone)]
pub struct GapSource {
    pub tool: String,
    pub input: Map<String, Value>,
    pub field: String,
    pub stopped: StoppedFn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceModel {
    pub first: String,
    pub latest: String,
}

macro_rules! metric_definition {
    ($name:ident, $map:ident, $other:ident) => {
        #[derive(Clone)]
        pub struct $name {
            pub key: String,
            pub name: String,
            pub module: String,
            pub views: Option<Vec<String>>,
            pub unit: MetricUnit,
            pub exact: bool,
            pub rise_is_good: bool,
            pub breakdowns: Vec<String>,
            pub filters: Vec<String>,
            pub date_by: Vec<String>,
            pub values: Option<$map<String, Vec<String>>>,
            pub breakdown_names: Option<$map<String, String>>,
            pub none_names: Option<$map<String, String>>,
            pub refs: Option<$map<String, MetricRef>>,
            pub source_model: Option<SourceModel>,
            pub source: MetricSource,
            pub projections: Option<Vec<Projection>>,
            pub gaps: Option<GapSource>,
        }

        impl From<$name> for $other {
            fn from(value: $name) -> Self {
                Self {
                    key: value.key,
                    name: value.name,
                    module: value.module,
                    views: value.views,
                    unit: value.unit,
                    exact: value.exact,
                    rise_is_good: value.rise_is_good,
                    breakdowns: value.breakdowns,
                    filters: value.filters,
                    date_by: value.date_by,
                    values: value.values.map(|entries| entries.into_iter().collect()),
                    breakdown_names: value.breakdown_names.map(|entries| entries.into_iter().collect()),
                    none_names: value.none_names.map(|entries| entries.into_iter().collect()),
                    refs: value.refs.map(|entries| entries.into_iter().collect()),
                    source_model: value.source_model,
                    source: value.source,
                    projections: value.projections,
                    gaps: value.gaps,
                }
            }
        }
    };
}

impl MetricSource {
    pub fn note(&self) -> Option<&'static str> {
        matches!(self, Self::Records(source) if source.without_imported).then_some("Imported Contacts aren't counted")
    }
}

metric_definition!(MetricDefinition, BTreeMap, OrderedMetricDefinition);
metric_definition!(OrderedMetricDefinition, IndexMap, MetricDefinition);

pub struct ModuleMetrics(pub Vec<MetricDefinition>);

pub fn add_metrics(seams: &Seams, metrics: Vec<MetricDefinition>) {
    seams.add::<ModuleMetrics>(Arc::new(ModuleMetrics(metrics)));
}

pub fn module_metrics(seams: &Seams) -> Vec<Arc<ModuleMetrics>> {
    seams.all::<ModuleMetrics>()
}

pub struct OrderedModuleMetrics(pub Vec<OrderedMetricDefinition>);

struct OrderedRegistration {
    legacy: Arc<ModuleMetrics>,
    ordered: Arc<OrderedModuleMetrics>,
}

pub fn add_ordered_metrics(seams: &Seams, metrics: Vec<OrderedMetricDefinition>) {
    let legacy = Arc::new(ModuleMetrics(metrics.iter().cloned().map(Into::into).collect()));
    let ordered = Arc::new(OrderedModuleMetrics(metrics));
    seams.add(Arc::new(OrderedRegistration { legacy: legacy.clone(), ordered }));
    seams.add(legacy);
}

pub fn ordered_module_metrics(seams: &Seams) -> Vec<Arc<OrderedModuleMetrics>> {
    let registrations = seams.all::<OrderedRegistration>();
    module_metrics(seams).into_iter().map(|group| {
        match registrations.iter().find(|entry| Arc::ptr_eq(&group, &entry.legacy)) {
            Some(entry) => entry.ordered.clone(),
            None => Arc::new(OrderedModuleMetrics(group.0.iter().cloned().map(Into::into).collect())),
        }
    }).collect()
}
