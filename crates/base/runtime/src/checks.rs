// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base_core::bearer::{covered_by, credential_of, has_path, text_leaves};
use madops_base_core::event_jobs::takes_event_ids;
use madops_base_core::tenant::PrincipalKind;
use madops_base_core::tool::{ActionClass, AttemptLimit, RoleAction, TakesAway, Tool, ToolScope, UndoRule};
use madops_base_core::typed_secrets::{SECRET_LIKE, typed_secret_problems};
use madops_base_schema::{Schema, internal_fields_of, js_trim};
use regex::Regex;

use crate::places::mcp_name;

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$").expect("tool name pattern"));
static ENDS_ACCESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(keys|grants|apps|developer-apps|operator-access|users|brands\.domains|sites\.domains|sites\.backend\.users|memberships\.members|routines\.webhook|workflows\.inbound-webhooks|snapshots\.share-links|social-accounts\.invites)(\.[a-z-]+)*\.(revoke|rotate|uninstall|remove|suspend|sign-out|delete-self)$")
        .expect("ends access pattern")
});
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z_][a-z0-9_]*$").expect("identifier pattern"));

const TAKES_AWAY: [&str; 5] = [".cancel", ".delete", ".erase", ".refund", ".void"];
const MCP_NAME_MAX: usize = 64;
const MCP_META_NAMES: [&str; 5] = ["actions_search", "actions_run_read", "actions_run_write", "search", "execute"];
const RESERVED_INPUT: [&str; 2] = ["operation_id", "approval_id"];

fn only(tool: &Tool, kind: PrincipalKind) -> bool {
    tool.principals.len() == 1 && tool.principals[0] == kind
}

fn in_shape(schema: &Schema, key: &str) -> bool {
    schema.field(key).is_some() || madops_base_schema::OBJECT_PROTOTYPE.contains(&key)
}

pub(crate) struct Found {
    name: &'static str,
    pub(crate) lines: Vec<String>,
    pub(crate) refuses: bool,
}

impl Found {
    fn say(&mut self, problem: String) {
        self.lines.push(format!("{}: {problem}", self.name));
        self.refuses = true;
    }

    fn unregistered(&mut self, problem: String) {
        self.say(problem);
    }
}

