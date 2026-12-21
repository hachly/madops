// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound::{Included, Unbounded};
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use madops_base::indexmap::IndexSet;
use madops_base::json::JsonObject;
use madops_base::seams::search::{IndexName, IndexQuery, MeiliError, OneSearch, SearchIndex, SourceIndex};
use serde_json::Value;
use tokio::sync::watch;

use crate::filter::Filter;
use crate::removals::Removals;
use crate::terms::{MAX_TERMS, Term, after_prefix, for_each_word, terms};

type Slot = u64;
type Postings = BTreeSet<Slot>;

#[derive(Default)]
struct Partition {
    dictionary: BTreeMap<Arc<str>, Postings>,
    all: Postings,
}

impl Partition {
    fn candidates(&self, term: &Term, bound: usize) -> Option<Vec<&Postings>> {
        if term.edits == 0 && !term.prefix {
            return Some(self.dictionary.get(term.text.as_str()).into_iter().collect());
        }
        let first = match term.edits {
            0 => term.text.as_str(),
            1 => &term.text[..term.text.chars().next()?.len_utf8()],
            _ => "",
        };
        let mut count = 0;
        let mut found = Vec::new();
        let range = |start: &str| self.dictionary.range::<str, _>((Included(start), Unbounded));
        let mut entries = range(first);
        while let Some((word, postings)) = entries.next() {
            if !word.starts_with(first) {
                break;
            }
            if term.edits > 0 {
                match term.distance(word) {
                    Err(at) => {
                        let Some(next) = after_prefix(&word[..at]) else { break };
                        entries = range(&next);
                        continue;
                    }
                    Ok(cost) if cost > term.edits => continue,
                    _ => {}
                }
            }
            count += postings.len();
            if count >= bound {
                return None;
            }
            found.push(postings);
        }
        Some(found)
    }

    fn variants(&self, query: &[Term]) -> Vec<(usize, Vec<Term>)> {
        let mut out = Vec::new();
        for (i, term) in query.iter().enumerate() {
            if term.negative || term.phrase.is_some() || term.text.len() > 80 {
                continue;
            }
            if let Some(next) = query.get(i + 1).filter(|t| !t.negative && t.phrase.is_none()) {
                let joined = format!("{}{}", term.text, next.text);
                if self.dictionary.contains_key(joined.as_str()) {
                    let mut variant = query.to_vec();
                    variant.splice(i..=i + 1, [Term::literal(&joined, None)]);
                    out.push((2, variant));
                }
            }
            if term.edits == 0 {
                continue;
            }
            let split = term
                .text
                .char_indices()
                .skip(1)
                .filter_map(|(at, _)| {
                    let (a, b) = term.text.split_at(at);
                    let frequency = self.dictionary.get(a)?.len().min(self.dictionary.get(b)?.len());
                    Some((frequency, a, b))
                })
                .max_by_key(|&(frequency, _, _)| frequency);
            if let Some((_, a, b)) = split {
                let mut variant = query.to_vec();
                variant.splice(i..=i, [Term::literal(a, Some(usize::MAX)), Term::literal(b, Some(usize::MAX))]);
                out.push((1, variant));
            }
        }
        out
    }

    fn narrowest(&self, query: &[Term]) -> Vec<&Postings> {
        let mut bound = self.all.len();
        let mut out = vec![&self.all];
        let mut required: Vec<_> = query.iter().filter(|term| !term.negative).collect();
        required.sort_by_key(|term| (term.edits, term.prefix, std::cmp::Reverse(term.text.len())));
        for term in required {
            if let Some(found) = self.candidates(term, bound) {
                bound = found.iter().map(|p| p.len()).sum();
                out = found;
                if bound <= 1 {
                    break;
                }
            }
        }
        out
    }
}

enum Metadata {
    Record { kind: String, seers: Vec<String> },
    Message { channel: String, at: i64 },
}

struct Field {
    name: usize,
    words: Box<[Arc<str>]>,
    first_len: usize,
}

struct Document {
    id: Arc<str>,
    sub: Arc<str>,
    data: Metadata,
    fields: Vec<Field>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    typos: usize,
    separated: usize,
    position: usize,
    exactness: usize,
    partial: usize,
}

impl Document {
    fn allowed(&self, filter: &Filter) -> bool {
        match &self.data {
            Metadata::Record { kind, seers } => filter.allows_record(kind, seers),
            Metadata::Message { channel, at } => filter.allows_message(channel, *at),
        }
    }

