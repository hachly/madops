// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use crate::error::Error;

struct Keyed<T: ?Sized>(String, Arc<T>);

#[derive(Clone, Default)]
pub struct Seams(Arc<RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>>);

impl Seams {
    pub fn put<T: ?Sized + Send + Sync + 'static>(&self, value: Arc<T>) {
        self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(TypeId::of::<Arc<T>>(), Box::new(value));
    }

    pub fn find<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(&TypeId::of::<Arc<T>>()).and_then(|held| held.downcast_ref::<Arc<T>>()).cloned()
    }

    pub fn add<T: ?Sized + Send + Sync + 'static>(&self, value: Arc<T>) {
        let mut held = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let list = held.entry(TypeId::of::<Vec<Arc<T>>>()).or_insert_with(|| Box::new(Vec::<Arc<T>>::new()));
        if let Some(list) = list.downcast_mut::<Vec<Arc<T>>>() {
            list.push(value);
        }
    }

    pub fn all<T: ?Sized + Send + Sync + 'static>(&self) -> Vec<Arc<T>> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(&TypeId::of::<Vec<Arc<T>>>()).and_then(|held| held.downcast_ref::<Vec<Arc<T>>>()).cloned().unwrap_or_default()
    }

    pub fn add_keyed<T: ?Sized + Send + Sync + 'static>(&self, kind: impl Into<String>, value: Arc<T>) {
        self.add::<Keyed<T>>(Arc::new(Keyed(kind.into(), value)));
    }

    pub fn keyed<T: ?Sized + Send + Sync + 'static>(&self) -> BTreeMap<String, Arc<T>> {
        self.all::<Keyed<T>>().iter().map(|one| (one.0.clone(), one.1.clone())).collect()
    }

    pub fn get<T: ?Sized + Send + Sync + 'static>(&self) -> Result<Arc<T>, Error> {
        self.find::<T>().ok_or_else(|| Error::other(format!("Nothing provides {} here; the crate that owns it registers it at start-up.", std::any::type_name::<T>())))
    }
}
