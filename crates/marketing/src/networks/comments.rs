// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::Database;
use madops_base::params;
use madops_base::seams::engine::{WriteFailure, failed_after_write};
use serde_json::{Value, json};

use super::grants::{GrantPlace, Keeper, OnError, Opened};
use super::http::{CallError, TroubleKind, kind_of};
use super::live::{Access, LiveNetwork, label_of, name_of, system_rows};
use crate::objects::js_slice;
use crate::providers::{Provider, Thrown};

const TRIES: i64 = 5;
const HOLD_SECONDS: i64 = 120;

pub fn may_have_posted(error: &CallError) -> bool {
    match error {
        CallError::Unreached(unreached) => !unreached.before,
        CallError::Other(_) => true,
        CallError::Trouble(trouble) => {
            if trouble.kind != TroubleKind::Unavailable {
                return false;
            }
            let code = madops_base::z::string_to_number(trouble.code.as_deref().unwrap_or("undefined"));
            let graph_code = (code.is_finite() && code.fract() == 0.0).then_some(code as i64);
            let status = graph_code.filter(|c| (500..=599).contains(c));
            failed_after_write(&WriteFailure { status, graph_code, cut: None })
        }
    }
}

struct Inner {
    system: Database,
    keeper: Keeper,
    on_error: Option<OnError>,
}

#[derive(Clone)]
pub struct Comments(Arc<Inner>);

pub struct CommentInput {
    pub reference: String,
    pub account_ref: String,
    pub post_id: String,
    pub body: String,
}

pub fn create_comments(system: Database, keeper: Keeper, on_error: Option<OnError>) -> Comments {
    Comments(Arc::new(Inner { system, keeper, on_error }))
}

impl Comments {
    fn report(&self, error: &CallError) {
        if let Some(on_error) = &self.0.on_error {
            on_error(error);
        }
    }

    async fn attempt(&self, network: &Arc<dyn LiveNetwork>, access: &Access, id: &str) -> Result<(), CallError> {
        if !network.comments() {
            return Ok(());
        }
        let rows = system_rows(
            &self.0.system,
            "UPDATE social_comments SET trying_until = now() + make_interval(secs => $2), tries = tries + 1, updated_at = now()
        WHERE id = $1 AND status = 'pending' AND (trying_until IS NULL OR trying_until <= now()) RETURNING *",
            params![id.to_owned(), HOLD_SECONDS.to_string()],
        )
        .await?;
        let Some(row) = rows.first() else { return Ok(()) };
        let row_id = row.string("id");
        match network.comment(access, &row.string("account_ref"), &row.string("post_id"), &row.string("body")).await {
            Ok(made) => {
                system_rows(&self.0.system, "UPDATE social_comments SET status = 'posted', comment_id = $2, reason = NULL, trying_until = NULL, updated_at = now() WHERE id = $1", params![row_id, made]).await?;
            }
            Err(error) => {
                let unknown = may_have_posted(&error);
                let passing = !unknown && matches!(kind_of(&error), Some(TroubleKind::Unavailable | TroubleKind::Throttled));
                let why = error.to_string();
                let reason = if unknown { format!("{} did not confirm the first comment ({why}); look at the post before adding it.", label_of(network.as_ref())) } else { why };
                let last = !passing || row.i64("tries").unwrap_or(0) >= TRIES;
                system_rows(
                    &self.0.system,
                    "UPDATE social_comments SET status = $2, reason = $3, trying_until = NULL, updated_at = now() WHERE id = $1",
                    params![row_id, if last { "failed" } else { "pending" }, js_slice(&reason, 0, Some(1000))],
                )
                .await?;
                if matches!(error, CallError::Other(_)) {
                    self.report(&error);
                }
            }
        }
        Ok(())
    }

    pub async fn queue(&self, place: &GrantPlace, network: Arc<dyn LiveNetwork>, access: Access, input: CommentInput) -> Result<(), CallError> {
        let rows = system_rows(
            &self.0.system,
            "INSERT INTO social_comments (sub_account_id, account_id, id, network, account_ref, post_id, body) VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (sub_account_id, account_id, id) DO NOTHING RETURNING *",
            params![place.sub_account_id.clone(), place.account_id.clone(), input.reference, name_of(network.as_ref()), input.account_ref, input.post_id, input.body],
        )
        .await?;
        let Some(row) = rows.first() else { return Ok(()) };
        let id = row.string("id");
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(error) = me.attempt(&network, &access, &id).await {
                me.report(&error);
            }
        });
        Ok(())
    }

    pub fn wrap(&self, network: Arc<dyn LiveNetwork>) -> Arc<dyn Provider> {
        Arc::new(Commented { comments: self.clone(), network })
    }

    async fn posts(&self, network: &Arc<dyn LiveNetwork>, args: Vec<Value>) -> Result<Value, Thrown> {
        let token = args.first().and_then(Value::as_str).unwrap_or("").to_owned();
        let reference = args.get(1).and_then(Value::as_str).unwrap_or("").to_owned();
        let answer = network.call("posts", args).await?;
        if answer["ok"] != Value::Bool(true) || !network.comments() {
            return Ok(answer);
        }
        match self.follow(network, &token, &reference, &answer).await {
            Ok(Some(failed)) => {
                let mut out = answer.as_object().cloned().unwrap_or_default();
                out.insert("commentsFailed".into(), Value::Array(failed));
                Ok(Value::Object(out))
            }
            Ok(None) => Ok(answer),
            Err(error) => {
                self.report(&error);
                Ok(answer)
            }
        }
    }

    async fn follow(&self, network: &Arc<dyn LiveNetwork>, token: &str, reference: &str, _answer: &Value) -> Result<Option<Vec<Value>>, CallError> {
        let Some(grant) = self.0.keeper.grant(token).await? else { return Ok(None) };
        let name = name_of(network.as_ref());
        let place = grant.place.clone();
        let rows = system_rows(
            &self.0.system,
            "SELECT * FROM social_comments WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND account_ref = $4 AND status <> 'posted' AND reported_at IS NULL ORDER BY created_at LIMIT 20",
            params![place.sub_account_id.clone(), place.account_id.clone(), name.clone(), reference.to_owned()],
        )
        .await?;
        let pending: Vec<String> = rows.iter().filter(|r| r.string("status") == "pending").map(|r| r.string("id")).collect();
        if !pending.is_empty()
            && let Opened::Ready { grant, tokens } = self.0.keeper.tokens(token, network.policy(), true).await?
        {
            let held = tokens.clone();
            let access = Access { grant, tokens, renew: Arc::new(move || { let held = held.clone(); Box::pin(async move { Ok(held) }) }) };
            for id in &pending {
                self.attempt(network, &access, id).await?;
            }
        }
        let failed = system_rows(
            &self.0.system,
            "UPDATE social_comments SET reported_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND account_ref = $4 AND status = 'failed' AND reported_at IS NULL RETURNING post_id, reason",
            params![place.sub_account_id, place.account_id, name, reference.to_owned()],
        )
        .await?;
        if failed.is_empty() {
            return Ok(None);
        }
        let label = label_of(network.as_ref());
        Ok(Some(failed.iter().map(|f| json!({ "postId": f.string("post_id"), "reason": f.str("reason").unwrap_or_else(|| format!("{label} did not take the first comment.")) })).collect()))
    }
}

struct Commented {
    comments: Comments,
    network: Arc<dyn LiveNetwork>,
}

#[async_trait]
impl Provider for Commented {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        if method == "posts" {
            return self.comments.posts(&self.network, args).await;
        }
        self.network.call(method, args).await
    }
}