    fn project(&self, retrieve: &[String]) -> JsonObject {
        let mut out = JsonObject::new();
        for key in retrieve {
            let value = match (key.as_str(), &self.data) {
                ("id", _) => self.id.to_string(),
                ("sub", _) => self.sub.to_string(),
                ("kind", Metadata::Record { kind, .. }) => kind.clone(),
                _ => continue,
            };
            out.insert(key.clone(), Value::String(value));
        }
        out
    }

    fn rank(&self, query: &[Term], attributes: &HashSet<usize>, exact: &[&str]) -> Option<Rank> {
        let mut rank = Rank {
            exactness: 2,
            ..Default::default()
        };
        let mut best = [(usize::MAX, usize::MAX); MAX_TERMS + 1];
        let mut adjacent = [usize::MAX; MAX_TERMS + 1];
        let mut phrases = [false; MAX_TERMS + 1];
        for field in &self.fields {
            if !attributes.contains(&field.name) {
                continue;
            }
            if !exact.is_empty()
                && field.first_len >= exact.len()
                && field.words.iter().zip(exact).all(|(word, &text)| word.as_ref() == text)
            {
                rank.exactness = rank.exactness.min(usize::from(field.words.len() != exact.len()));
            }
            let mut matches = [None; MAX_TERMS + 1];
            let mut position = 0usize;
            for (i, term) in query.iter().enumerate() {
                matches[i] = field
                    .words
                    .iter()
                    .enumerate()
                    .filter_map(|(j, word)| {
                        let at = if j < field.first_len { j } else { j + 7 };
                        term.cost(word).map(|cost| (cost, position.abs_diff(at).min(10)))
                    })
                    .min();
                if !term.negative {
                    position += 1;
                }
            }
            let mut previous = None;
            for (i, term) in query.iter().enumerate() {
                if let Some(phrase) = term.phrase {
                    if i == 0 || query[i - 1].phrase != Some(phrase) {
                        let group = query[i..].iter().take_while(|t| t.phrase == Some(phrase)).count();
                        if matches[i..i + group].iter().all(Option::is_some) {
                            if term.negative {
                                return None;
                            }
                            phrases[i] = true;
                        }
                    }
                } else if term.negative && matches[i].is_some() {
                    return None;
                }
                if term.negative {
                    continue;
                }
                if let Some(hit) = matches[i] {
                    best[i] = best[i].min(hit);
                    if let Some(Some((cost, _))) = previous {
                        adjacent[i] = adjacent[i].min(cost + hit.0);
                    }
                }
                previous = Some(matches[i]);
            }
        }
        let mut previous = None;
        for (i, term) in query.iter().enumerate() {
            if term.negative {
                continue;
            }
            let (cost, position) = best[i];
            if cost == usize::MAX {
                return None;
            }
            rank.typos += cost;
            if let Some((last, phrase)) = previous {
                rank.separated += usize::from(adjacent[i] > last + cost);
                if term.phrase.is_some() && term.phrase == phrase {
                    continue;
                }
            }
            if term.phrase.is_some() && !phrases[i] {
                return None;
            }
            rank.position += position;
            previous = Some((cost, term.phrase));
        }
        if rank.exactness == 2 {
            rank.partial = exact
                .iter()
                .filter(|&&text| {
                    !self
                        .fields
                        .iter()
                        .any(|field| attributes.contains(&field.name) && field.words.iter().any(|word| word.as_ref() == text))
                })
                .count();
        }
        Some(rank)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Readiness {
    #[default]
    Building,
    Ready,
    Failed,
}

#[derive(Default)]
struct Corpus {
    readiness: watch::Sender<Readiness>,
    fields: IndexSet<String>,
    partitions: HashMap<Arc<str>, Partition>,
    slots: HashMap<Arc<str>, Slot>,
    documents: HashMap<Slot, Document>,
    next: Slot,
    changed: Option<HashSet<String>>,
}

impl Corpus {
    fn remove(&mut self, id: &str) -> Option<Slot> {
        let slot = self.slots.remove(id)?;
        let doc = self.documents.remove(&slot)?;
        if let Some(part) = self.partitions.get_mut(&doc.sub) {
            part.all.remove(&slot);
            if part.all.is_empty() {
                self.partitions.remove(&doc.sub);
            } else {
                for word in doc.fields.into_iter().flat_map(|f| f.words) {
                    if let Some(postings) = part.dictionary.get_mut(&word) {
                        postings.remove(&slot);
                        if postings.is_empty() {
                            part.dictionary.remove(&word);
                        }
                    }
                }
            }
        }
        Some(slot)
    }

    fn put(&mut self, name: SourceIndex, raw: JsonObject) {
        let get = |key: &str| raw.get(key).and_then(Value::as_str).unwrap_or_default();
        let id: Arc<str> = get("id").into();
        let data = match name {
            SourceIndex::Records => Metadata::Record {
                kind: get("kind").to_owned(),
                seers: raw
                    .get("seers")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            },
            SourceIndex::Messages => Metadata::Message {
                channel: get("channel").to_owned(),
                at: raw.get("at").and_then(Value::as_i64).unwrap_or_default(),
            },
        };
        let slot = self.remove(&id).unwrap_or_else(|| {
            self.next += 1;
            self.next
        });
        let sub = self
            .partitions
            .get_key_value(get("sub"))
            .map_or_else(|| Arc::from(get("sub")), |(s, _)| s.clone());
        let part = self.partitions.entry(sub.clone()).or_default();
        part.all.insert(slot);
        let mut fields = Vec::new();
        for (attribute, value) in raw {
            if !matches!(attribute.as_str(), "text")
                && !attribute.starts_with("f_")
                && !attribute.starts_with("p_")
                && !attribute.starts_with("c_")
            {
                continue;
            }
            let (name, _) = self.fields.insert_full(attribute);
            let mut tokens = Vec::new();
            let mut first_len = 0;
            let values = value.as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&value));
            for (i, value) in values.iter().filter_map(Value::as_str).enumerate() {
                for_each_word(value, |word| {
                    let entry = part.dictionary.entry(Arc::from(word));
                    tokens.push(entry.key().clone());
                    entry.or_default().insert(slot);
                });
                if i == 0 {
                    first_len = tokens.len();
                }
            }
            if !tokens.is_empty() {
                fields.push(Field {
                    name,
                    words: tokens.into_boxed_slice(),
                    first_len,
                });
            }
        }
        self.slots.insert(id.clone(), slot);
        self.documents.insert(slot, Document { id, sub, data, fields });
    }

