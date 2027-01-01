// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, LazyLock, RwLock};

use indexmap::{IndexMap, IndexSet};
use madops_base_core::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::tool::{BoxFuture, RoleAction};
use madops_base_core::visibility::{RecordAssignment, RecordVisibility, is_record_visible};
use madops_base_schema as z;
use serde_json::{Value, json};

use crate::access::{is_admin, may_do_all, may_do_to_record};
use crate::kinds::{KINDS, KindSpec, resolve_kind};
use crate::named::names_shown;
use crate::schemas::ID;
use crate::state::{RecordInfo, find_records};
use crate::util::{Place, db_of, invalid, one, rows, text};

#[derive(Clone, Debug, PartialEq)]
pub struct TrashMove {
    pub id: String,
    pub kind: String,
    pub was: Option<String>,
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrashFollower {
    pub id: String,
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordMerge {
    pub kind: String,
    pub kept_id: String,
    pub merged_id: String,
    pub kept_owner_id: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OwnerChange {
    pub id: String,
    pub kind: String,
    pub was: Option<String>,
    pub owner_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnerFollowOn {
    pub id: String,
    pub owner_id: Option<Option<String>>,
    pub add_followers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MergeCheck {
    pub moves: IndexMap<String, i64>,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TimelineEntry {
    pub id: String,
    pub type_: String,
    pub at: String,
    pub ref_id: Option<String>,
    pub field: Option<String>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConversationRef {
    pub conversation_id: String,
    pub message_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TimelineSubject {
    pub record: RecordInfo,
    pub types: Vec<String>,
    pub conversations: Vec<ConversationRef>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UndoLine {
    pub record_kind: String,
    pub record_id: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DefinedField {
    pub field: String,
    pub column: Option<String>,
    pub noun: String,
    pub next: String,
    pub rules: IndexMap<String, Value>,
    pub gone: Option<HashSet<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkTarget {
    pub id: String,
    pub parts: Vec<String>,
}

pub type Where = Arc<dyn Fn(&mut dyn FnMut(Value) -> String) -> String + Send + Sync>;
pub type Owned = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Clone, Default)]
pub struct Sight {
    pub where_: Option<Where>,
    pub owned: Option<Owned>,
}

#[derive(Clone, Default)]
pub struct KindSight {
    pub where_: Option<Where>,
    pub owned: Option<Owned>,
    pub none: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BulkOutcome {
    pub outcome: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BulkApplied {
    pub lines: Vec<ChangeLine>,
    pub events: Vec<BusinessEventInput>,
    pub outcomes: IndexMap<String, BulkOutcome>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Holding {
    pub user_id: String,
    pub sub_account_id: String,
    pub kind: String,
    pub count: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GiveTo {
    pub from: String,
    pub to: Vec<String>,
}

impl GiveTo {
    pub fn next(&self, turn: &mut usize) -> Option<String> {
        *turn += 1;
        self.to.get((*turn - 1) % self.to.len().max(1)).cloned()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotFree {
    pub record_id: String,
    pub user_id: String,
    pub name: String,
    pub start: String,
    pub when: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Given {
    pub counts: BTreeMap<String, BTreeMap<String, i64>>,
    pub not_free: Vec<NotFree>,
}

impl Given {
    pub fn add(&mut self, user_id: Option<&str>, kind: &str) {
        *self.counts.entry(user_id.unwrap_or("").to_owned()).or_default().entry(kind.to_owned()).or_insert(0) += 1;
    }
}

type Fut<T> = BoxFuture<Result<T, Error>>;

#[derive(Clone)]
pub struct Leaving {
    pub held: Arc<dyn Fn(Db, String, Vec<String>) -> Fut<Vec<Holding>> + Send + Sync>,
    pub give: Arc<dyn Fn(Ctx, Place, GiveTo) -> Fut<Given> + Send + Sync>,
}

#[derive(Clone)]
pub struct OwnConnection {
    pub sub_account_id: String,
    pub name: String,
    pub shared: bool,
    pub ended: bool,
}

#[derive(Clone)]
pub struct OwnConnections {
    pub held: Arc<dyn Fn(Db, String, String) -> Fut<Vec<OwnConnection>> + Send + Sync>,
    pub follow: Arc<dyn Fn(Ctx, Place, String, bool) -> Fut<()> + Send + Sync>,
}

#[derive(Clone)]
pub struct KindBulk {
    pub fields: Vec<String>,
    pub check: Arc<dyn Fn(Ctx, Place, String, Value) -> Fut<()> + Send + Sync>,
    pub apply: Arc<dyn Fn(Db, Place, Vec<String>, String, Value, i64) -> Fut<BulkApplied> + Send + Sync>,
}

pub type SeesHook = Arc<dyn Fn(Ctx, Place, Vec<RecordInfo>) -> Fut<HashSet<String>> + Send + Sync>;
pub type QueryHook = Arc<dyn Fn(Ctx, Place, bool) -> Fut<Sight> + Send + Sync>;
#[derive(Clone, Debug, PartialEq)]
pub struct Ahead {
    pub record_id: String,
    pub id: String,
    pub words: String,
    pub paid: Option<Paid>,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Paid {
    pub payment_ids: Vec<String>,
    pub stay_ids: Vec<String>,
    pub micros: i64,
    pub kept_micros: i64,
    pub currency: String,
    pub back_micros: i64,
    pub whole: bool,
    pub promised: bool,
}

pub type AheadHook = Arc<dyn Fn(Db, Place, Vec<String>, i64) -> Fut<Vec<Ahead>> + Send + Sync>;
pub type FollowersHook = Arc<dyn Fn(Db, Place, Vec<TrashMove>) -> Fut<Vec<TrashFollower>> + Send + Sync>;
pub type OwnerChangedHook = Arc<dyn Fn(Db, Place, Vec<OwnerChange>) -> Fut<Vec<OwnerFollowOn>> + Send + Sync>;
pub type OwnerPartnersHook = Arc<dyn Fn(Db, Place, Vec<String>) -> Fut<Vec<String>> + Send + Sync>;
pub type FollowOnsHook = Arc<dyn Fn(Db, Place, Vec<String>) -> Fut<IndexSet<String>> + Send + Sync>;
pub type MergedHook = Arc<dyn Fn(Ctx, Place, RecordMerge) -> Fut<()> + Send + Sync>;
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntriesMoved {
    pub message_ids: Vec<String>,
    pub call_ids: Vec<String>,
    pub from_id: String,
    pub to_id: String,
}

pub type EntriesMovedHook = Arc<dyn Fn(Ctx, Place, EntriesMoved) -> Fut<()> + Send + Sync>;
pub type MergeCheckHook = Arc<dyn Fn(Ctx, Place, RecordMerge) -> Fut<MergeCheck> + Send + Sync>;
pub type BeforeUndoLockHook = Arc<dyn Fn(Db, Place, Vec<UndoLine>) -> Fut<()> + Send + Sync>;
pub type SeesObjectsHook = Arc<dyn Fn(Ctx, Place, Vec<String>) -> Fut<HashSet<String>> + Send + Sync>;
pub type SeesLoggedHook = Arc<dyn Fn(Ctx, Vec<String>) -> Fut<HashSet<String>> + Send + Sync>;
pub type LoggedAsHook = Arc<dyn Fn(Ctx, Place, Value, BTreeSet<String>) -> Fut<Value> + Send + Sync>;
pub type AccountLoggedAsHook = Arc<dyn Fn(Ctx, Value) -> Fut<Value> + Send + Sync>;
pub type NotificationNamesHook = Arc<dyn Fn(Ctx, Place, Vec<String>) -> Fut<BTreeMap<String, String>> + Send + Sync>;
pub type TimelineHook = Arc<dyn Fn(Ctx, Place, TimelineSubject) -> Fut<Vec<TimelineEntry>> + Send + Sync>;
#[derive(Clone, Debug, Default)]
pub struct SaidChanges {
    pub told: &'static [&'static str],
    pub words: Vec<String>,
}

pub type SaidChangesHook = Arc<dyn Fn(Db, Place, Value, Value, BTreeSet<String>) -> Fut<SaidChanges> + Send + Sync>;
pub type LinkableHook = Arc<dyn Fn(Ctx, Place, Vec<LinkTarget>) -> Fut<IndexMap<String, HashSet<String>>> + Send + Sync>;
pub type DefinedHook = Arc<dyn Fn(Db, Place) -> Fut<Vec<DefinedField>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct KindHooks {
    pub sees: Option<SeesHook>,
    pub query_admin: Option<String>,
    pub query: Option<QueryHook>,
    pub followers: Option<FollowersHook>,
    pub ahead: Option<AheadHook>,
    pub owner_changed: Option<OwnerChangedHook>,
    pub owner_partners: Option<OwnerPartnersHook>,
    pub follow_ons_of: Option<FollowOnsHook>,
    pub merged: Option<MergedHook>,
    pub merge_check: Option<MergeCheckHook>,
    pub entries_moved: Option<EntriesMovedHook>,
    pub before_undo_lock: Option<BeforeUndoLockHook>,
    pub bulk: Option<KindBulk>,
    pub sees_objects: Option<SeesObjectsHook>,
    pub read_by: Option<String>,
    pub private: bool,
    pub hidden_with: Option<String>,
    pub sees_logged: Option<SeesLoggedHook>,
    pub in_reach: Option<SeesLoggedHook>,
    pub logged_as: Option<LoggedAsHook>,
    pub account_logged_as: Option<AccountLoggedAsHook>,
    pub notification_names: Option<NotificationNamesHook>,
    pub timeline: Option<TimelineHook>,
    pub said_changes: Option<SaidChangesHook>,
    pub linkable: Option<LinkableHook>,
    pub defined: Option<DefinedHook>,
    pub leaving: Option<Leaving>,
    pub own: Option<OwnConnections>,
}

impl KindHooks {
    fn keys(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut add = |set: bool, key: &'static str| {
            if set {
                out.push(key);
            }
        };
        add(self.sees.is_some(), "sees");
        add(self.query_admin.is_some(), "queryAdmin");
        add(self.query.is_some(), "query");
        add(self.followers.is_some(), "followers");
        add(self.ahead.is_some(), "ahead");
        add(self.owner_changed.is_some(), "ownerChanged");
        add(self.owner_partners.is_some(), "ownerPartners");
        add(self.follow_ons_of.is_some(), "followOnsOf");
        add(self.merged.is_some(), "merged");
        add(self.merge_check.is_some(), "mergeCheck");
        add(self.entries_moved.is_some(), "entriesMoved");
        add(self.before_undo_lock.is_some(), "beforeUndoLock");
        add(self.bulk.is_some(), "bulk");
        add(self.sees_objects.is_some(), "seesObjects");
        add(self.read_by.is_some(), "readBy");
        add(self.private, "private");
        add(self.hidden_with.is_some(), "hiddenWith");
        add(self.sees_logged.is_some(), "seesLogged");
        add(self.in_reach.is_some(), "inReach");
        add(self.logged_as.is_some(), "loggedAs");
        add(self.account_logged_as.is_some(), "accountLoggedAs");
        add(self.notification_names.is_some(), "notificationNames");
        add(self.timeline.is_some(), "timeline");
        add(self.said_changes.is_some(), "saidChanges");
        add(self.linkable.is_some(), "linkable");
        add(self.defined.is_some(), "defined");
        add(self.leaving.is_some(), "leaving");
        add(self.own.is_some(), "own");
        out
    }

    fn assign(&mut self, other: &KindHooks) {
        macro_rules! take {
            ($($field:ident),*) => { $( if other.$field.is_some() { self.$field = other.$field.clone(); } )* };
        }
        take!(
            sees,
            query_admin,
            query,
            followers,
            ahead,
            owner_changed,
            owner_partners,
            follow_ons_of,
            merged,
            merge_check,
            entries_moved,
            before_undo_lock,
            bulk,
            sees_objects,
            read_by,
            hidden_with,
            sees_logged,
            in_reach,
            logged_as,
            account_logged_as,
            notification_names,
            timeline,
            said_changes,
            linkable,
            defined,
            leaving,
            own
        );
        if other.private {
            self.private = true;
        }
    }
}

const SHARED_HOOKS: [&str; 8] = ["loggedAs", "merged", "beforeUndoLock", "followers", "ownerChanged", "ownerPartners", "timeline", "mergeCheck"];

#[derive(Default)]
struct Registry {
    registered: IndexMap<String, Arc<KindHooks>>,
    registrations: IndexMap<String, IndexMap<String, KindHooks>>,
}

static REGISTRY: LazyLock<RwLock<Registry>> = LazyLock::new(|| RwLock::new(Registry::default()));

fn registered() -> Vec<(String, Arc<KindHooks>)> {
    REGISTRY.read().unwrap_or_else(std::sync::PoisonError::into_inner).registered.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

pub fn register_kind_hooks(kind: &str, hooks: KindHooks, by: &str) {
    let mut registry = REGISTRY.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut own = registry.registrations.get(kind).cloned().unwrap_or_default();
    own.insert(by.to_owned(), hooks);
    let composed = composed_hooks(kind, &own);
    registry.registered.insert(kind.to_owned(), Arc::new(composed));
    registry.registrations.insert(kind.to_owned(), own);
}

fn composed_hooks(kind: &str, own: &IndexMap<String, KindHooks>) -> KindHooks {
    let all: Vec<&KindHooks> = own.values().collect();
    if all.len() == 1 {
        return all[0].clone();
    }
    let mut givers: IndexMap<&'static str, Vec<String>> = IndexMap::new();
    for (by, hooks) in own {
        for key in hooks.keys() {
            givers.entry(key).or_default().push(if by.is_empty() { "an unnamed module".to_owned() } else { by.clone() });
        }
    }
    for (key, list) in &givers {
        if list.len() > 1 && !SHARED_HOOKS.contains(key) {
            panic!("The kind '{kind}' is given its '{key}' hook by {}; only {} compose.", list.join(" and "), SHARED_HOOKS.join(", "));
        }
    }
    let mut out = KindHooks::default();
    for hooks in &all {
        out.assign(hooks);
    }
    let logged_as: Vec<LoggedAsHook> = all.iter().filter_map(|h| h.logged_as.clone()).collect();
    if logged_as.len() > 1 {
        out.logged_as = Some(Arc::new(move |ctx, place, snapshot, hidden| {
            let hooks = logged_as.clone();
            Box::pin(async move {
                let mut shown = snapshot;
                for hook in hooks {
                    shown = hook(ctx.clone(), place.clone(), shown, hidden.clone()).await?;
                }
                Ok(shown)
            })
        }));
    }
    let merged: Vec<MergedHook> = all.iter().filter_map(|h| h.merged.clone()).collect();
    if merged.len() > 1 {
        out.merged = Some(Arc::new(move |ctx, place, merge| {
            let hooks = merged.clone();
            Box::pin(async move {
                for hook in hooks {
                    hook(ctx.clone(), place.clone(), merge.clone()).await?;
                }
                Ok(())
            })
        }));
    }
    let before: Vec<BeforeUndoLockHook> = all.iter().filter_map(|h| h.before_undo_lock.clone()).collect();
    if before.len() > 1 {
        out.before_undo_lock = Some(Arc::new(move |db, place, lines| {
            let hooks = before.clone();
            Box::pin(async move {
                for hook in hooks {
                    hook(db.clone(), place.clone(), lines.clone()).await?;
                }
                Ok(())
            })
        }));
    }
    let followers: Vec<FollowersHook> = all.iter().filter_map(|h| h.followers.clone()).collect();
    if followers.len() > 1 {
        out.followers = Some(Arc::new(move |db, place, moved| {
            let hooks = followers.clone();
            Box::pin(async move {
                let mut found = Vec::new();
                for hook in hooks {
                    found.extend(hook(db.clone(), place.clone(), moved.clone()).await?);
                }
                Ok(found)
            })
        }));
    }
    let owner_changed: Vec<OwnerChangedHook> = all.iter().filter_map(|h| h.owner_changed.clone()).collect();
    if owner_changed.len() > 1 {
        out.owner_changed = Some(Arc::new(move |db, place, changes| {
            let hooks = owner_changed.clone();
            Box::pin(async move {
                let mut found = Vec::new();
                for hook in hooks {
                    found.extend(hook(db.clone(), place.clone(), changes.clone()).await?);
                }
                Ok(found)
            })
        }));
    }
    let partners: Vec<OwnerPartnersHook> = all.iter().filter_map(|h| h.owner_partners.clone()).collect();
    if partners.len() > 1 {
        out.owner_partners = Some(Arc::new(move |db, place, ids| {
            let hooks = partners.clone();
            Box::pin(async move {
                let mut found = Vec::new();
                for hook in hooks {
                    found.extend(hook(db.clone(), place.clone(), ids.clone()).await?);
                }
                Ok(found)
            })
        }));
    }
    let timeline: Vec<TimelineHook> = all.iter().filter_map(|h| h.timeline.clone()).collect();
    if timeline.len() > 1 {
        out.timeline = Some(Arc::new(move |ctx, place, subject| {
            let hooks = timeline.clone();
            Box::pin(async move {
                let mut found = Vec::new();
                for hook in hooks {
                    found.extend(hook(ctx.clone(), place.clone(), subject.clone()).await?);
                }
                Ok(found)
            })
        }));
    }
    let checks: Vec<MergeCheckHook> = all.iter().filter_map(|h| h.merge_check.clone()).collect();
    if checks.len() > 1 {
        out.merge_check = Some(Arc::new(move |ctx, place, merge| {
            let hooks = checks.clone();
            Box::pin(async move {
                let mut total = MergeCheck::default();
                for hook in hooks {
                    let found = hook(ctx.clone(), place.clone(), merge.clone()).await?;
                    for (name, n) in found.moves {
                        *total.moves.entry(name).or_insert(0) += n;
                    }
                    total.blockers.extend(found.blockers);
                }
                Ok(total)
            })
        }));
    }
    out
}

pub fn hooks_of(kind: &str) -> Option<Arc<KindHooks>> {
    REGISTRY.read().unwrap_or_else(std::sync::PoisonError::into_inner).registered.get(kind).cloned()
}

pub async fn timeline_of(ctx: &Ctx, place: &Place, subject: &TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    let mut out = Vec::new();
    for (_, hooks) in registered() {
        if let Some(timeline) = &hooks.timeline {
            out.extend(timeline(ctx.clone(), place.clone(), subject.clone()).await?);
        }
    }
    Ok(out)
}

pub fn trash_followers() -> Vec<FollowersHook> {
    registered().into_iter().filter_map(|(_, h)| h.followers.clone()).collect()
}

pub fn all_hooks() -> Vec<(String, Arc<KindHooks>)> {
    registered()
}

pub async fn ahead_of(db: &Db, place: &Place, ids: &[String], now: i64) -> Result<Vec<Ahead>, Error> {
    let mut out = Vec::new();
    for (_, hooks) in registered() {
        if let Some(hook) = hooks.ahead.as_ref().filter(|_| !ids.is_empty()) {
            out.extend(hook(db.clone(), place.clone(), ids.to_vec(), now).await?);
        }
    }
    Ok(out)
}

pub fn owner_followers() -> Vec<OwnerChangedHook> {
    registered().into_iter().filter_map(|(_, h)| h.owner_changed.clone()).collect()
}

pub fn owner_partners() -> Vec<OwnerPartnersHook> {
    registered().into_iter().filter_map(|(_, h)| h.owner_partners.clone()).collect()
}

pub async fn hold_before_undo(db: &Db, place: &Place, lines: &[UndoLine]) -> Result<(), Error> {
    if lines.is_empty() {
        return Ok(());
    }
    for (_, hooks) in registered() {
        if let Some(hook) = &hooks.before_undo_lock {
            hook(db.clone(), place.clone(), lines.to_vec()).await?;
        }
    }
    Ok(())
}

pub async fn follow_on_records(db: &Db, place: &Place, kind: &str, ids: &[String]) -> Result<IndexSet<String>, Error> {
    match hooks_of(kind).and_then(|h| h.follow_ons_of.clone()) {
        Some(hook) if !ids.is_empty() => hook(db.clone(), place.clone(), ids.to_vec()).await,
        _ => Ok(IndexSet::new()),
    }
}

pub async fn follow_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    for (_, hooks) in registered() {
        if let Some(hook) = &hooks.merged {
            hook(ctx.clone(), place.clone(), merge.clone()).await?;
        }
    }
    Ok(())
}

pub async fn follow_entries(ctx: &Ctx, place: &Place, moved: &EntriesMoved) -> Result<(), Error> {
    for (_, hooks) in registered() {
        if let Some(hook) = &hooks.entries_moved {
            hook(ctx.clone(), place.clone(), moved.clone()).await?;
        }
    }
    Ok(())
}

pub async fn check_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<MergeCheck, Error> {
    let mut total = MergeCheck::default();
    for (_, hooks) in registered() {
        let Some(hook) = &hooks.merge_check else { continue };
        let found = hook(ctx.clone(), place.clone(), merge.clone()).await?;
        for (name, n) in found.moves {
            *total.moves.entry(name).or_insert(0) += n;
        }
        total.blockers.extend(found.blockers);
    }
    Ok(total)
}

pub async fn merged_into(db: &Db, place: &Place, id: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "WITH RECURSIVE gone AS (
           SELECT $3::uuid AS id
           UNION
           SELECT r.id FROM gone g
             JOIN activity_log_lines k ON k.account_id = $2 AND k.sub_account_id = $1 AND k.record_kind = 'contact' AND k.record_id = g.id
              AND k.before ? 'attached' AND k.before ->> 'deletedAt' IS NULL AND k.after ->> 'deletedAt' IS NULL
             JOIN activity_log_lines m ON m.account_id = k.account_id AND m.entry_id = k.entry_id AND m.sub_account_id = $1 AND m.record_kind = 'contact'
              AND m.record_id <> k.record_id AND m.before ? 'attached' AND m.before ->> 'deletedAt' IS NULL
             JOIN records r ON r.sub_account_id = $1 AND r.account_id = $2 AND r.id = m.record_id AND r.deleted_at = (m.after ->> 'deletedAt')::timestamptz
             JOIN contacts c ON c.sub_account_id = $1 AND c.account_id = $2 AND c.id = r.id AND c.erased_at IS NULL)
         SELECT id FROM gone WHERE id <> $3 ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn chat_made(db: &Db, place: &Place, id: &str, chat: Option<&str>) -> Result<bool, Error> {
    let made = one(
        db,
        "SELECT 1 AS made FROM activity_log_lines l WHERE l.account_id = $2 AND l.sub_account_id = $1 AND l.record_kind = 'contact' AND l.record_id = $3 AND l.before IS NULL
           AND l.after -> 'handles' @> jsonb_build_array(jsonb_strip_nulls(jsonb_build_object('channel', 'live-chat', 'value', $4::text)))
           AND NOT EXISTS (SELECT 1 FROM activity_log_lines k WHERE k.account_id = $2 AND k.sub_account_id = $1 AND k.record_kind = 'contact' AND k.record_id = $3
             AND k.before ? 'attached' AND k.before ->> 'deletedAt' IS NULL AND k.after ->> 'deletedAt' IS NULL)",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from(chat.map(str::to_owned))],
    )
    .await?;
    Ok(made.is_some())
}

pub async fn joined_away(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<IndexMap<String, Value>, Error> {
    let found = rows(
        db,
        "SELECT DISTINCT ON (r.id) r.id, k.record_id AS kept_id, m.entry_id FROM records r
         JOIN activity_log_lines m ON m.account_id = $2 AND m.sub_account_id = $1 AND m.record_kind = r.kind AND m.record_id = r.id
          AND m.before ? 'attached' AND m.before ->> 'deletedAt' IS NULL AND r.deleted_at = (m.after ->> 'deletedAt')::timestamptz
         JOIN activity_log_lines k ON k.account_id = m.account_id AND k.entry_id = m.entry_id AND k.sub_account_id = $1 AND k.record_kind = m.record_kind
          AND k.record_id <> m.record_id AND k.before ? 'attached' AND k.before ->> 'deletedAt' IS NULL AND k.after ->> 'deletedAt' IS NULL
         JOIN activity_log e ON e.account_id = m.account_id AND e.id = m.entry_id
         WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = ANY ($3::uuid[]) AND r.deleted_at IS NOT NULL
         ORDER BY r.id, e.at DESC, e.id DESC",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    let kept: Vec<String> = found.iter().map(|r| r.string("kept_id")).collect();
    let records: Vec<RecordInfo> = find_records(db, place, &kept, false).await?.into_values().collect();
    let seen: Vec<String> = seen_ids(ctx, place, &records).await?.into_iter().collect();
    let names = names_shown(ctx, place, &seen).await?;
    Ok(found
        .iter()
        .map(|r| {
            let kept = r.string("kept_id");
            let name = names.get(&kept);
            (r.string("id"), json!({ "id": name.map(|_| &kept), "name": name, "entryId": r.string("entry_id") }))
        })
        .collect())
}

pub fn joined_schema() -> z::Schema {
    z::object([("id", ID.clone().nullable()), ("name", z::string().nullable()), ("entryId", ID.clone())])
        .optional()
        .describe("In the trash because it was merged into this one, which has everything of it: activity-log.undo with entryId brings it back.")
}

pub async fn refuse_joined(ctx: &Ctx, db: &Db, place: &Place, id: &str, name: &str) -> Result<(), Error> {
    let Some(kept) = joined_away(ctx, db, place, &[id.to_owned()]).await?.shift_remove(id) else { return Ok(()) };
    let entry = kept["entryId"].as_str().unwrap_or_default();
    let into = kept["name"].as_str().unwrap_or("another one you may not see");
    Err(invalid("id", format!("{name} was merged into {into}, which has everything of theirs now, so there is nothing to restore. Undo the merge instead: activity-log.undo with entryId {entry}.")).into())
}

pub async fn count_moves(ctx: &Ctx, place: &Place, merge: &RecordMerge, counts: &[(&str, &str)]) -> Result<MergeCheck, Error> {
    let mut check = MergeCheck::default();
    if merge.kind == "contact" {
        for (what, sql) in counts {
            let found = one(db_of(ctx)?, sql, &[text(&place.sub_account_id), text(&place.account_id), text(&merge.merged_id)]).await?;
            check.moves.insert((*what).to_owned(), found.and_then(|row| row.i64("n")).unwrap_or(0));
        }
    }
    Ok(check)
}

pub fn can_see(ctx: &Ctx, id: Option<&str>, owner_id: Option<&str>, follower_ids: &[String]) -> bool {
    can_see_with(&ctx.visibility, id, owner_id, follower_ids)
}

pub fn can_see_with(visibility: &RecordVisibility, id: Option<&str>, owner_id: Option<&str>, follower_ids: &[String]) -> bool {
    is_record_visible(
        visibility,
        &RecordAssignment {
            id: id.map(str::to_owned),
            owner_ids: owner_id.filter(|o| !o.is_empty()).map(|o| vec![o.to_owned()]).unwrap_or_default(),
            follower_ids: follower_ids.to_vec(),
        },
    )
}

pub async fn seen_ids(ctx: &Ctx, place: &Place, records: &[RecordInfo]) -> Result<IndexSet<String>, Error> {
    let mut out = IndexSet::new();
    let mut by_kind: IndexMap<String, Vec<RecordInfo>> = IndexMap::new();
    for record in records {
        by_kind.entry(record.kind.clone()).or_default().push(record.clone());
    }
    for (kind, list) in by_kind {
        collect_visible_kind(ctx, place, &kind, &list, &mut out).await?;
    }
    Ok(out)
}

const CUSTOM_KIND_PREFIX: &str = "custom:";

pub async fn collect_visible_kind(ctx: &Ctx, place: &Place, kind: &str, list: &[RecordInfo], out: &mut IndexSet<String>) -> Result<Option<String>, Error> {
    if let Some(hidden) = hidden_kind_module(ctx, place, kind).await? {
        return Ok(Some(hidden));
    }
    match hooks_of(kind).and_then(|h| h.sees.clone()) {
        Some(sees) => out.extend(sees(ctx.clone(), place.clone(), list.to_vec()).await?),
        None => {
            for record in list {
                if can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids) {
                    out.insert(record.id.clone());
                }
            }
        }
    }
    if kind.starts_with(CUSTOM_KIND_PREFIX) {
        let unseen: Vec<String> = list.iter().map(|r| r.id.clone()).filter(|id| !out.contains(id)).collect();
        out.extend(linked_to_named(ctx, place, &unseen).await?);
    }
    Ok(None)
}

pub async fn linked_to_named(ctx: &Ctx, _place: &Place, ids: &[String]) -> Result<IndexSet<String>, Error> {
    let named = ctx.visibility.record_ids.clone().unwrap_or_default();
    if ids.is_empty() || named.is_empty() {
        return Ok(IndexSet::new());
    }
    let found = rows(db_of(ctx)?, "SELECT t::text AS id FROM permissions.linked_custom_records($1::uuid[], $2::uuid[]) t", &[Param::array(ids), Param::array(&named)]).await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn hidden_kind_module(ctx: &Ctx, place: &Place, kind: &str) -> Result<Option<String>, Error> {
    let spec = resolve_kind(db_of(ctx)?, place, kind).await?;
    Ok(if sees_kind(ctx, place, kind, &spec.module).await? { None } else { Some(spec.module.clone()) })
}

fn module_off(ctx: &Ctx, module: &str) -> bool {
    ctx.visibility.modules_off.as_ref().is_some_and(|off| off.iter().any(|m| m == module))
}

async fn sees_kind(ctx: &Ctx, place: &Place, kind: &str, module: &str) -> Result<bool, Error> {
    if module_off(ctx, module) {
        return Ok(false);
    }
    Ok(kind == "contact" || views_module(ctx, place, module).await?)
}

pub async fn read_kind_rights(ctx: &Ctx, place: &Place, kinds: Option<&[String]>, search: Option<&IndexMap<String, Arc<KindSpec>>>) -> Result<BTreeMap<String, bool>, Error> {
    let all: Vec<String> = match kinds {
        Some(kinds) => kinds.to_vec(),
        None => KINDS.iter().map(|(k, _)| k.clone()).collect(),
    };
    let mut admins: IndexSet<String> = IndexSet::new();
    for kind in &all {
        if search.is_some() {
            if let Some(admin) = hooks_of(kind).and_then(|h| h.query_admin.clone()).filter(|a| !a.is_empty()) {
                admins.insert(admin);
            }
        }
    }
    let rights: Vec<(String, RoleAction)> = admins.iter().map(|m| (m.clone(), RoleAction::ManageSettings)).collect();
    let allowed = may_do_all(ctx, place, &rights).await?;
    Ok(rights.iter().zip(allowed).map(|((module, _), may)| (module.clone(), may)).collect())
}

async fn views_module(ctx: &Ctx, place: &Place, module: &str) -> Result<bool, Error> {
    may_do_to_record(ctx, place, module, RoleAction::View).await
}

pub async fn kind_hidden(ctx: &Ctx, place: &Place, kind: &str) -> Result<bool, Error> {
    Ok(hidden_kind_module(ctx, place, kind).await?.is_some())
}

pub async fn sees_record(ctx: &Ctx, place: &Place, record: &RecordInfo) -> Result<bool, Error> {
    Ok(seen_ids(ctx, place, std::slice::from_ref(record)).await?.contains(&record.id))
}

pub async fn unseen_objects(ctx: &Ctx, place: Option<&Place>, objects: &[(String, String)]) -> Result<IndexSet<String>, Error> {
    let mut by_kind: IndexMap<String, IndexSet<String>> = IndexMap::new();
    for (kind, id) in objects {
        let hooks = hooks_of(kind);
        let asks = hooks.as_ref().is_some_and(|h| h.sees_logged.is_some() || (place.is_some() && h.sees_objects.is_some()));
        if !asks {
            continue;
        }
        by_kind.entry(kind.clone()).or_default().insert(id.clone());
    }
    let mut out = IndexSet::new();
    for (kind, ids) in by_kind {
        let hooks = hooks_of(&kind);
        let asked: Vec<String> = ids.iter().cloned().collect();
        let logged = match hooks.as_ref().and_then(|h| h.sees_logged.clone()) {
            Some(hook) => Some(hook(ctx.clone(), asked.clone()).await?),
            None => None,
        };
        let objects = match (place, hooks.as_ref().and_then(|h| h.sees_objects.clone())) {
            (Some(place), Some(hook)) => Some(hook(ctx.clone(), place.clone(), asked.clone()).await?),
            _ => None,
        };
        for id in ids {
            if logged.as_ref().is_some_and(|l| !l.contains(&id)) || objects.as_ref().is_some_and(|o| !o.contains(&id)) {
                out.insert(id);
            }
        }
    }
    Ok(out)
}

pub async fn out_of_reach(ctx: &Ctx, objects: &[(String, String)]) -> Result<IndexSet<String>, Error> {
    let mut by_kind: IndexMap<&String, IndexSet<String>> = IndexMap::new();
    for (kind, id) in objects {
        by_kind.entry(kind).or_default().insert(id.clone());
    }
    let mut out = IndexSet::new();
    for (kind, ids) in by_kind {
        let Some(hook) = hooks_of(kind).and_then(|h| h.in_reach.clone()) else { continue };
        let reached = hook(ctx.clone(), ids.iter().cloned().collect()).await?;
        out.extend(ids.into_iter().filter(|id| !reached.contains(id)));
    }
    Ok(out)
}

pub fn kinds_hidden_from(visibility: &RecordVisibility, kinds: &[String]) -> IndexSet<String> {
    let hidden = madops_base_shared::with_other_forms_set(visibility.hidden_fields.iter());
    let mut out = IndexSet::new();
    for kind in kinds {
        if let Some(field) = hooks_of(kind).and_then(|h| h.hidden_with.clone()) {
            if hidden.contains(&field) {
                out.insert(kind.clone());
            }
        }
    }
    out
}

pub async fn sight_of(ctx: &Ctx, place: &Place, kind: &str) -> Result<Sight, Error> {
    query_sight(ctx, place, kind, None).await
}

async fn query_sight(ctx: &Ctx, place: &Place, kind: &str, management: Option<&BTreeMap<String, bool>>) -> Result<Sight, Error> {
    let Some(hooks) = hooks_of(kind) else { return Ok(Sight::default()) };
    let Some(query) = hooks.query.clone() else { return Ok(Sight::default()) };
    let admin = match &hooks.query_admin {
        None => false,
        Some(module) => match management.and_then(|m| m.get(module)) {
            Some(known) => *known,
            None => is_admin(ctx, place, Some(module)).await?,
        },
    };
    query(ctx.clone(), place.clone(), admin).await
}

pub async fn kinds_narrow(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    for (kind, hooks) in registered() {
        if hooks.query.is_some() && sight_of(ctx, place, &kind).await?.where_.is_some() {
            return Ok(true);
        }
    }
    let custom = rows(
        db_of(ctx)?,
        "SELECT DISTINCT kind FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind LIKE 'custom:%'",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let kinds: Vec<String> = KINDS.iter().map(|(k, _)| k.clone()).chain(custom.iter().map(|r| r.string("kind"))).collect();
    for kind in kinds {
        if kind_hidden(ctx, place, &kind).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn resolved_sight(ctx: &Ctx, place: &Place, kind: &str, module: &str, management: Option<&BTreeMap<String, bool>>) -> Result<KindSight, Error> {
    let sight = query_sight(ctx, place, kind, management).await?;
    Ok(KindSight { where_: sight.where_, owned: sight.owned, none: !sees_kind(ctx, place, kind, module).await? })
}
