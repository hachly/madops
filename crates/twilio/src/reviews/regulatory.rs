// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use madops_base::shared::{js::SPACE_CLASS, js_regex::js_regex};
use regex::Regex;
use std::{
    collections::{BTreeMap, HashMap},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, OnceCell, Semaphore};

struct Regulation {
    sid: String,
    requirements: BundleRequirements,
}
type Read = Result<Option<Arc<Regulation>>, TwilioError>;
struct Cached {
    at: Instant,
    read: OnceCell<Read>,
}

pub(super) struct Regulations {
    values: Mutex<HashMap<String, Arc<Cached>>>,
    readers: Semaphore,
}
impl Default for Regulations {
    fn default() -> Self {
        Self {
            values: Mutex::default(),
            readers: Semaphore::new(6),
        }
    }
}

fn words(v: &Value) -> String {
    text(v)
        .split(is_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn constraint(raw: &str) -> (bool, Option<Vec<String>>, Option<String>) {
    static OPTIONAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("=={SPACE_CLASS}*null")).unwrap());
    static REQUIRED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("!={SPACE_CLASS}*null")).unwrap());
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"=~{SPACE_CLASS}*'((?:[^'\\]|\\[^\r\n\x{{2028}}\x{{2029}}])*)'"
        ))
        .unwrap()
    });
    static CHOICES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\^\(([^()]*)\)\$$").unwrap());
    static CHOICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9 _:./-]+$").unwrap());
    let c = trim(raw);
    let optional = OPTIONAL.is_match(c);
    let Some(captures) = PATTERN.captures(c) else {
        return (!optional && REQUIRED.is_match(c), None, None);
    };
    let pattern = &captures[1];
    if let Some(list) = CHOICES.captures(pattern)
        && list[1].split('|').all(|s| CHOICE.is_match(s))
    {
        return (
            !optional,
            Some(list[1].split('|').map(str::to_owned).collect()),
            None,
        );
    }
    (!optional, None, Some(pattern.into()))
}

fn regulation_of(v: &Value, country: &str) -> Option<Regulation> {
    static HELP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*choose (?:any )?one of the following values\s*:?\s*(?:\[[^\]]*\]|[^.]*)\.?\s*").unwrap()
    });
    let sid = text(&v["sid"]);
    if !sid.starts_with("RN") {
        return None;
    }
    let mut fields: Vec<BundleField> = vec![];
    let mut answered = BTreeMap::new();
    let requirements = &v["requirements"];
    for f in array(&requirements["end_user"])
        .iter()
        .flat_map(|u| array(&u["detailed_fields"]))
    {
        let Some(key) = nonempty(&f["machine_name"]) else {
            continue;
        };
        if fields.iter().any(|g| g.key == key) || answered.contains_key(key) {
            continue;
        }
        let (required, choices, pattern) = constraint(text(&f["constraint"]));
        let ours = match key {
            "business_identity" => Some("INDEPENDENT_SOFTWARE_VENDOR"),
            "is_subassigned" => Some("YES"),
            _ => None,
        };
        if let Some(ours) = ours {
            let takes = if let Some(c) = &choices {
                c.iter().any(|v| v == ours)
            } else {
                pattern.as_ref().is_none_or(|p| {
                    js_regex(p, "").is_ok_and(|re| re.is_match(ours).unwrap_or(false))
                })
            };
            if takes {
                answered.insert(key.to_owned(), ours.to_owned());
                continue;
            }
        }
        let label = words(&f["friendly_name"]);
        let description = words(&f["description"]);
        fields.push(BundleField {
            key: key.into(),
            label: if label.is_empty() { key.into() } else { label },
            description: if choices.is_none() {
                description
            } else {
                trim(&HELP.replace(&description, "")).to_owned()
            },
            required,
            choices,
            pattern,
        });
    }
    let mut documents = Vec::new();
    let mut anywhere = false;
    for doc in array(&requirements["supporting_document"])
        .iter()
        .flat_map(|v| {
            v.as_array()
                .map(Vec::as_slice)
                .unwrap_or(std::slice::from_ref(v))
        })
    {
        let label = words(&doc["name"]);
        let key = nonempty(&doc["requirement_name"])
            .unwrap_or(&label)
            .to_owned();
        let description = words(&doc["description"]);
        anywhere |= description.to_ascii_lowercase().contains("anywhere");
        let mut accepted = vec![];
        for a in array(&doc["accepted_documents"]) {
            anywhere |= array(&a["detailed_fields"]).iter().any(|f| {
                text(&f["description"])
                    .to_ascii_lowercase()
                    .contains("anywhere")
            });
            let Some(kind) = nonempty(&a["type"]) else {
                continue;
            };
            let title = words(&a["name"]);
            let named = strings(&a["fields"]);
            let file = named.is_empty() || named.iter().any(|f| *f != "address_sids");
            accepted.push(AcceptedDocument {
                document_type: kind.into(),
                label: if title.is_empty() { kind.into() } else { title },
                file,
                fields: named.into_iter().map(str::to_owned).collect(),
            });
        }
        if !accepted.is_empty() {
            documents.push(BundleDocument {
                key,
                label,
                description,
                accepted,
            });
        }
    }
    if fields.is_empty() && documents.is_empty() && answered.is_empty() {
        return None;
    }
    let name_field = fields
        .iter()
        .any(|f| f.key == "business_name")
        .then(|| "business_name".into());
    Some(Regulation {
        sid: sid.into(),
        requirements: BundleRequirements {
            fields,
            documents,
            name_field,
            address_in: (!anywhere).then(|| country.to_uppercase()),
            answered: Some(answered),
        },
    })
}

