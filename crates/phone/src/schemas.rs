// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{ID, typed_phone};
use madops_base::shared::wall_clock::known_time_zone;
use madops_base::z::{self, Schema};
use serde_json::Value;

use crate::campaigns::{CAMPAIGN_STATUSES, CAMPAIGN_USE_CASES};

pub fn id() -> Schema {
    ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn phone_number() -> Schema {
    z::string().regex(r"^\+[1-9]\d{6,14}$", Some("a phone number in E.164, such as +14155550100"))
}

pub fn country_code() -> Schema {
    z::string().regex(r"^[A-Z]{2}$", None)
}

pub fn currency() -> Schema {
    z::string().regex(r"^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}

pub fn postal_address() -> Schema {
    z::object([
        ("lines", z::array(z::string()).min(1)),
        ("city", z::string()),
        ("region", z::string().nullable()),
        ("postalCode", z::string().nullable()),
        ("country", country_code()),
    ])
}

fn local_time() -> Schema {
    z::string().regex(r"^([01]\d|2[0-3]):[0-5]\d$", None)
}

pub fn weekday() -> Schema {
    z::enumeration(&["mon", "tue", "wed", "thu", "fri", "sat", "sun"])
}

fn open_window() -> Schema {
    z::object([("opens", local_time()), ("closes", z::union(vec![local_time(), z::literal("24:00")]))])
}

pub fn business_hours(time_zone: Schema) -> Schema {
    z::object([
        ("timeZone", time_zone),
        ("weekly", z::array(z::object([("day", weekday()), ("windows", z::array(open_window()).min(1))]))),
        ("exceptions", z::array(z::object([("date", z::bounded_local_date()), ("windows", z::array(open_window()))])).default(Value::Array(Vec::new()))),
    ])
}

pub fn purpose() -> Schema {
    z::union(vec![z::literal("marketing"), z::string().regex(r"^informational:[a-z0-9-]+$", None)])
}

pub fn call_type() -> Schema {
    z::enumeration(&["live", "autodialled", "prerecorded", "ai"])
}

pub fn ability() -> Schema {
    z::enumeration(&["sms", "mms", "voice"])
}

pub fn number_type() -> Schema {
    z::enumeration(&["local", "mobile", "toll-free"])
}

pub fn review_status() -> Schema {
    z::enumeration(&["draft", "pending", "approved", "rejected"])
}

pub fn review() -> Vec<(&'static str, Schema)> {
    vec![("status", review_status()), ("rejectionReason", z::string().nullable()), ("rejectedField", z::string().nullable())]
}

pub fn upload() -> Schema {
    z::object([("fileName", z::string().min(1)), ("contentType", z::string().min(1)), ("contentBase64", z::string())])
}

pub fn target() -> Schema {
    z::discriminated_union(
        "kind",
        vec![
            z::object([("kind", z::literal("user")), ("userId", id())]),
            z::object([("kind", z::literal("users")), ("userIds", z::array(id()).min(1)), ("mode", z::enumeration(&["all-at-once", "round-robin"]))]),
            z::object([("kind", z::literal("voicemail"))]),
            z::object([("kind", z::literal("number")), ("number", z::string())]),
            z::object([("kind", z::literal("menu")), ("ivrId", id())]),
            z::object([("kind", z::literal("reject"))]),
        ],
    )
}

fn tried_first() -> Schema {
    z::array(z::discriminated_union(
        "kind",
        vec![
            z::object([("kind", z::literal("agent")), ("agentId", id())]).describe("A Live AI agent, while it is live, has its voice on and is in its own working hours."),
            z::object([("kind", z::literal("owner"))]).describe("The caller's own person: the User who owns the Contact calling."),
            z::object([("kind", z::literal("menu")), ("ivrId", id())]).describe("A phone menu, while it is live."),
            z::object([("kind", z::literal("number")), ("number", z::string())]),
        ],
    ))
    .max(20)
    .optional()
    .describe("Who is tried before it, in order: an AI agent that is off, a Contact with no owner, an owner or number that does not answer and a menu that is not live each pass the call on.")
}

pub fn answering() -> Schema {
    let with = |mut fields: Vec<(&'static str, Schema)>| {
        fields.push(("first", tried_first()));
        z::object(fields)
    };
    z::discriminated_union(
        "kind",
        vec![
            with(vec![("kind", z::literal("user")), ("userId", id())]),
            with(vec![("kind", z::literal("users")), ("userIds", z::array(id()).min(1)), ("mode", z::enumeration(&["all-at-once", "round-robin"]))]),
            with(vec![("kind", z::literal("voicemail"))]),
            with(vec![("kind", z::literal("number")), ("number", z::string()), ("told", z::array(id()).optional().describe("The Users told of a missed call or a voicemail; one who no longer reaches the Sub-account is left out."))]),
            with(vec![("kind", z::literal("menu")), ("ivrId", id())]),
            with(vec![("kind", z::literal("reject"))]),
        ],
    )
}

pub fn routing(time_zone: Schema) -> Schema {
    z::object([
        ("ring", answering().describe("Calls go to.")),
        ("ringSeconds", z::number().int().positive()),
        ("unanswered", answering().describe("If nobody answers.")),
        ("hours", business_hours(time_zone).nullable()),
        ("outsideHours", answering().nullable().describe("Where calls go outside working hours; voicemail when null.")),
    ])
}

pub fn forwarding() -> Schema {
    z::object([("to", z::string()), ("when", z::enumeration(&["unanswered", "always"]))])
}

pub fn notice_words() -> Schema {
    z::object([("text", z::string().trim().min(1).max(300)), ("language", z::enumeration(&crate::calls::notice_languages()))])
}

pub fn recording_settings() -> Schema {
    z::object([("record", z::boolean()), ("transcribe", z::boolean()), ("noticeWords", notice_words().nullable())])
}

pub fn emergency_address() -> Schema {
    z::object([("address", postal_address()), ("status", review_status()), ("rejectionReason", z::string().nullable())])
}

pub fn phone_number_record() -> Schema {
    z::object([
        ("id", id()),
        ("number", phone_number()),
        ("name", z::string()),
        ("country", country_code()),
        ("type", number_type()),
        ("abilities", z::array(ability())),
        ("source", z::enumeration(&["bought", "ported", "own-provider"])),
        ("ownProviderId", id().nullable()),
        ("status", z::enumeration(&["active", "released", "gone", "closed"])),
        ("releasedAt", instant().nullable()),
        ("monthlyPrice", money().nullable().describe("Its month as the caller reads prices: none in a Sub-account its Account rebills, but not numbers.")),
        ("emergencyAddress", emergency_address().nullable()),
        ("channel", z::enumeration(&["call", "whatsapp"]).describe("whatsapp: the number of a WhatsApp account, for its WhatsApp calls.")),
        ("canCall", z::boolean()),
        (
            "cannotText",
            z::object([
                ("title", z::string()),
                ("detail", z::string()),
                ("fix", z::object([("label", z::string()), ("tool", z::string().nullable()), ("input", z::record(z::string(), z::unknown()).nullable()), ("url", z::string().nullable())])),
            ])
            .nullable()
            .describe("Why the US carriers refuse a US or Canadian number's texts for now, and what lets them through; null once it can text."),
        ),
        ("routing", routing(known_time_zone())),
        ("recording", recording_settings()),
        ("campaignId", id().nullable()),
        ("displayName", z::object([("name", z::string()), ("status", review_status())]).nullable()),
        ("userIds", z::array(id())),
        ("default", z::boolean()),
        ("usedBy", z::array(z::object([("kind", z::enumeration(&["ivr", "pool", "workflow"])), ("id", id()), ("name", z::string())]))),
        ("serviceLocation", z::object([("country", country_code()), ("region", z::string().nullable())])),
        (
            "tollFree",
            z::object([("status", z::enumeration(&["pending", "verified", "rejected"])), ("rejectionReason", z::string().nullable()), ("rejectedField", z::string().nullable())])
                .nullable()
                .describe("A toll-free number's verification for texting (toll-free.verify): where it stands, with the carrier's reason when it was rejected; null until it is submitted, and for any other number."),
        ),
    ])
}

pub fn port() -> Schema {
    let mut fields = vec![("id", id()), ("numbers", z::array(phone_number()))];
    fields.extend(review());
    fields.push(("status", z::enumeration(&["submitted", "in-progress", "completed", "rejected", "cancelled"])));
    fields.push(("channelAccountIds", z::array(id())));
    fields.push(("submittedAt", instant()));
    z::object(fields)
}

pub fn bundle() -> Schema {
    let mut fields = vec![("id", id()), ("sendingBusinessId", id()), ("country", country_code()), ("numberType", number_type()), ("businessName", z::string())];
    fields.extend(review());
    fields.push(("status", z::enumeration(&["draft", "in-review", "approved", "rejected"])));
    fields.push(("address", postal_address().nullable().describe("Where the business is, as filed; null to a caller who may not manage phone settings.")));
    fields.push((
        "documents",
        z::array(z::object([("id", id()), ("kind", z::string()), ("fileName", z::string())])).nullable().describe("The documents filed; null to a caller who may not manage phone settings."),
    ));
    fields.push((
        "details",
        z::record(z::string(), z::string()).nullable().describe("The business's details the carrier's rules ask, by their key; null to a caller who may not manage phone settings."),
    ));
    fields.push((
        "carrierRef",
        z::string().nullable().describe("The carrier's own reference for the bundle (a Twilio bundle SID, BU…), to find it in the carrier's console; null until the carrier holds it."),
    ));
    z::object(fields)
}

pub fn brand_type() -> Schema {
    z::enumeration(&["standard", "low-volume", "sole-proprietor"])
}

pub fn brand_stock() -> Schema {
    z::object([
        ("exchange", z::string().trim().to_upper_case().regex(r"^[A-Z][A-Z0-9]{1,9}$", Some("the exchange as the carriers name it, such as NASDAQ, NYSE, LON or B3"))),
        ("ticker", z::string().trim().to_upper_case().regex(r"^[A-Z0-9.-]{1,10}$", Some("the ticker, such as ACME"))),
    ])
    .describe("A public company's stock exchange and ticker: the carriers check them, and confirm the business by Authentication+, an email to the contact to answer within 7 days.")
}

pub fn brand_entity_type() -> Schema {
    z::enumeration(&["corporation", "llc", "partnership", "co-operative", "non-profit", "government", "sole-proprietorship"]).describe(
        "The business's legal form (a standard brand; LLC when not given). A non-profit is filed in the not-for-profit industry and a government body in the government one, whatever industry is given.",
    )
}

pub const BRAND_INDUSTRIES: [&str; 33] = [
    "agriculture",
    "automotive",
    "banking",
    "construction",
    "consumer",
    "education",
    "electronics",
    "engineering",
    "energy",
    "fast-moving-consumer-goods",
    "financial",
    "fintech",
    "food-and-beverage",
    "government",
    "healthcare",
    "hospitality",
    "insurance",
    "jewelry",
    "legal",
    "manufacturing",
    "media",
    "not-for-profit",
    "oil-and-gas",
    "online",
    "professional-services",
    "raw-materials",
    "real-estate",
    "religion",
    "retail",
    "technology",
    "telecommunications",
    "transportation",
    "travel",
];

pub fn brand_industry() -> Schema {
    z::enumeration(&BRAND_INDUSTRIES).describe("The industry the carrier files the brand under (professional services when not given).")
}

pub fn brand_contact() -> Schema {
    z::object([
        ("name", z::string()),
        ("email", z::string()),
        ("phone", typed_phone()),
        ("title", z::string().trim().min(1).optional().describe("The contact's job title, which the carrier asks of a standard brand's representative.")),
    ])
}

pub fn draft_contact() -> Schema {
    z::object([("name", z::string().default("")), ("email", z::string().default("")), ("phone", z::string().max(40).default("")), ("title", z::string().optional())])
}

pub fn draft_address() -> Schema {
    z::object([
        ("lines", z::array(z::string()).default(Value::Array(Vec::new()))),
        ("city", z::string().default("")),
        ("region", z::string().nullable().default(Value::Null)),
        ("postalCode", z::string().nullable().default(Value::Null)),
        ("country", z::string().default("")),
    ])
}

pub fn brand_status() -> Schema {
    z::enumeration(&["draft", "pending", "in-review", "awaiting-code", "approved", "rejected", "suspended", "deleting", "deleted"])
}

pub fn brand_identity() -> Schema {
    z::enumeration(&["self-declared", "unverified", "verified", "vetted-verified"])
}

pub fn brand_feedback() -> Schema {
    z::object([
        ("code", z::enumeration(&["tax-id", "stock-symbol", "nonprofit", "government-entity", "other"])),
        ("field", z::string().nullable()),
        ("message", z::string()),
    ])
}

pub fn brand_appeal_category() -> Schema {
    z::enumeration(&["tax-id", "stock-symbol", "nonprofit", "government", "score", "other"])
}

pub fn brand_action() -> Schema {
    z::enumeration(&["resubmit", "confirm-code", "resend-code", "upgrade", "retry-authentication", "appeal", "delete"])
}

pub fn brand() -> Schema {
    let mut fields = vec![
        ("id", id()),
        ("sendingBusinessId", id()),
        ("type", brand_type()),
        ("legalName", z::string()),
        ("taxId", z::string().nullable().describe("The tax number filed; null to a caller who may not manage phone settings.")),
        ("address", draft_address().nullable().describe("The business's address as filed; null to a caller who may not manage phone settings.")),
        ("website", z::string().nullable()),
        ("contact", draft_contact().nullable().describe("Who the carriers contact about the brand; null to a caller who may not manage phone settings.")),
        ("entityType", brand_entity_type().nullable()),
        ("industry", brand_industry().nullable()),
        ("stock", brand_stock().nullable()),
    ];
    fields.extend(review());
    fields.extend(vec![
        ("status", brand_status()),
        ("carrierGroup", z::enumeration(&["standard", "light"])),
        ("carrierGroupChangeable", z::literal(false)),
        ("fee", money().nullable()),
        ("identity", brand_identity().nullable().describe("What the carriers found about the business's identity, once they checked it.")),
        ("trustScore", z::number().int().min(0.0).max(100.0).nullable().describe("The carriers' vetting score, 0 to 100, which sets a standard brand's daily limits; null until vetted.")),
        ("carrierId", z::string().nullable().describe("The Campaign Registry's id for the brand, once registered.")),
        ("feedback", z::array(brand_feedback()).describe("What the carriers asked to fix, each pointing at its field.")),
        (
            "limits",
            z::object([
                (
                    "perDay",
                    z::number()
                        .int()
                        .nullable()
                        .describe("About how many text segments a day the brand may send to T-Mobile customers, the daily cap the carriers publish; null where none is set yet."),
                ),
                ("campaigns", z::string().describe("Which campaigns the brand may register, in plain words.")),
            ]),
        ),
        (
            "vetting",
            z::object([("status", z::enumeration(&["pending", "vetted", "failed", "declined"])), ("requestedAt", instant().nullable())])
                .nullable()
                .describe("A secondary vetting asked for after registration (a low-volume brand upgraded), while and once it is done."),
        ),
        (
            "authentication",
            z::object([("status", z::enumeration(&["pending", "verified", "expired", "failed"])), ("email", z::string().nullable()), ("retries", z::number().int())])
                .nullable()
                .describe("A public company's Authentication+: the carriers email its contact, who confirms the business; null for other brands."),
        ),
        (
            "code",
            z::object([("phone", z::string()), ("sentAt", instant().nullable()), ("expiresAt", instant().nullable()), ("resends", z::number().int())])
                .nullable()
                .describe("A sole proprietor's one-time confirmation texted to their mobile, while the brand waits for it."),
        ),
        (
            "appeal",
            z::object([
                ("status", z::enumeration(&["requested", "accepted", "declined"])),
                ("category", z::string()),
                ("filedAt", instant()),
                ("explanation", z::string().describe("Why the business says the finding is wrong, as it gave it, for the carrier’s support team.")),
                ("newVetting", z::boolean().describe("Asked as a new vetting: the score was older than 45 days, so it is vetted again at the vetting fee.")),
            ])
            .nullable()
            .describe("The brand's appeal to the carriers: requested, then accepted once the carriers verify the business or score it again; one they decline leaves the brand as it was."),
        ),
        (
            "request",
            z::object([
                ("kind", z::enumeration(&["vet", "appeal", "delete"])),
                ("status", z::enumeration(&["with-support", "done", "declined"])),
                ("reason", z::string().nullable()),
                ("requestedAt", instant()),
                ("decidedAt", instant().nullable()),
            ])
            .nullable()
            .describe("The latest ask the carrier takes only through its support team (a vetting, an appeal, a deletion): with them, done, or declined with their reason. One at a time."),
        ),
        ("actions", z::array(brand_action()).describe("What can be done with the brand now.")),
        (
            "appealCategories",
            z::array(brand_appeal_category()).describe("What an appeal of the brand can ask the carriers to look at again now (a2p-brands.appeal category); empty when nothing can be appealed."),
        ),
        (
            "scoreAppealRevets",
            z::boolean().describe("Whether an appeal of the score now is a new vetting, its score being older than 45 days: charged the vetting fee rather than the appeal fee."),
        ),
    ]);
    z::object(fields)
}

pub fn campaign_problem() -> Schema {
    z::object([("errorCode", z::string().nullable()), ("description", z::string()), ("fields", z::array(z::string()))])
}

pub fn campaign_limit() -> Schema {
    z::object([
        ("carrier", z::string()),
        ("perSecond", z::number().nonnegative().nullable()),
        ("perMinute", z::number().nonnegative().nullable()),
        ("perDay", z::number().nonnegative().nullable()),
        ("tier", z::string().nullable()),
        ("shared", z::boolean()),
    ])
}

pub fn month_tier() -> Schema {
    z::enumeration(&["standard", "low-volume", "sole-proprietor", "charity", "emergency", "agents-franchises"])
}

pub fn campaign_use_case() -> Schema {
    z::enumeration(&CAMPAIGN_USE_CASES)
}

pub fn campaign() -> Schema {
    let mut fields = vec![
        ("id", id()),
        ("brandId", id()),
        ("useCase", z::string()),
        ("description", z::string()),
        ("samples", z::array(z::string())),
        ("optIn", z::string()),
        ("optOutReply", z::string()),
        ("helpReply", z::string()),
        ("privacyPolicyUrl", z::string().nullable()),
        ("termsUrl", z::string().nullable()),
        ("ageGated", z::boolean()),
        ("directLending", z::boolean()),
        ("optInKeywords", z::array(z::string()).describe("Words people text to opt in, filed with optInMessage; empty when none.")),
        ("optInMessage", z::string().nullable().describe("The reply to someone who texts an opt-in keyword; null when none.")),
    ];
    fields.extend(review());
    fields.extend(vec![
        ("status", z::enumeration(&CAMPAIGN_STATUSES)),
        ("numberIds", z::array(id())),
        (
            "numberRegistrations",
            z::array(z::object([("numberId", id()), ("status", z::enumeration(&["pending", "registered", "failed"])), ("reason", z::string().nullable())]))
                .describe("Where the carriers' registration of each of its numbers stands: a number texts only once registered."),
        ),
        ("problems", z::array(campaign_problem()).describe("Each problem the carrier found when it failed the campaign, in its words with the fields it names; empty otherwise.")),
        ("limits", z::array(campaign_limit()).describe("The carriers' limits on its texts once approved; empty before.")),
        ("filings", z::number().int().nonnegative().describe("How many times it was filed with the carriers; each was vetted again.")),
        ("filesItself", z::boolean().describe("A draft that files itself once the carriers approve its brand.")),
        ("addNumbers", z::boolean().describe("Whether the US texting numbers in no campaign join it by themselves once it is approved.")),
        (
            "maxNumbers",
            z::number().int().positive().nullable().describe(
                "How many numbers it takes: one for a sole proprietor's; null, as many as the carrier lets it hold (Twilio's pool is 400 unless it approved more, and says when it is full).",
            ),
        ),
        (
            "fees",
            z::object([("vettingItem", z::string()), ("vetting", money().nullable()), ("monthItem", z::string()), ("month", money().nullable()), ("monthTier", month_tier())]).describe(
                "The Wallet items it is charged as, and about what each costs as our price book holds the carrier's fees now: the vetting (once a campaign, and again for one registered in its place) and each month from its approval until it is deleted. What is charged is settled at what the carrier billed.",
            ),
        ),
    ]);
    z::object(fields)
}

pub fn registration() -> Schema {
    z::object([
        ("kind", z::enumeration(&["brand", "campaign"])),
        ("subAccount", z::object([("id", id()), ("name", z::string())])),
        ("brand", brand().nullable().describe("The brand, when kind is brand.")),
        ("campaign", campaign().nullable().describe("The campaign, when kind is campaign.")),
    ])
}

pub fn toll_free() -> Schema {
    let mut fields = vec![("id", id())];
    fields.extend(review());
    fields.push(("status", z::enumeration(&["pending", "verified", "rejected"])));
    z::object(fields)
}

pub fn call_status() -> Schema {
    z::enumeration(&["blocked", "queued", "ringing", "in-progress", "completed", "missed", "voicemail", "forwarded", "rejected", "failed", "busy"])
}

pub fn leg_kind() -> Schema {
    z::enumeration(&["original", "transfer", "participant", "forward"])
}

pub fn call() -> Schema {
    z::object([
        ("id", id()),
        ("conversationId", id().nullable()),
        ("contactId", id().nullable()),
        ("contactName", z::string().nullable().optional().describe("Who it is with, when it rang you or you took it and the Contact is not one you may open.")),
        ("channel", z::enumeration(&["call", "whatsapp"])),
        ("channelAccountId", id().nullable()),
        ("direction", z::enumeration(&["inbound", "outbound"])),
        ("from", z::string()),
        ("to", z::string()),
        ("callerId", z::string()),
        ("status", call_status()),
        ("result", z::enumeration(&["answered", "missed", "voicemail", "forwarded", "ringing", "queued", "blocked", "rejected", "failed", "busy"])),
        ("statusDetail", z::string().nullable()),
        ("blockedReason", z::string().nullable()),
        ("userId", id().nullable()),
        ("answeredBy", id().nullable()),
        ("startedAt", instant()),
        ("answeredAt", instant().nullable()),
        ("endedAt", instant().nullable()),
        ("durationSeconds", z::number().int().nonnegative().nullable()),
        ("muted", z::boolean()),
        ("onHold", z::boolean()),
        ("emergency", z::boolean()),
        ("spam", z::boolean()),
        ("logged", z::boolean()),
        ("outcomeId", id().nullable()),
        ("outcome", z::string().nullable()),
        ("notes", z::string().nullable()),
        ("menuOption", z::string().nullable()),
        ("legs", z::array(z::object([("to", z::string()), ("userId", id().nullable()), ("state", z::string()), ("kind", leg_kind()), ("muted", z::boolean().optional())]))),
        (
            "recording",
            z::object([
                ("state", z::enumeration(&["off", "recording", "stopped", "expired", "not-consented", "failed"])),
                ("noticePlayed", z::boolean()),
                ("unavailable", z::literal(true).optional()),
            ]),
        ),
        ("transcription", z::object([("state", z::enumeration(&["off", "pending", "ready", "stopped", "skipped"])), ("reason", z::string().nullable())])),
        ("source", z::object([("poolId", id()), ("source", z::string().nullable()), ("page", z::string().nullable()), ("uncertain", z::boolean())]).nullable()),
        ("byAiAgent", z::boolean()),
        ("aiAgentName", z::string().nullable()),
        ("noVoicemail", z::literal(true).optional()),
    ])
}

pub fn recording_out() -> Schema {
    z::object([
        ("callId", id()),
        ("url", z::url()),
        ("expiresAt", instant()),
        ("ready", z::boolean().default(false)),
        ("durationSeconds", z::number().int().nonnegative()),
        ("startsWithNotice", z::boolean()),
        ("stoppedAtSecond", z::number().int().nonnegative().nullable()),
    ])
}

pub fn transcript_out() -> Schema {
    z::object([
        ("callId", id()),
        ("status", z::enumeration(&["pending", "ready", "skipped"])),
        ("reason", z::string().nullable()),
        (
            "segments",
            z::array(z::object([
                ("speaker", z::enumeration(&["contact", "user", "other"])),
                ("userId", id().nullable()),
                ("text", z::string()),
                ("atSecond", z::number().nonnegative()),
            ])),
        ),
        ("summary", z::string().nullable()),
        ("coversUntilSecond", z::number().nonnegative().nullable()),
        ("agentLeftAtSecond", z::number().nonnegative().nullable()),
    ])
}

pub fn outcome() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("deletedAt", instant().nullable())])
}

