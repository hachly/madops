// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::{INBOUND_KEYS, Receiving, Ses, aws::Failure};
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::json::stringify;
use madops_base::seams::declared::email::xml_text;
use serde_json::json;
use std::time::Duration;

const EVENTS: &[&str] = &["SEND", "REJECT", "BOUNCE", "COMPLAINT", "DELIVERY", "DELIVERY_DELAY", "RENDERING_FAILURE", "OPEN", "CLICK"];

fn tolerate<T>(result: Result<T, Failure>) -> Result<(), Failure> {
    match result {
        Err(error) if !error.exists() => Err(error),
        _ => Ok(()),
    }
}

impl Ses {
    async fn make_topic(&self, id: &str, name: &str) -> Result<String, Failure> {
        let created = self.aws.query("sns", "CreateTopic", &[("Name", name)]).await?;
        let arn = xml_text(&created, "TopicArn").ok_or_else(|| Failure::other(format!("SNS made no topic {name}")))?;
        let policy = json!({"Version":"2012-10-17","Statement":[
            {"Sid":"owner","Effect":"Allow","Principal":{"AWS":format!("arn:aws:iam::{id}:root")},"Action":["SNS:Publish","SNS:Subscribe","SNS:GetTopicAttributes","SNS:SetTopicAttributes"],"Resource":arn},
            {"Sid":"ses","Effect":"Allow","Principal":{"Service":"ses.amazonaws.com"},"Action":"SNS:Publish","Resource":arn,"Condition":{"StringEquals":{"AWS:SourceAccount":id}}}
        ]});
        let delivery = json!({"http":{"defaultHealthyRetryPolicy":{
            "minDelayTarget":5,"maxDelayTarget":120,"numRetries":40,"numNoDelayRetries":0,"numMinDelayRetries":3,"numMaxDelayRetries":20,"backoffFunction":"exponential"
        },"disableSubscriptionOverrides":false}});
        for (key, value) in [("Policy", policy), ("DeliveryPolicy", delivery)] {
            self.aws.query("sns", "SetTopicAttributes", &[("TopicArn", &arn), ("AttributeName", key), ("AttributeValue", &stringify(&value))]).await?;
        }
        let endpoint = format!("{}{}", self.hook_base.trim_end_matches('/'), super::sns::PATH);
        self.aws.query("sns", "Subscribe", &[("TopicArn", &arn), ("Protocol", "https"), ("Endpoint", &endpoint), ("ReturnSubscriptionArn", "true")]).await?;
        Ok(arn)
    }