pub(super) fn failures(evaluation: &Value) -> Vec<(&str, &str)> {
    let mut out = vec![];
    for r in array(&evaluation["results"])
        .iter()
        .filter(|r| r["passed"] == false)
    {
        let requirement =
            nonempty(&r["requirement_name"]).unwrap_or_else(|| text(&r["friendly_name"]));
        let mut fields = array(&r["fields"])
            .iter()
            .filter(|f| f["passed"] == false)
            .peekable();
        let failed: Vec<_> = if fields.peek().is_none() {
            vec![r]
        } else {
            fields.collect()
        };
        for f in failed {
            if let Some(what) =
                nonempty(&f["failure_reason"]).or_else(|| nonempty(&f["friendly_name"]))
            {
                out.push((what, requirement))
            }
        }
    }
    out
}

fn bundle_field(requirement: &str) -> &'static str {
    let name = requirement.to_ascii_lowercase();
    if name.contains("address") {
        "address"
    } else if ["document", "registration", "bill", "proof"]
        .iter()
        .any(|s| name.contains(s))
    {
        "documents"
    } else {
        "details"
    }
}

fn attributes_of(kind: &str, docs: &[BundleDocument], details: &Value, address: &str) -> Value {
    let fallback = vec!["address_sids".to_owned(), "business_name".to_owned()];
    let fields = docs
        .iter()
        .flat_map(|doc| &doc.accepted)
        .find(|a| a.document_type == kind)
        .map_or(&fallback, |a| &a.fields);
    let mut out = json!({});
    for key in fields {
        if key == "address_sids" {
            out[key] = json!([address]);
        } else if let Some(v) = details.get(key) {
            out[key] = v.clone();
        }
    }
    out
}

