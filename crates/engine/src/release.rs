// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::error::Error;
use madops_base::identity::crypto::sha256_hex;
use madops_base::seams::declared::platform::require_relay_link;
use madops_base::seams::engine::{
    RELAY_RELEASE_DUE, RELAY_RELEASE_TOOL, ReleaseLater, cancel_events, due_event, relay_release_key, release_later, take_due,
};
use madops_base::seams::relay::{RelaySignInPort, SignInHandle, refusal_stands};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{
    ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler,
};
use madops_base::z;
use serde_json::{Value, json};

const RELEASE_TRIES: i64 = 3_000;

pub fn tool() -> Tool {
    Tool {
        name: RELAY_RELEASE_TOOL,
        title: "Ask the relay again to end a sign-in",
        description: "The platform's own timer: an account signed in through the relay was disconnected here while the relay refused for now or did not answer, so the relay is asked again to end its connection (and give the sign-in back to the network) until it has. While it still cannot be told after a few asks, Needs attention shows one item, which goes once the relay has ended it.",
        input: due_event(),
        output: z::object([("ended", z::boolean())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none(
            "An ended sign-in is gone; the person signs in again to connect the account.",
        ),
        permission: Permission {
            module: "settings",
            action: RoleAction::Edit,
        },
        copy: CopyRule::not_applicable("Access, trust and account data, not setup."),
        examples: vec![
            json!({"eventId":"0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b","type":RELAY_RELEASE_DUE,"recordKind":null,"recordId":null,"data":{"handle":"handle-from-the-relay","name":"Acme Page","tries":1},"activityId":null,"occurredAt":"2026-11-11T10:00:00.000Z"}),
        ],
        handler: handler(release),
        ..Tool::default()
    }
}

async fn release(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let data = &input["data"];
    let handle = data["handle"].as_str().unwrap_or_default();
    let name = data["name"].as_str();
    let tries = data["tries"].as_i64().unwrap_or(1);
    if !take_due(ctx.db()?, input["eventId"].as_str().unwrap_or_default()).await?
        || handle.is_empty()
    {
        return Ok(kept(&ctx, json!({"ended":false})));
    }
    let seams = ctx.services.seams();
    let link = require_relay_link(&seams)?;
    let sign_in = seams.find::<dyn RelaySignInPort>().or_else(|| link.sign_in());
    let failed = tries.saturating_add(1);
    let ended = if let Some(sign_in) = sign_in {
        if tries < RELEASE_TRIES {
            let wait = match tries {
                0 => 1,
                1 => 5,
                2 => 15,
                _ => 30,
            };
            release_later(
                ctx.db()?,
                &ReleaseLater {
                    handle: handle.into(),
                    name: name.map(String::from),
                    tries: Some(failed),
                    now: ctx.now(),
                    after_ms: Some(wait * 60_000),
                },
            )
            .await?;
        }
        let ask = SignInHandle {
            handle: handle.to_owned(),
        };
        ctx.services
            .outside(
                Box::new(move |_| {
                    Box::pin(async move {
                        Ok(json!(
                            sign_in
                                .disconnect(&ask)
                                .await
                                .map_or_else(|e| refusal_stands(&e), |_| true)
                        ))
                    })
                }),
                Some(OutsideOptions {
                    limit_seconds: None,
                    again: Ok(OutsideAgain::ChecksFirst),
                }),
            )
            .await?
            == true
    } else {
        true
    };
    let key = format!("relay-sign-in:{}", &sha256_hex(handle)[..32]);
    if ended {
        cancel_events(ctx.db()?, &relay_release_key(handle)).await?;
        if tries < 3 {
            return Ok(kept(&ctx, json!({"ended":true})));
        }
        ctx.activity.event(BusinessEventInput::new(
            "platform.relay-sign-in.ended",
            [("attentionResolved".into(), json!(key))]
                .into_iter()
                .collect(),
        ));
        return Ok(json!({"ended":true}));
    }
    if tries < RELEASE_TRIES && failed < 3 {
        return Ok(kept(&ctx, json!({"ended":false})));
    }
    let which = name.filter(|n| !n.is_empty()).unwrap_or("An account");
    let attention = json!({
        "key":key, "kind":"relay-sign-in-kept", "title":"The relay still holds a sign-in you disconnected",
        "detail":format!("{which} sends nothing from here, but the relay has not ended its sign-in at the network{}", if tries >= RELEASE_TRIES { ". Retries have stopped." } else { "" }),
        "fix":{"label":"See this install's relay","tool":null,"input":null,"url":fix_page(None,"settings/relay")},
        "right":{"module":"settings","action":"manage-settings"}
    });
    ctx.activity.event(BusinessEventInput::new(
        "platform.relay-sign-in.kept",
        [("attention".into(), attention)].into_iter().collect(),
    ));
    Ok(json!({"ended":false}))
}
