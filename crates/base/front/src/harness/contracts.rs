// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::Error;
use madops_base_core::tool::{Calls, Exposure, Tool, UndoRule};
use madops_base_runtime::Module;
use serde_json::{Value, json};

fn contract(t: &Tool, signed: bool) -> Value {
    let undo = match &t.undo {
        UndoRule::Tool { tool, restores_paused, remade_as, leaves } => json!({"tool":tool, "restoresPaused":restores_paused, "remadeAs":remade_as, "leaves":leaves}),
        UndoRule::None { none, leaves } => json!({"none":none, "leaves":leaves}),
    };
    let exposure = match &t.exposure {
        Exposure::All | Exposure::Unlisted { .. } => json!("all"),
        Exposure::ClosedTo { surfaces, reason } => json!({"closedTo":surfaces, "reason":reason}),
    };
    let calls = t.calls.as_ref().map(|calls| match calls {
        Calls::Any => json!("any"),
        Calls::Only(names) => json!(names),
    });
    let mut entry = json!({
        "name":t.name, "title":t.title, "description":t.description, "askedAs":t.asked_as,
        "input":madops_base_kit::input_json_schema(t), "output":madops_base_kit::output_json_schema(t),
        "scope":t.scope, "actionClass":t.action_class, "permission":t.permission, "principals":t.principals,
        "undo":undo, "tables":t.tables, "exposure":exposure, "examples":t.examples,
        "mcp":{"core":t.mcp_core}, "caps":t.caps, "calls":calls, "includes":t.includes, "nestedIn":t.nested_in,
    });
    let options = json!({
        "platformCalls":t.platform_calls,"nestedAuthority":t.nested_authority,"fromSubAccount":t.from_sub_account,
        "answersCredential":t.answers_credential.map(|path| path.map(Value::from).unwrap_or(json!(false))),
        "changesSignIn":t.changes_sign_in, "portalPart":t.portal_part,
        "copy":{"snapshots":t.copy.snapshots,"sharedItems":t.copy.shared_items,"reason":t.copy.reason},
        "sensitive":t.sensitive.as_ref().map(|s| json!({"kind":s.kind,"agentsOnly":s.agents_only,"agentsAtRunTime":s.agents_at_run_time,"conditional":s.applies_to.is_some()})).unwrap_or(json!(false)),
        "spends":t.spends.is_some(), "performs":t.performs.is_some(), "ingress":signed || t.ingress.is_some(),
        "visitor":t.visitor.as_ref().map(|v| json!({"turnstile":v.turnstile,"host":v.host,"portalHost":v.portal_host,"formOn":v.form_on,"mayCall":v.may_call,"ownObject":v.own_object,"proves":v.proves})),
        "shownOnce":t.shown_once, "notShownOnce":t.not_shown_once, "accountShared":t.account_shared, "accountIds":t.account_ids,
        "stands":t.stands.as_ref().map(|(kind,keeps)| json!({"kind":kind,"keeps":keeps})),
        "bearer":t.bearer.as_ref().map(|(paths,right)| json!({"paths":paths,"right":right})),
        "runsAs":t.runs_as.as_ref().map(|r| json!({"principal":r.principal,"through":r.through,"work":r.work,"names":r.names.map(|(kind,table,column)| json!({"kind":kind,"table":table,"column":column}))})),
        "endsAccess":t.ends_access.map(|(kind,id)| json!({(kind):id})),
        "refusesByContract":t.refuses_by_contract.map(|code| json!({"code":code})),
    });
    if let Value::Object(options) = options {
        for (key, value) in options {
            if !value.is_null() {
                entry[key] = value;
            }
        }
    }
    for (key, on) in [
        ("operatorOwn", t.operator_own), ("anyRole", t.any_role), ("callerOwn", t.caller_own), ("appOwn", t.app_own),
        ("listsPlaces", t.lists_places), ("reportsOnPlaces", t.reports_on_places), ("forAgencies", t.for_agencies),
        ("owner", t.owner), ("consent", t.consent), ("purges", t.purges), ("settles", t.settles), ("takesAway", madops_base_kit::may_take_away(t)),
    ] {
        if on { entry[key] = json!(true); }
    }
    entry
}

pub(crate) fn contracts(mut modules: Vec<Module>) -> Result<(), Error> {
    modules.push(Module::new("approvals").tools(madops_base_kit::create_approval_tools(madops_base_kit::ApprovalToolsOptions {
        clock: std::sync::Arc::new(madops_base_core::clock::SystemClock),
        shown: std::sync::Arc::new(|_, input| input.clone()),
    })));
    if let Some(name) = std::env::args().nth(2) {
        let tool = modules.iter().flat_map(|m| &m.tools).find(|t| t.name == name).ok_or_else(|| Error::other(name))?;
        let input: Value = serde_json::from_reader(std::io::stdin())?;
        let result = match std::env::args().nth(3).as_deref() {
            Some("token") => json!(tool.visitor.as_ref().and_then(|v| (v.token)(&input))),
            Some("tokens") => json!(input.as_array().ok_or_else(|| Error::other("tokens takes a list of inputs"))?.iter().map(|one| tool.visitor.as_ref().and_then(|v| (v.token)(one))).collect::<Vec<_>>()),
            Some("sensitive") => json!(tool.sensitive.as_ref().is_some_and(|s| s.applies_to.as_ref().is_none_or(|test| test(&input)))),
            Some("performs") => json!(tool.performs.iter().flat_map(|f| f(&input)).map(|a| json!({"tool":a.tool,"input":a.input})).collect::<Vec<_>>()),
            _ => return Err(Error::other("unknown tool contract")),
        };
        println!("{result}");
    } else {
        for module in modules {
            for tool in module.tools {
                let signed = module.ingresses.iter().any(|ingress| ingress.tool == tool.name);
                println!("{}", json!({"module":module.name,"tool":contract(&tool, signed)}));
            }
        }
    }
    Ok(())
}