    fn search(&self, name: IndexName, queries: &[IndexQuery], limit: usize, retrieve: &[String]) -> Result<Vec<JsonObject>, MeiliError> {
        let mut top = BTreeSet::new();
        let mut scores = HashMap::new();
        for (order, query) in queries.iter().enumerate() {
            let filter = Filter::parse(name, &query.filter)?;
            let terms = terms(&query.q);
            let attributes = query
                .attributes_to_search_on
                .iter()
                .filter_map(|s| self.fields.get_index_of(s))
                .collect();
            for sub in &filter.subs {
                let Some(part) = self.partitions.get(sub.as_str()) else { continue };
                let exact: Vec<_> = terms
                    .iter()
                    .filter(|t| !t.negative && part.dictionary.contains_key(t.text.as_str()))
                    .map(|t| t.text.as_str())
                    .collect();
                let variants = part.variants(&terms);
                for (penalty, variant) in std::iter::once((0, &terms)).chain(variants.iter().map(|(cost, terms)| (*cost, terms))) {
                    let candidates = part.narrowest(variant);
                    let mut seen = HashSet::new();
                    for &slot in candidates.iter().flat_map(|list| list.iter()) {
                        if candidates.len() > 1 && !seen.insert(slot) {
                            continue;
                        }
                        let doc = &self.documents[&slot];
                        if !doc.allowed(&filter) {
                            continue;
                        }
                        let Some(mut rank) = doc.rank(variant, &attributes, &exact) else {
                            continue;
                        };
                        rank.typos += penalty;
                        let score = (rank, order, slot);
                        if top.len() >= limit && top.last().is_some_and(|&old| old <= score) {
                            continue;
                        }
                        if let Some(old) = scores.get(&slot) {
                            if *old <= score {
                                continue;
                            }
                            top.remove(old);
                        }
                        top.insert(score);
                        scores.insert(slot, score);
                        if top.len() > limit
                            && let Some((_, _, slot)) = top.pop_last()
                        {
                            scores.remove(&slot);
                        }
                    }
                }
            }
        }
        Ok(top
            .into_iter()
            .map(|(_, _, slot)| self.documents[&slot].project(retrieve))
            .collect())
    }
}

#[derive(Default)]
pub struct Index {
    pub removals: Option<Removals>,
    records: RwLock<Corpus>,
    messages: RwLock<Corpus>,
}

impl Index {
    pub fn new(removals: Option<Removals>) -> Self {
        Self {
            removals,
            ..Default::default()
        }
    }

    fn corpus(&self, index: SourceIndex) -> &RwLock<Corpus> {
        match index {
            SourceIndex::Records => &self.records,
            SourceIndex::Messages => &self.messages,
        }
    }