    async fn setup(&self) -> Result<String, Failure> {
        let id = self.account_id().await?;
        let events = self.make_topic(id, &format!("{}-ses-events", self.prefix)).await?;
        let inbound = self.make_topic(id, &format!("{}-ses-inbound", self.prefix)).await?;
        self.aws.json("PUT", "/v2/email/account/suppression", json!({"SuppressedReasons":["BOUNCE"]})).await?;
        for (set, pool) in [(&self.transactional, &self.pools.transactional), (&self.marketing, &self.pools.marketing)] {
            let mut delivery = json!({"TlsPolicy":"OPTIONAL"});
            if let Some(pool) = pool.as_ref().filter(|p| !p.is_empty()) {
                delivery["SendingPoolName"] = json!(pool);
            }
            tolerate(
                self.aws
                    .json(
                        "POST",
                        "/v2/email/configuration-sets",
                        json!({
                            "ConfigurationSetName":set,"DeliveryOptions":delivery,"ReputationOptions":{"ReputationMetricsEnabled":true},
                            "SendingOptions":{"SendingEnabled":true},"SuppressionOptions":{"SuppressedReasons":["BOUNCE"]}
                        }),
                    )
                    .await,
            )?;
            let path = format!("/v2/email/configuration-sets/{set}/event-destinations");
            let destination = json!({"Enabled":true,"MatchingEventTypes":EVENTS,"SnsDestination":{"TopicArn":events}});
            let name = format!("{}-sns", self.prefix);
            if let Err(error) = self.aws.json("POST", &path, json!({"EventDestinationName":name,"EventDestination":destination})).await {
                if !error.exists() {
                    return Err(error);
                }
                self.aws.json("PUT", &format!("{path}/{name}"), json!({"EventDestination":destination})).await?;
            }
        }
        self.identity(&self.zones.neutral_domain).await?;
        self.identity(&self.zones.neutral_reply_domain).await?;
        if !matches!(self.receiving, Receiving::Enabled(false)) {
            let params = [("RuleSetName", self.rule_set.as_str())];
            tolerate(self.aws.query("ses", "CreateReceiptRuleSet", &params).await)?;
            self.write_rule(&inbound).await?;
            match self.active_rule_set().await {
                Ok(None) => {
                    self.aws.query("ses", "SetActiveReceiptRuleSet", &params).await?;
                }
                Ok(Some(active)) if active == self.rule_set => {}
                Ok(Some(active)) => {
                    self.report(format!(
                        "SES receives by its rule set {active}, so no replies come in here. Either set MADOS_SES_RULE_SET={active} and MADOS_SES_RECEIVING=own, which adds one rule to it, or make {} active in SES; then restart.",
                        self.rule_set
                    ))
                    .await;
                }
                Err(error) if error.status == 403 => {
                    self.report(format!("SES did not say which receipt rule set is active, so {} was not made active: allow this key ses:DescribeActiveReceiptRuleSet. {error}", self.rule_set)).await;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(inbound)
    }

    async fn active_rule_set(&self) -> Result<Option<String>, Failure> {
        let answer = self.aws.query("ses", "DescribeActiveReceiptRuleSet", &[]).await?;
        let Some(set) = xml_text(&answer, "Metadata") else { return Ok(None) };
        let made = xml_text(&answer, "CreatedTimestamp").unwrap_or_default();
        Ok(Some(set.replacen(&made, "", 1).trim().to_owned()).filter(|name| !name.is_empty()))
    }

    async fn reply_domains(&self) -> Result<Vec<String>, Error> {
        if !matches!(&self.receiving,Receiving::Own(mode) if mode=="own") {
            return Ok(vec![]);
        }
        self.aws
            .platform
            .database
            .system(|db| async move {
                let mut domains = IndexSet::from([self.zones.neutral_reply_domain.to_lowercase()]);
                let rows =
                    db.query("SELECT DISTINCT lower(reply_domain) AS reply_domain FROM email_domains WHERE status = 'verified' AND deleted_at IS NULL ORDER BY 1", &[]).await?;
                domains.extend(rows.into_iter().map(|r| r.string("reply_domain")));
                Ok(domains.into_iter().collect())
            })
            .await
    }

    async fn write_rule(&self, inbound: &str) -> Result<(), Failure> {
        let recipients = self.reply_domains().await.map_err(Failure::other)?;
        let key = recipients.join(" ");
        if self.written.lock().unwrap().as_ref() == Some(&key) {
            return Ok(());
        }
        if recipients.len() > 100 {
            self.report(format!("SES receives on 100 of this install's {} reply domains: its receipt rule names no more", recipients.len())).await;
        }
        let rule = format!("{}-reply-domains", self.prefix);
        let mut fields = vec![
            ("RuleSetName", self.rule_set.as_str()),
            ("Rule.Name", &rule),
            ("Rule.Enabled", "true"),
            ("Rule.ScanEnabled", "true"),
            ("Rule.TlsPolicy", "Optional"),
        ];
        match self.inbound_bucket.as_deref() {
            Some(bucket) => fields.extend([
                ("Rule.Actions.member.1.S3Action.BucketName", bucket),
                ("Rule.Actions.member.1.S3Action.ObjectKeyPrefix", INBOUND_KEYS),
                ("Rule.Actions.member.1.S3Action.TopicArn", inbound),
            ]),
            None => fields.extend([("Rule.Actions.member.1.SNSAction.TopicArn", inbound), ("Rule.Actions.member.1.SNSAction.Encoding", "Base64")]),
        }
        let names: Vec<_> = (1..=recipients.len().min(100)).map(|i| format!("Rule.Recipients.member.{i}")).collect();
        fields.extend(names.iter().zip(&recipients).map(|(k, v)| (k.as_str(), v.as_str())));
        if let Err(error) = self.aws.query("ses", "CreateReceiptRule", &fields).await {
            if !error.exists() {
                return Err(error);
            }
            self.aws.query("ses", "UpdateReceiptRule", &fields).await?;
        }
        *self.written.lock().unwrap() = Some(key);
        Ok(())
    }

    pub async fn maintain(&self) {
        if let Some(inbound) = self.inbound.get() {
            if matches!(&self.receiving,Receiving::Own(mode) if mode=="own") {
                if let Err(error) = self.write_rule(inbound).await {
                    self.report(error).await
                }
            }
            return;
        }
        let mut seconds = 15;
        loop {
            match self.setup().await {
                Ok(inbound) => {
                    let _ = self.inbound.set(inbound);
                    return;
                }
                Err(error) if seconds > 15 => self.report(error).await,
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            seconds = (seconds * 2).min(600);
        }
    }
}