pub fn phone_settings() -> Schema {
    z::object([
        ("localPresence", z::boolean()),
        ("likelySpam", z::enumeration(&["ring", "voicemail", "reject"])),
        ("outcomeRequired", z::boolean()),
        ("automaticLookups", z::boolean()),
        ("optOutFooter", z::boolean()),
        ("highRiskCountries", z::array(country_code())),
        ("callCountries", z::array(country_code())),
    ])
}

pub fn user_phone_settings() -> Schema {
    z::object([("userId", id()), ("forwardCalls", forwarding().nullable()), ("forwardTextsTo", phone_number().nullable()), ("forwardTextsVerified", z::boolean())])
}

pub fn greeting() -> Schema {
    z::object([
        ("owner", z::object([("kind", z::enumeration(&["number", "user"])), ("id", id())])),
        ("kind", z::enumeration(&["text", "recording"])),
        ("text", z::string().nullable()),
        ("contentType", z::string().nullable()),
    ])
}

pub fn drop_recording() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("script", z::string())])
}

pub fn drop() -> Schema {
    z::object([
        ("id", id()),
        ("contactId", id()),
        ("recordingId", id()),
        ("status", z::enumeration(&["blocked", "queued", "delivered", "failed"])),
        ("statusDetail", z::string().nullable()),
        ("blockedReason", z::string().nullable()),
        ("messageId", id().nullable()),
        ("awaitingReport", z::boolean()),
    ])
}