    pub fn set_readiness(&self, index: SourceIndex, state: Readiness) {
        let corpus = self.corpus(index).write().unwrap_or_else(PoisonError::into_inner);
        corpus.readiness.send_replace(state);
    }

    pub async fn warm_records(&self) {
        let mut state = self.records.read().unwrap_or_else(PoisonError::into_inner).readiness.subscribe();
        let ready = state.wait_for(|state| *state != Readiness::Building);
        let _ = tokio::time::timeout(std::time::Duration::from_millis(750), ready).await;
    }

    pub fn fail_pending(&self) {
        for name in [SourceIndex::Records, SourceIndex::Messages] {
            let corpus = self.corpus(name).write().unwrap_or_else(PoisonError::into_inner);
            if *corpus.readiness.borrow() == Readiness::Building {
                corpus.readiness.send_replace(Readiness::Failed);
            }
        }
    }

    pub fn len(&self, index: SourceIndex) -> usize {
        self.corpus(index).read().unwrap_or_else(PoisonError::into_inner).documents.len()
    }

    pub fn write(&self, index: SourceIndex, docs: Vec<JsonObject>, gone: &[String]) {
        madops_base::front::blocking(|| {
            let mut corpus = self.corpus(index).write().unwrap_or_else(PoisonError::into_inner);
            if let Some(changed) = &mut corpus.changed {
                changed.extend(docs.iter().filter_map(|d| d.get("id")?.as_str().map(str::to_owned)));
                changed.extend(gone.iter().cloned());
            }
            for doc in docs {
                corpus.put(index, doc);
            }
            for id in gone {
                corpus.remove(id);
            }
        })
    }

    pub fn begin_page(&self, index: SourceIndex) {
        self.corpus(index).write().unwrap_or_else(PoisonError::into_inner).changed = Some(HashSet::new());
    }

    pub fn finish_page(&self, index: SourceIndex, docs: Vec<JsonObject>) -> usize {
        madops_base::front::blocking(|| {
            let mut corpus = self.corpus(index).write().unwrap_or_else(PoisonError::into_inner);
            let changed = corpus.changed.take().unwrap_or_default();
            let mut count = 0;
            for doc in docs {
                if !doc.get("id").and_then(Value::as_str).is_some_and(|id| changed.contains(id)) {
                    corpus.put(index, doc);
                    count += 1;
                }
            }
            count
        })
    }

    pub fn prepare(&self, index: SourceIndex, clear: bool, building: bool) {
        let mut corpus = self.corpus(index).write().unwrap_or_else(PoisonError::into_inner);
        if clear {
            *corpus = Corpus::default();
        }
        corpus.readiness.send_replace(if building { Readiness::Building } else { Readiness::Ready });
    }
}

fn source(name: IndexName) -> Result<SourceIndex, MeiliError> {
    match name {
        IndexName::Records => Ok(SourceIndex::Records),
        IndexName::Messages => Ok(SourceIndex::Messages),
        IndexName::State => Err(MeiliError::new(404, "index_not_found", "Index not found")),
    }
}

#[async_trait]
impl SearchIndex for Index {
    async fn search(&self, name: IndexName, query: OneSearch) -> Result<Vec<JsonObject>, MeiliError> {
        let part = IndexQuery {
            q: query.q,
            filter: query.filter,
            attributes_to_search_on: query.attributes_to_search_on,
        };
        self.multi_search(name, &[part], query.limit, &query.attributes_to_retrieve).await
    }

    async fn multi_search(
        &self,
        name: IndexName,
        queries: &[IndexQuery],
        limit: usize,
        retrieve: &[String],
    ) -> Result<Vec<JsonObject>, MeiliError> {
        let index = self.corpus(source(name)?);
        loop {
            let mut pending = match madops_base::front::blocking(|| {
                let corpus = index.read().unwrap_or_else(PoisonError::into_inner);
                match *corpus.readiness.borrow() {
                    Readiness::Ready => Ok(corpus.search(name, queries, limit, retrieve)),
                    Readiness::Failed => Ok(Err(MeiliError::new(503, "index_unavailable", "Search index is unavailable"))),
                    Readiness::Building => Err(corpus.readiness.subscribe()),
                }
            }) {
                Ok(result) => return result,
                Err(waiting) => waiting,
            };
            let _ = pending.changed().await;
        }
    }

    async fn delete_documents(&self, name: IndexName, ids: &[String]) -> Result<(), MeiliError> {
        let source = source(name)?;
        if let Some(removals) = &self.removals {
            removals
                .send(source, ids)
                .await
                .map_err(|error| MeiliError::new(500, "unknown", error.to_string()))?;
        }
        self.write(source, Vec::new(), ids);
        Ok(())
    }
}
