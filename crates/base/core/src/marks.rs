// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, Weak};

use madops_base_schema::{Def, Node, Schema};

pub(crate) struct Marks<T: Clone>(Mutex<Vec<(Weak<Node>, T)>>);

impl<T: Clone> Marks<T> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    pub(crate) fn set(&self, schema: &Schema, mark: T) {
        let mut held = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.retain(|(node, _)| node.strong_count() > 0);
        let pointer = Arc::as_ptr(&schema.0);
        match held.iter_mut().find(|(node, _)| std::ptr::eq(node.as_ptr(), pointer)) {
            Some(slot) => slot.1 = mark,
            None => held.push((Arc::downgrade(&schema.0), mark)),
        }
    }

    pub(crate) fn get(&self, schema: &Schema) -> Option<T> {
        let held = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.iter().find(|(node, _)| std::ptr::eq(node.as_ptr(), Arc::as_ptr(&schema.0))).map(|(_, mark)| mark.clone())
    }
}

pub(crate) fn inner_type(schema: &Schema) -> Option<&Schema> {
    match &schema.0.def {
        Def::Optional(inner) | Def::Nullable(inner) | Def::Default(inner, _) | Def::Prefault(inner, _) | Def::Catch(inner, _) | Def::NonOptional(inner) | Def::Readonly(inner) => Some(inner),
        _ => None,
    }
}

pub(crate) fn inner_or_out(schema: &Schema) -> Option<&Schema> {
    inner_type(schema).or(match &schema.0.def {
        Def::Pipe(_, out) => Some(out),
        _ => None,
    })
}

pub(crate) fn union_options(schema: &Schema) -> Option<&[Schema]> {
    match &schema.0.def {
        Def::Union(options) => Some(options),
        Def::DiscriminatedUnion { options, .. } => Some(options),
        _ => None,
    }
}
