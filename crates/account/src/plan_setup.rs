// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::kit::outbox::Waits;
use madops_base::permission::{RoleRef, Source, WorkflowIdentity};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{PLAN_SIGNUP_PREFIX, Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::Mutex;

static PLAN_PRINCIPAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^client-plan:([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$").expect("plan principal pattern"));
const CONSUMER: &str = "account.plan-setup";
const SET_UP_TOOL: &str = "client-plans.signups.set-up";
const STUCK_TOOL: &str = "client-plans.signups.stuck";
const LOAD_TOOL: &str = "client-plans.signups.load";

pub fn plan_principal_id(plan_id: &str) -> String {
    format!("client-plan:{plan_id}")
}

pub struct PlanPrincipals(pub Platform);

#[async_trait]
impl Source<WorkflowIdentity> for PlanPrincipals {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<WorkflowIdentity>, Error> {
        if tenant.principal.kind != PrincipalKind::Workflow {
            return Ok(None);
        }
        let Some(plan_id) = PLAN_PRINCIPAL.captures(&tenant.principal.id).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()) else { return Ok(None) };
        let account_id = tenant.account_id.clone();
        let row = self
            .0
            .database
            .system(|db| async move {
                Ok(db
                    .query_opt(
                        "SELECT set_up_built_in AS built_in, set_up_role_id::text AS role_id FROM client_plans WHERE account_id = $1 AND id = $2",
                        &[Param::from(account_id), Param::from(plan_id)],
                    )
                    .await?)
            })
            .await?;
        let Some(row) = row else { return Ok(None) };
        let publisher_role = match (row.str("built_in"), row.str("role_id")) {
            (Some(built_in), _) => RoleRef::BuiltIn(built_in),
            (None, Some(role_id)) => RoleRef::RoleId(role_id),
            (None, None) => return Ok(None),
        };
        Ok(Some(WorkflowIdentity { publisher_role, sub_account_id: tenant.sub_account_id.clone(), publisher_user_id: None, grant: None, limits: None }))
    }
}

struct SetupEvent {
    event_id: String,
    setup_event_id: String,
    account_id: String,
    sub_account_id: Option<String>,
    data: Value,
}

fn setup_event(r: &Row) -> SetupEvent {
    SetupEvent { event_id: r.string("event_id"), setup_event_id: r.string("setup_event_id"), account_id: r.string("account_id"), sub_account_id: r.str("sub_account_id"), data: r.value("data") }
}

const OLD_PRICE_CONFLICT: &str = "This call met another changing the same things at once and gave way; nothing was changed. Send it again with the same operation id. The payment is kept. Give the plan a set-up Role by saving it again as an Admin, or retry once that Role is fixed.";

async fn legacy_checkout_failures(platform: &Platform) -> Result<Vec<SetupEvent>, Error> {
    platform
        .database
        .system(|db| async move {
            Ok(db
                .query(
                    "SELECT stuck.event_id, paid.event_id AS setup_event_id, stuck.account_id, stuck.sub_account_id, paid.data
       FROM outbox_events stuck
       JOIN plan_signups s ON s.account_id = stuck.account_id AND s.id::text = stuck.data->>'signupId'
       JOIN client_plans p ON p.account_id = s.account_id AND p.id = s.client_plan_id
       JOIN outbox_events paid ON paid.account_id = s.account_id AND paid.kind = 'business'
        AND paid.event_type = 'client-plans.signup.paid' AND paid.data->>'setUp' = 'true'
        AND paid.data->>'signupId' = s.id::text AND paid.data->>'clientPlanId' = p.id::text
       JOIN outbox_receipts original ON original.consumer = $1 AND original.event_id = paid.event_id
      WHERE stuck.kind = 'business' AND stuck.event_type = 'client-plans.signup.stuck'
        AND NOT (stuck.data ? 'reason') AND right(stuck.data->'attention'->>'detail', length($2)) = $2
        AND s.paid_at IS NOT NULL AND s.set_up_at IS NULL AND s.sub_account_id IS NULL
        AND s.checkout_terms IS NOT NULL AND s.checkout_plan_version IS DISTINCT FROM p.version
        AND p.snapshot_id IS NOT NULL AND NOT p.approve_signups AND p.deleted_at IS NULL
        AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = $1 AND r.event_id = stuck.event_id)
      ORDER BY stuck.created_at, stuck.seq LIMIT 50",
                    &[Param::from(CONSUMER), Param::from(OLD_PRICE_CONFLICT)],
                )
                .await?
                .iter()
                .map(setup_event)
                .collect())
        })
        .await
}

fn error_text(error: &Error) -> String {
    error.to_string()
}

fn js_slice(text: &str, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= end {
        return text.to_owned();
    }
    String::from_utf16_lossy(&units[..end])
}

type OnError<'a> = &'a (dyn Fn(String) + Send + Sync);

async fn run_once(platform: &Platform, waits: &mut Waits, legacy: bool, on_error: OnError<'_>) -> Result<(), Error> {
    let waiting = waits.not_yet(platform.now());
    let mut events: Vec<SetupEvent> = platform
        .database
        .system(|db| async move {
            Ok(db
                .query(
                    "SELECT e.event_id, e.event_id AS setup_event_id, e.account_id, e.sub_account_id, e.data FROM outbox_events e
      WHERE e.kind = 'business' AND e.event_type IN ('client-plans.signup.paid', 'client-plans.signup.retried') AND e.data->>'setUp' = 'true' AND e.event_id <> ALL ($2::uuid[])
        AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = $1 AND r.event_id = e.event_id)
      ORDER BY e.created_at, e.seq LIMIT 50",
                    &[Param::from(CONSUMER), Param::array(&waiting)],
                )
                .await?
                .iter()
                .map(setup_event)
                .collect())
        })
        .await?;
    if legacy {
        events.extend(legacy_checkout_failures(platform).await?);
    }
    for event in events {
        let signup_id = event.data.get("signupId").and_then(Value::as_str).map(str::to_owned);
        let client_plan_id = event.data.get("clientPlanId").and_then(Value::as_str).map(str::to_owned);
        if let (Some(signup_id), Some(client_plan_id)) = (signup_id, client_plan_id) {
            let (account_id, plan_id) = (event.account_id.clone(), client_plan_id.clone());
            let version = platform
                .database
                .system(|db| async move {
                    Ok(db
                        .query_opt(
                            "SELECT CASE WHEN p.set_up_built_in IS NOT NULL THEN 1 ELSE r.version END::text AS v
           FROM client_plans p LEFT JOIN roles r ON r.account_id = p.account_id AND r.id = p.set_up_role_id
          WHERE p.account_id = $1 AND p.id = $2",
                            &[Param::from(account_id), Param::from(plan_id)],
                        )
                        .await?
                        .and_then(|r| r.i64("v")))
                })
                .await?
                .unwrap_or(1);
            let tenant = TenantContext::new(event.account_id.clone(), None, Principal::new(PrincipalKind::Workflow, plan_principal_id(&client_plan_id)), version);
            let mut call = CallOptions::new(tenant, Surface::Workflow);
            call.operation_id = Some(json!(format!("plan-setup-{}", event.setup_event_id)));
            let result = platform.runtime().run(SET_UP_TOOL, json!({ "signupId": signup_id }), call).await;
            if let madops_base::context::CallResult::Err(error) = result {
                if waits.put_off(&event.event_id, &error, platform.now(), on_error) {
                    continue;
                }
                let tenant = TenantContext::new(event.account_id.clone(), None, Principal::new(PrincipalKind::System, "due-events"), 1);
                let mut call = CallOptions::new(tenant, Surface::Workflow);
                call.operation_id = Some(json!(format!("plan-stuck-{}", event.event_id)));
                let reported = platform.runtime().run(STUCK_TOOL, json!({ "signupId": signup_id, "reason": js_slice(&error.message, 500) }), call).await;
                if let madops_base::context::CallResult::Err(problem) = reported {
                    if waits.put_off(&event.event_id, &problem, platform.now(), on_error) {
                        continue;
                    }
                    on_error(format!("{STUCK_TOOL} for sign-up {signup_id}: {}: {}", problem.code.as_str(), problem.message));
                }
            }
            let load = |input: Value, key: &str| {
                let tenant = TenantContext::new(event.account_id.clone(), None, Principal::new(PrincipalKind::System, format!("{PLAN_SIGNUP_PREFIX}{signup_id}")), 1);
                let mut call = CallOptions::new(tenant, Surface::Workflow);
                call.operation_id = Some(json!(format!("{key}-{}", event.event_id)));
                platform.runtime().run(LOAD_TOOL, input, call)
            };
            if let madops_base::context::CallResult::Err(error) = load(json!({ "signupId": signup_id }), "plan-load").await {
                if waits.put_off(&event.event_id, &error, platform.now(), on_error) {
                    continue;
                }
                on_error(format!("{LOAD_TOOL} for sign-up {signup_id}: {}: {}", error.code.as_str(), error.message));
                load(json!({ "signupId": signup_id, "reason": js_slice(&error.message, 500) }), "plan-not-loaded").await;
            }
        }
        waits.done(&event.event_id);
        let (event_id, account_id, sub_account_id) = (event.event_id.clone(), event.account_id.clone(), event.sub_account_id.clone());
        platform
            .database
            .system(|db| async move {
                db.query(
                    "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
                    &[Param::from(CONSUMER), Param::from(event_id), Param::from(account_id), Param::from(sub_account_id)],
                )
                .await?;
                Ok(())
            })
            .await?;
    }
    Ok(())
}

#[derive(Default)]
struct State {
    waits: Waits,
    next_legacy: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct PlanSetup(Arc<Mutex<State>>);

impl PlanSetup {
    pub async fn pass(&self, platform: &Platform, on_error: OnError<'_>) {
        let mut state = self.0.lock().await;
        let now = Instant::now();
        let legacy = state.next_legacy.is_none_or(|next| now >= next);
        if legacy {
            state.next_legacy = Some(now + Duration::from_secs(10));
        }
        if let Err(error) = run_once(platform, &mut state.waits, legacy, on_error).await {
            on_error(error_text(&error));
        }
    }
}

pub fn report(message: String) {
    madops_base::front::log::report_error("account.plan-setup", &message);
}