pub(crate) fn check_tool(tool: &Tool, by_name: &BTreeMap<&'static str, Arc<Tool>>, named: &BTreeMap<String, &Tool>) -> Found {
    let mut out = Found { name: tool.name, lines: Vec::new(), refuses: false };
    let sensitive = tool.sensitive.is_some();
    let read = tool.action_class == ActionClass::Read;
    if !NAME.is_match(tool.name) {
        out.say("name must be \"<module>.<action>\" in lower case, without underscores".into());
    }
    if tool.principals.is_empty() {
        out.say("lists no principals".into());
    }
    if tool.portal_part.is_some() && !tool.principals.contains(&PrincipalKind::Member) {
        out.say("portalPart is the part of the Client portal a Member reaches it through, so it lists member".into());
    }
    for path in &tool.shown_once {
        if !in_shape(&tool.output, path.split('.').next().unwrap_or_default()) {
            out.say(format!("shownOnce names \"{path}\", which its output does not have"));
        }
    }
    if !tool.shown_once.is_empty() && read {
        out.say("a read keeps no replayable answer, so it shows nothing once".into());
    }
    let bearer_paths: Vec<&str> = tool.bearer.as_ref().map(|(paths, _)| paths.clone()).unwrap_or_default();
    for path in &bearer_paths {
        if !has_path(&tool.output, path) {
            out.say(format!("bearer names \"{path}\", which its output does not have"));
        }
    }
    if tool.bearer.as_ref().is_some_and(|(_, right)| *right == RoleAction::View) {
        out.say("bearer's right must be a Role action other than view: seeing a list is not holding what its items open".into());
    }
    if tool.own_code_credential.is_some() && (credential_of(tool).is_none() || tool.for_code.is_some()) {
        out.say("ownCodeCredential names the code a credential is about, so it goes only beside answersCredential, on a tool that is not itself code's way in (forCode)".into());
    }
    let leaves = text_leaves(&tool.output);
    if let Some(marked) = leaves.iter().find(|leaf| leaf.credential.is_some())
        && tool.answers_credential == Some(None)
    {
        out.say(format!("its answer's {} is a credential (credentialText), so it cannot declare answersCredential: false", marked.path));
    }
    if tool.changes_sign_in.is_some() && !only(tool, PrincipalKind::User) {
        out.say("changesSignIn is for a User's own sign-in, so its principals are user alone".into());
    }
    if read {
        let credential = credential_of(tool).is_some();
        for leaf in &leaves {
            if !leaf.bearer || credential || covered_by(&leaf.path, &bearer_paths) {
                continue;
            }
            out.say(format!("its answer's {} is a bearer value (bearerText): list it in bearer, with the right that reveals it", leaf.path));
        }
        let looks_secret: Vec<&str> = leaves.iter().filter(|leaf| !leaf.bearer && SECRET_LIKE.is_match(&leaf.key) && !covered_by(&leaf.path, &bearer_paths)).map(|leaf| leaf.path.as_str()).collect();
        if !looks_secret.is_empty() && tool.answers_credential.is_none() {
            out.say(format!(
                "its answer's {} looks like a credential or bearer value: list it in bearer (with the right that reveals it), declare answersCredential (what it lets its holder do as the caller), or answersCredential: false when it is neither",
                looks_secret.join(", ")
            ));
        }
    } else {
        let listed: Vec<&str> = tool.shown_once.iter().chain(&tool.not_shown_once).chain(&bearer_paths).copied().collect();
        for leaf in &leaves {
            if !(leaf.bearer || SECRET_LIKE.is_match(&leaf.key)) || covered_by(&leaf.path, &listed) {
                continue;
            }
            out.say(format!(
                "its answer's {} looks like a secret or bearer value: list it in shownOnce (sealed for replays), notShownOnce (readable again, or short-lived) or bearer (answered only with a right)",
                leaf.path
            ));
        }
    }
    for problem in typed_secret_problems(tool, named) {
        if problem.ends_with(", which is not registered") {
            out.unregistered(problem);
        } else {
            out.say(problem);
        }
    }
    if tool.principals.contains(&PrincipalKind::System) {
        if tool.principals.len() != 1 {
            out.say("platform jobs (system) never call tools anyone else calls: a tool made for them lists 'system' alone".into());
        }
        if sensitive {
            out.say("a tool platform jobs (system) call is never sensitive: no person can approve a job".into());
        }
        if tool.scope == ToolScope::Either {
            out.say("a tool platform jobs (system) call runs in a Sub-account or at Account level, not either".into());
        }
    }
    if !tool.platform_calls.is_empty() || !tool.on_events.is_empty() {
        if !only(tool, PrincipalKind::System) {
            out.say("a tool that acts as its Sub-account (platformCalls) or on business events (onEvents) is a platform job's: it lists 'system' alone".into());
        }
        if !tool.on_events.is_empty() && tool.scope != ToolScope::SubAccount {
            out.say("a tool on business events names at least one type and runs in a Sub-account".into());
        }
        if !tool.on_events.is_empty() && tool.when_paused.is_none() {
            out.say("a tool on business events says whether an event from a paused Sub-account is held for it or dropped (whenPaused)".into());
        }
        if !tool.on_events.is_empty() && !takes_event_ids(&tool.input) {
            out.say("a tool on business events takes the event's ids alone (EventJobInput) and reads what they name from the database, never the event's data".into());
        }
    }
    for name in &tool.platform_calls {
        match by_name.get(name) {
            None => out.unregistered(format!("platformCalls names \"{name}\", which is not registered")),
            Some(target) if !target.principals.contains(&PrincipalKind::User) => {
                out.say(format!("platformCalls names \"{name}\", which no User may call: a platform job acts as its Sub-account only through what its staff could do"));
            }
            Some(_) => {}
        }
    }
    if read {
        if !tool.tables.is_empty() {
            out.say("a read tool writes no tables".into());
        }
        if !matches!(tool.undo, UndoRule::None { .. }) {
            out.say("a read tool has no undo".into());
        }
    } else if tool.tables.is_empty() {
        out.say("a tool that changes something must declare the tables it writes".into());
    }
    match (&tool.undo, tool.action_class) {
        (UndoRule::None { none, leaves }, ActionClass::Reversible) if *none == "Reads change nothing." || !leaves.is_empty() => out.say("a reversible tool must name its undo tool, or how people change it back".into()),
        (UndoRule::Tool { tool: undo, .. }, ActionClass::Reversible) if !by_name.contains_key(undo) => out.unregistered(format!("undo tool \"{undo}\" is not registered")),
        (UndoRule::Tool { .. }, class) if class != ActionClass::Reversible => out.say(format!("only reversible tools offer undo; this one is {}", class.as_str())),
        _ => {}
    }
    let (UndoRule::None { leaves, .. } | UndoRule::Tool { leaves, .. }) = &tool.undo;
    if !leaves.is_empty() {
        if read {
            out.say("a read logs no lines for an undo to leave".into());
        }
        if leaves.iter().any(|kind| js_trim(kind).is_empty()) {
            out.say("undo.leaves names the Record kinds an undo leaves, at least one".into());
        }
    }
    if tool.ingress.is_some() {
        if !only(tool, PrincipalKind::Provider) {
            out.say("a tool that takes signed events lists exactly the principal 'provider'".into());
        }
        if read {
            out.say("a tool that takes signed events changes something".into());
        }
        if sensitive {
            out.say("a tool that takes signed events is never sensitive: no person can approve a provider event".into());
        }
    }
    if tool.app_own && !tool.principals.contains(&PrincipalKind::App) {
        out.say("a tool that is an App's own settings lists the principal 'app'".into());
    }
    if tool.caller_own && (sensitive || !tool.principals.contains(&PrincipalKind::User)) {
        out.say("a tool of the caller's own (callerOwn) is never sensitive, and a User may call it".into());
    }
    if tool.caller_own && !read && (tool.action_class != ActionClass::Reversible || tool.principals.iter().any(|kind| *kind != PrincipalKind::User)) {
        out.say("a change of the caller's own (callerOwn) is reversible and only a User calls it, for themself".into());
    }
    if tool.signs_in && (sensitive || !tool.principals.contains(&PrincipalKind::User)) {
        out.say("a tool that is part of signing in (signsIn) is never sensitive, and a User may call it".into());
    }
    if tool.any_role && (tool.sensitive.as_ref().is_some_and(|s| !s.agents_only) || tool.owner || !tool.includes.is_empty()) {
        out.say("a tool any Role takes (anyRole) is never sensitive for a person or an Owner's alone, and includes no tool: what it reads by reference is its caller's own call".into());
    }
    if tool.reports_on_places && (!read || tool.scope != ToolScope::Either) {
        out.say("a report over named Sub-accounts (reportsOnPlaces) reads at either scope".into());
    }
    if tool.lists_places && (!read || tool.scope != ToolScope::Account) {
        out.say("the read of the places the caller may work in (listsPlaces) is a read at Account scope".into());
    }
    if tool.operator_own && (!tool.principals.contains(&PrincipalKind::Operator) || sensitive) {
        out.say("a tool that is an Operator's own work too (operatorOwn) lists the principal 'operator' and is never sensitive: an Operator takes no sensitive action".into());
    }
    if tool.ends_access.is_some() && read {
        out.say("a read ends no access".into());
    }
    if tool.snapshot && !read {
        out.say("reads one snapshot (snapshot), which only a read takes".into());
    }
    if tool.ends_access.is_none() && ENDS_ACCESS.is_match(tool.name) {
        out.say("ends access by its name: it declares endsAccess, the business event the recovery journal keeps for it ({ journaled }) or why a restore cannot bring it back ({ none })".into());
    }
    if !read && matches!(tool.takes_away, TakesAway::No) && !matches!(tool.permission.action, RoleAction::Delete | RoleAction::Refund) && TAKES_AWAY.iter().any(|ending| tool.name.ends_with(ending)) {
        out.say("takes something away by its name: it declares takesAway, so an AI that has read a stranger's words asks a person before it".into());
    }
    for name in &tool.includes {
        let included = by_name.get(name);
        if included.is_some_and(|t| t.owner) && !tool.owner {
            out.say(format!("includes \"{name}\", which only an Owner takes, so it declares owner: true too"));
        }
        if included.is_some_and(|t| t.operator_own) && !tool.operator_own {
            out.say(format!(
                "includes \"{name}\", an Operator's own work in the install's own Account alone (operatorOwn): a call made as part of another tool is checked as that tool, so it declares operatorOwn too"
            ));
        }
    }
    if tool.purges {
        if !only(tool, PrincipalKind::System) {
            out.say("a tool that purges lists exactly the principal 'system'".into());
        }
        if tool.action_class != ActionClass::Irreversible {
            out.say("a tool that purges is irreversible".into());
        }
    }
    if tool.settles && !only(tool, PrincipalKind::System) {
        out.say("a tool that settles what already happened lists exactly the principal 'system'".into());
    }
    if let Some(visitor) = &tool.visitor {
        if !tool.principals.contains(&PrincipalKind::Visitor) {
            out.say("a tool hosted pages offer visitors lists the principal 'visitor'".into());
        }
        if visitor.host {
            if tool.scope == ToolScope::SubAccount {
                out.say("a page of the Brand's host itself runs at Account scope, where its visitor is".into());
            }
        } else if tool.scope == ToolScope::Account {
            out.say("a tool hosted pages offer visitors runs in a Sub-account".into());
        }
        if tool.ingress.is_some() {
            out.say("a tool takes signed events or serves visitors, not both".into());
        }
        if visitor.portal_host && !visitor.host {
            out.say("a page of the Client portal's host itself (portalHost) is a page of the Brand's host: it declares host too".into());
        }
        if visitor.own_object && visitor.host {
            out.say("a page of the Brand's host names no object of its own: ownObject needs a token".into());
        }
        if visitor.proves.is_some() && sensitive {
            out.say("a tool a visitor proves an object theirs for is never sensitive: no visitor takes a sensitive action".into());
        }
        if visitor.proves.is_some() && !visitor.may_call.is_empty() {
            out.say("a tool a visitor proves an object theirs for calls no other tool for them: it acts on that object alone".into());
        }
        for name in &visitor.may_call {
            match by_name.get(name) {
                None => out.unregistered(format!("visitor.mayCall names \"{name}\", which is not registered")),
                Some(target) if !target.principals.contains(&PrincipalKind::Visitor) => out.say(format!("visitor.mayCall names \"{name}\", which does not list the principal 'visitor'")),
                Some(target) if target.sensitive.is_some() => out.say(format!("visitor.mayCall names \"{name}\", which is sensitive: no visitor takes a sensitive action")),
                Some(_) => {}
            }
        }
    }
    for name in tool.nested_in.iter().flatten() {
        if !by_name.contains_key(name) {
            out.unregistered(format!("nestedIn names \"{name}\", which is not registered"));
        }
        if *name == tool.name {
            out.say("nestedIn names the tool itself".into());
        }
    }
    if tool.nested_in.as_ref().is_some_and(Vec::is_empty) {
        out.say("nestedIn names no tool: leave it out instead".into());
    }
    for field in internal_fields_of(&tool.input) {
        for name in &field.via {
            if !by_name.contains_key(name.as_str()) {
                out.unregistered(format!("internalField {} names \"{name}\", which is not registered", field.path.join(".")));
            }
        }
    }
    if let Some((kind, keeps)) = &tool.stands {
        if read {
            out.say("a read keeps nothing past its call: stands is for a write".into());
        }
        if kind.is_empty() {
            out.say("stands names the line kind it logs: give its kind".into());
        }
        for table in keeps {
            if !tool.tables.contains(table) {
                out.say(format!("stands keeps \"{table}\", which is not in its tables"));
            }
        }
    }
    if let Some(runs_as) = &tool.runs_as {
        let principal = runs_as.principal.as_str();
        let through = runs_as.through;
        if read {
            out.say("a read starts no work: runsAs is for a write".into());
        }
        if tool.principals.contains(&runs_as.principal) {
            out.say(format!("runsAs names '{principal}', which the tool lists itself: work that runs as another principal names one it does not list"));
        }
        if !in_shape(&tool.output, runs_as.work) {
            out.say(format!("runsAs names the work's id at \"{}\", which its answer does not have", runs_as.work));
        }
        let via = by_name.get(through);
        match via {
            None => out.unregistered(format!("runsAs names \"{through}\", which is not registered")),
            Some(via) if !via.principals.contains(&runs_as.principal) => out.say(format!("runsAs names \"{through}\", which does not list '{principal}', the principal its work runs as")),
            Some(_) => {}
        }
        if let Some((kind, table, column)) = runs_as.names {
            if js_trim(kind).is_empty() || !IDENTIFIER.is_match(table) || !IDENTIFIER.is_match(column) {
                out.say("runsAs.names gives a line kind, a table and a column by their names".into());
            } else if via.is_some_and(|via| !via.tables.contains(&table)) {
                out.say(format!("runsAs.names reads \"{table}\", which \"{through}\" does not write"));
            }
        }
    }
    if let UndoRule::Tool { restores_paused: Some(set), .. } = &tool.undo {
        if !set.values().any(|value| value.as_deref() == Some("paused")) {
            out.say("undo.restoresPaused names what its undo sets as it brings the object back paused: one field 'paused'".into());
        }
        for field in set.keys() {
            if !in_shape(&tool.output, field) {
                out.say(format!("undo.restoresPaused names \"{field}\", which its answer does not have"));
            }
        }
    }
    if let UndoRule::Tool { remade_as: Some(set), .. } = &tool.undo {
        if set.is_empty() {
            out.say("undo.remadeAs names what undoing its undo sets on the object the call made: at least one field".into());
        }
        for field in set.keys() {
            if !in_shape(&tool.output, field) {
                out.say(format!("undo.remadeAs names \"{field}\", which its answer does not have"));
            }
        }
    }
    if let Some(checked_by) = tool.checked_by {
        match by_name.get(checked_by) {
            None => out.unregistered(format!("checkedBy names \"{checked_by}\", which is not registered")),
            Some(checker) if checker.action_class != ActionClass::Read => out.say(format!("checkedBy names \"{checked_by}\", which is not a read")),
            Some(_) => {}
        }
    }
    if tool.sensitive.as_ref().is_some_and(|s| s.applies_to.is_none()) && tool.principals.contains(&PrincipalKind::LiveAiAgent) {
        out.say("Live AI agents never get sensitive tools".into());
    }
    for field in &tool.account_ids {
        if tool.scope != ToolScope::Either {
            out.say(format!("accountIds names \"{field}\", but only a tool that runs at either scope takes Account-level ids from a Sub-account session"));
        }
        if !in_shape(&tool.input, field) {
            out.say(format!("accountIds names \"{field}\", which is not an input field"));
        }
    }
    for field in &tool.account_shared {
        if tool.scope != ToolScope::Either {
            out.say(format!("accountShared names \"{field}\", but only a tool that runs at either scope uses an Account-level object from a Sub-account session"));
        }
        if !in_shape(&tool.input, field) {
            out.say(format!("accountShared names \"{field}\", which is not an input field"));
        }
        if tool.account_ids.contains(field) {
            out.say(format!("accountShared names \"{field}\", which accountIds refuses from a Sub-account session"));
        }
    }
    for reserved in RESERVED_INPUT {
        if in_shape(&tool.input, reserved) {
            out.say(format!("input may not have a \"{reserved}\" field; the runtime carries it"));
        }
    }
    if tool.examples.is_empty() {
        out.say("needs at least one example input".into());
    }
    for (index, example) in tool.examples.iter().enumerate() {
        if tool.input.parse(example).is_err() {
            out.say(format!("example {index} does not match the input schema"));
        }
    }
    out
}