impl Twilio {
    async fn regulation(&self, country: &str, kind: &str) -> Read {
        let cache = &self.reviews.regulations;
        let country = country.to_uppercase();
        let key = format!("{country}:{kind}");
        let item = {
            let mut map = cache.values.lock().await;
            if let Some(item) = map.get(&key)
                && item.at.elapsed() < Duration::from_secs(3600)
            {
                item.clone()
            } else {
                let item = Arc::new(Cached {
                    at: Instant::now(),
                    read: OnceCell::new(),
                });
                map.insert(key.clone(), item.clone());
                item
            }
        };
        let result=item.read.get_or_init(||async{
            let _permit=cache.readers.acquire().await.unwrap();
            let found=self.request(Call::new("GET","/v2/RegulatoryCompliance/Regulations").host("numbers").query(json!({
                "IsoCountry":country,"NumberType":if kind.is_empty(){"local"}else{kind},"EndUserType":"business","IncludeConstraints":true
            }))).await?;
            Ok(array(&found["results"]).iter().chain(array(&found["regulations"])).find_map(|r|regulation_of(r,&country)).map(Arc::new))
        }).await;
        if result.is_err() {
            let mut map = cache.values.lock().await;
            if map.get(&key).is_some_and(|last| Arc::ptr_eq(last, &item)) {
                map.remove(&key);
            }
        }
        result.clone()
    }
    pub(crate) async fn requirements(
        &self,
        query: &RequirementsQuery,
    ) -> Result<Option<BundleRequirements>, Error> {
        Ok(self
            .regulation(&query.country, query.number_type.as_str())
            .await?
            .map(|r| r.requirements.clone()))
    }
    pub(super) async fn file_regulatory(
        &self,
        account: &str,
        d: &Value,
        asked_as: &str,
    ) -> Result<Filed, TwilioError> {
        let Some(email) = self.settings.notices_email.as_deref() else {
            return Ok(Filed::not_set_up("regulatory bundles"));
        };
        if !truthy(&d["address"]) {
            return Ok(Filed::refused(
                "A regulatory bundle needs the business address.",
                Some("address"),
            ));
        }
        let call = self.review_sign_in(account).await?;
        let country = text(&d["country"]).to_uppercase();
        let kind = nonempty(&d["numberType"]).unwrap_or("local");
        let name = text(&d["businessName"]);
        let rules = self.regulation(&country, kind).await?;
        let mut details = json!({"business_name":name});
        if let Some(fields) = d["details"].as_object() {
            for (key, v) in fields {
                if nonempty(v).is_some() {
                    details[key] = v.clone();
                }
            }
        }
        let mut form = json!({"FriendlyName":short(&format!("mados {name}")),"Email":email,"StatusCallback":self.review_callback()});
        let docs = if let Some(rules) = rules.as_deref() {
            if let Some(answered) = &rules.requirements.answered {
                for (k, v) in answered {
                    details[k] = json!(v);
                }
            }
            form["RegulationSid"] = json!(rules.sid);
            rules.requirements.documents.as_slice()
        } else {
            form["IsoCountry"] = json!(country);
            form["NumberType"] = json!(kind);
            form["EndUserType"] = json!("business");
            &[]
        };
        let bundle = sid_of(
            call.post("numbers", "/v2/RegulatoryCompliance/Bundles", form)
                .await?,
            "BU",
        )?;
        let user=sid_of(call.post("numbers","/v2/RegulatoryCompliance/EndUsers",json!({"FriendlyName":short(name),"Type":"business","Attributes":stringify(&details)})).await?,"IT")?;
        let address = self.address_in(account, name, &d["address"], false).await?;
        let mut items = vec![user];
        let mut filed = HashSet::new();
        let path = "/v2/RegulatoryCompliance/SupportingDocuments";
        for document in array(&d["documents"])
            .iter()
            .filter(|u| filings::is_upload(u))
        {
            let kind = match text(&document["kind"]) {
                "proof-of-address" => "utility_bill".to_owned(),
                "business-registration" => "business_registration".into(),
                "identity" => "passport".into(),
                kind => kind.replace('-', "_"),
            };
            let fields = json!({"FriendlyName":short(text(&document["fileName"])),"Type":kind,"Attributes":stringify(&attributes_of(&kind,docs,&details,&address))});
            filed.insert(kind);
            items.push(sid_of(
                call.request(filings::upload(path, fields, document))
                    .await?,
                "RD",
            )?);
        }
        let mut needed = strings(&d["fromAddress"]);
        for doc in docs {
            if doc
                .accepted
                .iter()
                .any(|a| a.file && filed.contains(&a.document_type))
            {
                continue;
            }
            if let Some(kind) = doc.accepted.iter().find(|a| !a.file) {
                needed.push(&kind.document_type);
            }
        }
        for kind in needed {
            if !filed.insert(kind.to_owned()) {
                continue;
            }
            let made=call.post("numbers",path,json!({"FriendlyName":short(&format!("{name} address")),"Type":kind,"Attributes":stringify(&json!({"address_sids":[address]}))})).await?;
            items.push(sid_of(made, "RD")?);
        }
        let path = format!("/v2/RegulatoryCompliance/Bundles/{bundle}");
        for item in items {
            call.post(
                "numbers",
                &format!("{path}/ItemAssignments"),
                json!({"ObjectSid":item}),
            )
            .await?;
        }
        let evaluation = call
            .post("numbers", &format!("{path}/Evaluations"), Value::Null)
            .await?;
        if evaluation["status"] == "noncompliant" {
            let failed = failures(&evaluation);
            let suffix = if failed.is_empty() {
                String::new()
            } else {
                format!(
                    ": {}",
                    failed.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")
                )
            };
            return Ok(Filed::refused(
                format!("The carrier finds the bundle incomplete{suffix}."),
                failed.first().map(|f| bundle_field(f.1)),
            ));
        }
        let made = json!({"bundle":bundle,"address":address});
        self.handing_over(BUNDLE, account, asked_as, &made).await?;
        call.post("numbers", &path, json!({"Status":"pending-review"}))
            .await?;
        Ok(Filed::kept(made))
    }
}