pub fn block() -> Schema {
    z::object([("id", id()), ("number", phone_number()), ("createdAt", instant())])
}

pub fn list_page() -> Vec<(&'static str, Schema)> {
    vec![("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(200.0).optional())]
}

pub fn lookup() -> Schema {
    z::object([
        ("phone", phone_number()),
        ("lineType", z::enumeration(&["mobile", "landline", "voip", "unknown", "invalid"])),
        ("carrier", z::string().nullable()),
        ("checkedAt", instant()),
        ("cost", money().nullable()),
    ])
}

pub fn verified_number() -> Schema {
    z::object([
        ("id", id()),
        ("number", phone_number()),
        ("status", z::enumeration(&["pending", "verified", "failed"])),
        ("attemptsLeft", z::number().int().nonnegative()),
        ("calls", z::number().int().nonnegative()),
        ("version", z::number().int().positive()),
        ("flow", z::enumeration(&["spoken", "keypad"])),
        ("code", z::string().nullable()),
        ("reason", z::string().nullable()),
    ])
}

pub fn menu_option() -> Schema {
    z::object([("key", z::string().regex(r"^[0-9*#]$", None)), ("target", target())])
}

pub fn menu(time_zone: Schema) -> Schema {
    z::object([
        ("greeting", z::object([("text", z::string().optional()), ("audio", upload().optional())])),
        ("options", z::array(menu_option())),
        ("holdMusic", z::boolean()),
        ("retries", z::number().int().nonnegative()),
        ("noInput", target()),
        ("hours", business_hours(time_zone).nullable()),
        ("outsideHours", target().nullable()),
    ])
}

pub fn ivr() -> Schema {
    z::object([
        ("id", id()),
        ("numberId", id()),
        ("name", z::string()),
        ("answers", z::boolean().describe("Whether the number's calls reach it first; another live menu is opened from a menu.")),
        ("draft", menu(known_time_zone())),
        ("live", menu(known_time_zone()).nullable()),
        ("liveVersion", z::number().int().positive().nullable()),
        ("versions", z::array(z::object([("version", z::number().int().positive()), ("publishedAt", instant())]))),
    ])
}

pub fn pool() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("numberIds", z::array(id())), ("ring", answering()), ("allowedHosts", z::array(z::string())), ("script", z::string())])
}

pub fn tracking_source() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("numberId", id().nullable()), ("createdAt", instant())])
}