pub(crate) fn mcp_name_problems(tools: &[Arc<Tool>]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut taken: HashMap<String, &str> = HashMap::new();
    for tool in tools {
        let name = mcp_name(tool.name);
        if name.encode_utf16().count() > MCP_NAME_MAX {
            problems.push(format!("{}: its MCP name {name} is longer than {MCP_NAME_MAX} characters", tool.name));
        }
        if MCP_META_NAMES.contains(&name.as_str()) {
            problems.push(format!("{}: its MCP name {name} is a meta tool's", tool.name));
        }
        if let Some(other) = taken.get(&name)
            && *other != tool.name
        {
            problems.push(format!("{}: its MCP name {name} is {other}'s too", tool.name));
        }
        taken.insert(name, tool.name);
    }
    problems
}

pub(crate) fn attempt_limit_problems(tools: &[Arc<Tool>]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut first: HashMap<&str, (&AttemptLimit, &str)> = HashMap::new();
    for tool in tools {
        let mut own = HashSet::new();
        for limit in &tool.attempt_limits {
            if !own.insert(limit.name) {
                problems.push(format!("{}: lists the attempt limit {} twice", tool.name, limit.name));
            }
            match first.get(limit.name) {
                None => {
                    first.insert(limit.name, (limit, tool.name));
                }
                Some((seen, seen_tool)) if *seen != limit => {
                    problems.push(format!("{}: its attempt limit {} differs from {seen_tool}'s; share one defineAttemptLimit constant", tool.name, limit.name));
                }
                Some(_) => {}
            }
        }
    }
    problems
}
