// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::kit::bearer_text;
use madops_base::record::ID;
use madops_base::shared::form_fields::fields_for;
use madops_base::shared::wall_clock::is_named_time_zone;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub fn id() -> Schema {
    ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub const ZONE_MESSAGE: &str = "Use a named time zone, such as Europe/Berlin or America/New_York; offsets such as GMT+2 are not accepted.";

const COMMON_ZONES: [&str; 16] = [
    "UTC",
    "Europe/London",
    "Europe/Berlin",
    "Europe/Madrid",
    "Europe/Paris",
    "America/New_York",
    "America/Chicago",
    "America/Denver",
    "America/Los_Angeles",
    "America/Sao_Paulo",
    "Asia/Kolkata",
    "Asia/Dubai",
    "Asia/Tokyo",
    "Asia/Kathmandu",
    "Australia/Sydney",
    "Pacific/Auckland",
];

pub static TIME_ZONE: LazyLock<Schema> = LazyLock::new(|| {
    z::union(vec![z::enumeration(&COMMON_ZONES), z::string().refine(|v| v.as_str().is_some_and(is_named_time_zone), ZONE_MESSAGE)]).error(ZONE_MESSAGE)
});

pub fn time_zone() -> Schema {
    TIME_ZONE.clone()
}

pub fn local_time() -> Schema {
    z::string().regex(r"^([01]\d|2[0-3]):[0-5]\d$", Some("a time of day as HH:MM, such as 09:30"))
}

pub fn offset() -> Schema {
    z::string().regex(r"^[+-]\d{2}:\d{2}$", Some("a UTC offset such as -04:00"))
}

pub const WEEKDAY_NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

pub fn weekday() -> Schema {
    z::enumeration(&WEEKDAY_NAMES)
}

pub fn open_window() -> Schema {
    z::object([("opens", local_time()), ("closes", z::union(vec![local_time(), z::literal("24:00")]))])
}

pub static BUSINESS_HOURS: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("timeZone", time_zone()),
        ("weekly", z::array(z::object([("day", weekday()), ("windows", z::array(open_window()).min(1))]))),
        ("exceptions", z::array(z::object([("date", local_date()), ("windows", z::array(open_window()))])).default(json!([]))),
    ])
});

pub fn business_hours() -> Schema {
    BUSINESS_HOURS.clone()
}

pub fn recurrence() -> Schema {
    z::object([
        ("rule", z::string().regex(r"^FREQ=(DAILY|WEEKLY|MONTHLY|YEARLY)(;[A-Z]+=[^;]+)*$", None)),
        ("timeZone", time_zone()),
        ("startsOn", local_date()),
        ("startsAt", local_time().optional()),
    ])
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string().regex("^[A-Z]{3}$", None))])
}

pub fn phone_number() -> Schema {
    z::string().regex(r"^\+[1-9]\d{6,14}$", Some("a phone number in E.164, such as +14155550100"))
}

pub fn typed_phone() -> Schema {
    z::string()
        .trim()
        .min(1)
        .message("Give a phone number, or leave it out.")
        .max(40)
        .message("That phone number is too long.")
        .describe("A phone number, with its country code or as written in the business's country; kept in E.164.")
}

pub fn email_address() -> Schema {
    z::email().transform(|v| match v {
        Value::String(s) => Value::String(madops_base::shared::js::to_lower(&s)),
        other => other,
    })
}

pub fn channel_kind() -> Schema {
    z::union(vec![
        z::enumeration(&["sms", "mms", "email", "call", "whatsapp", "facebook", "instagram", "telegram", "tiktok", "live-chat", "social-comment"]),
        z::string().length(45).regex("^provider:[0-9a-f-]{36}$", None),
    ])
}

pub const PRESETS: [&str; 4] = ["class", "round-robin", "rental", "table"];

pub fn preset() -> Schema {
    z::enumeration(&PRESETS)
}

pub fn assignment() -> Schema {
    z::object([("mode", z::enumeration(&["one", "round-robin", "collective"])), ("userIds", z::array(id())), ("bookerPicks", z::boolean().default(false))])
}

pub fn resource_need() -> Schema {
    z::object([("pick", z::enumeration(&["all", "one-of"])), ("resourceIds", z::array(id()).min(1))])
}

pub fn payment() -> Schema {
    z::object([
        ("price", money().nullable()),
        ("deposit", money().nullable().default(Value::Null)),
        ("paymentAccountId", id()),
        ("holdSeconds", z::number().int().positive()),
        ("refundFullHoursBefore", z::number().int().nonnegative().nullable().default(Value::Null)),
        ("chargeRestHoursBefore", z::number().int().positive().nullable().default(Value::Null)),
    ])
}

pub fn add_on() -> Schema {
    z::object([("id", id().optional()), ("name", z::string().min(1)), ("price", money()), ("extraMinutes", z::number().int().nonnegative().default(0))])
}

pub fn add_on_out() -> Schema {
    add_on().extend([("id", id())])
}

pub fn rental() -> Schema {
    z::object([("perHour", money()), ("perDay", money().nullable().default(Value::Null)), ("addOns", z::array(add_on()).default(json!([])))])
}

pub fn rental_out() -> Schema {
    z::object([("perHour", money()), ("perDay", money().nullable()), ("addOns", z::array(add_on_out()))])
}

pub fn location() -> Schema {
    z::object([
        ("kind", z::enumeration(&["video", "phone", "address"])),
        ("address", z::string().optional()),
        ("provider", z::string().trim().min(1).max(40).optional()),
    ])
}

pub const FIELD_KINDS: [&str; 11] = ["text", "email", "phone", "date", "number", "choice", "checkbox", "address", "consent", "content", "hidden"];

pub fn form_field() -> Schema {
    fields_for(&FIELD_KINDS).extend([("type", z::enumeration(&FIELD_KINDS).default("text"))])
}

pub fn stored_form_field() -> Schema {
    form_field().extend([("key", z::string().min(1))])
}

fn consent() -> Schema {
    z::object([("wording", z::string().min(1)), ("purpose", z::string())]).nullable()
}

pub fn form() -> Schema {
    z::object([("fields", z::array(form_field())), ("consent", consent())])
}

pub fn stored_form() -> Schema {
    z::object([("fields", z::array(stored_form_field())), ("consent", consent())])
}

pub fn redirect_url_ok(value: &str) -> bool {
    match madops_base::front::start::whatwg_url(value) {
        Some(url) => (url.protocol == "https:" || url.protocol == "http:") && !url.hostname.is_empty(),
        None => false,
    }
}

pub fn redirect_url() -> Schema {
    z::string().trim().max(2_000).refine(|v| v.as_str().is_some_and(redirect_url_ok), "Give a whole web address, such as https://example.com/thank-you.")
}

pub fn calendar_options() -> Vec<(&'static str, Schema)> {
    vec![
        ("name", z::string().trim().min(1).max(200)),
        ("timeZone", time_zone()),
        ("preset", preset().nullable().optional()),
        ("durationMinutes", z::number().int().positive().max(10_080).optional()),
        ("durations", z::array(z::number().int().positive().max(10_080)).optional()),
        ("slotIntervalMinutes", z::number().int().positive().max(1_440).optional()),
        ("seats", z::number().int().min(1).max(10_000).optional()),
        ("assignment", assignment().optional()),
        ("resources", resource_need().nullable().optional()),
        ("hours", business_hours().nullable().optional()),
        ("bufferBeforeMinutes", z::number().int().nonnegative().max(1_440).optional()),
        ("bufferAfterMinutes", z::number().int().nonnegative().max(1_440).optional()),
        ("noticeMinutes", z::number().int().nonnegative().optional()),
        ("windowDays", z::number().int().positive().max(3_650).optional()),
        ("payment", payment().nullable().optional()),
        ("rental", rental().nullable().optional()),
        ("locations", z::array(location()).optional()),
        ("selfServiceUntilHours", z::number().int().nonnegative().nullable().optional()),
        ("fixedTimeZone", z::boolean().optional()),
        ("form", form().optional()),
        ("active", z::boolean().optional()),
        ("description", z::string().trim().max(2_000).nullable().optional()),
        (
            "productId",
            id().nullable().optional().describe("A catalogue product (id from payments.products.list) whose one-time price a booking costs, kept as it is when chosen; null for none."),
        ),
        ("color", z::string().trim().max(40).nullable().optional().describe("A colour the calendar grid shows its bookings in, such as #2563eb or teal.")),
        (
            "outsideTitle",
            z::enumeration(&["calendar", "busy"])
                .optional()
                .describe("How its bookings are titled in outside calendars: the Calendar's name, or \"Busy\" (private: no name of the Calendar or the person)."),
        ),
        (
            "allowGuests",
            z::boolean().optional().describe("Whether a person booking on its page may add guests by name and email (on unless switched off); staff may always add them."),
        ),
        (
            "redirectUrl",
            redirect_url()
                .nullable()
                .optional()
                .describe("Where its booking page sends a visitor once they have booked (a thank-you page of the business's own site, https or http); null shows the page's own confirmation."),
        ),
        (
            "maxPerDay",
            z::number()
                .int()
                .positive()
                .max(1_000)
                .nullable()
                .optional()
                .describe("The most bookings a booking page takes with one User on this Calendar in one day of its zone; null for no limit. Staff booking by hand are not held to it."),
        ),
    ]
}

pub fn binding() -> Schema {
    z::object([("key", z::string()), ("kind", z::enumeration(&["user", "payment-account", "resource"])), ("value", id().nullable())])
}

fn message() -> Schema {
    z::object([("channel", z::string()), ("channelAccountId", id().nullable()), ("from", z::string().nullable()), ("subject", z::string().nullable()), ("body", z::string())])
}

pub static CALENDAR: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("link", z::string()),
        ("timeZone", z::string()),
        ("preset", preset().nullable()),
        ("durationMinutes", z::number().int()),
        ("durations", z::array(z::number().int())),
        ("slotIntervalMinutes", z::number().int()),
        ("seats", z::number().int()),
        ("assignment", assignment()),
        ("resources", resource_need().nullable()),
        ("hours", business_hours().nullable()),
        ("bufferBeforeMinutes", z::number().int()),
        ("bufferAfterMinutes", z::number().int()),
        ("noticeMinutes", z::number().int()),
        ("windowDays", z::number().int()),
        ("payment", payment().nullable()),
        ("rental", rental_out().nullable()),
        ("locations", z::array(location())),
        ("selfServiceUntilHours", z::number().int().nullable()),
        ("fixedTimeZone", z::boolean()),
        ("form", stored_form()),
        ("active", z::boolean()),
        ("bindings", z::array(binding())),
        (
            "confirmations",
            z::array(z::object([("channel", z::string()), ("channelAccountId", id().nullable()), ("from", z::string().nullable()), ("subject", z::string().nullable()), ("body", z::string())])),
        ),
        ("notifyStaff", z::boolean()),
        ("reminders", z::array(z::object([("minutesBefore", z::number().int()), ("channel", z::string()), ("channelAccountId", id().nullable()), ("body", z::string())]))),
        ("reminderWindow", z::object([("opens", local_time()), ("closes", local_time())]).nullable()),
        ("cancellationMessages", z::array(message()).nullable()),
        ("rescheduleMessages", z::array(message()).nullable()),
        ("followUp", z::object([("minutesAfter", z::number().int()), ("messages", z::array(message()))]).nullable()),
        ("outsideTitle", z::enumeration(&["calendar", "busy"])),
        ("maxPerDay", z::number().int().nullable()),
        ("allowGuests", z::boolean()),
        ("redirectUrl", z::string().nullable()),
        ("description", z::string().nullable()),
        ("color", z::string().nullable()),
        ("published", z::boolean()),
        ("notifyEmails", z::array(z::string())),
        ("product", z::object([("id", id()), ("name", z::string()), ("price", money())]).nullable()),
        ("url", z::string().optional()),
        ("embed", z::string().optional()),
        ("customSlug", z::string().nullable()),
        ("customLink", z::string().nullable().optional()),
        ("deletedAt", instant().nullable()),
    ])
});

pub fn calendar() -> Schema {
    CALENDAR.clone()
}

pub fn schedule() -> Schema {
    z::object([("ownerKind", z::enumeration(&["user", "resource"])), ("ownerId", id()), ("hours", business_hours())])
}

pub fn resource() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("timeZone", z::string()), ("hours", business_hours()), ("deletedAt", instant().nullable())])
}

pub fn local_start() -> Schema {
    z::object([("date", local_date()), ("time", local_time()), ("offset", offset())])
}

pub fn slot() -> Schema {
    z::object([
        ("start", instant()),
        ("end", instant()),
        ("local", local_start()),
        ("label", z::string()),
        ("seatsLeft", z::number().int().nullable()),
        ("userIds", z::array(id())),
        ("resourceIds", z::array(id())),
    ])
}

pub fn hours_narrowed() -> Schema {
    z::object([("userIds", z::array(id())), ("resourceIds", z::array(id())), ("note", z::string())]).nullable()
}

pub const BOOKING_SOURCES: [&str; 8] = ["booking-page", "embed", "staff", "ai-agent", "workflow", "client-portal", "app", "import"];

pub fn booking_source() -> Schema {
    z::enumeration(&BOOKING_SOURCES)
}

pub const BUILT_IN_STATUSES: [&str; 6] = ["held", "booked", "confirmed", "showed", "no-show", "cancelled"];
pub const SETTABLE_STATUSES: [&str; 4] = ["booked", "confirmed", "showed", "no-show"];

pub fn reminder() -> Schema {
    z::object([
        ("id", id()),
        ("offsetMinutes", z::number().int()),
        ("channel", channel_kind()),
        ("dueAt", instant()),
        ("runsAt", instant().nullable()),
        ("status", z::enumeration(&["queued", "sending", "sent", "dropped", "removed", "blocked"])),
        ("detail", z::string().nullable()),
        ("text", z::string()),
    ])
}

pub fn booking_line() -> Schema {
    z::object([("kind", z::enumeration(&["service", "add-on", "product", "rental", "fee"])), ("name", z::string()), ("amount", money())])
}

pub fn payment_state() -> Schema {
    z::object([
        ("status", z::enumeration(&["none", "pending", "paid", "part-paid", "refunded"])),
        ("paymentAccountId", id().nullable()),
        ("paymentIds", z::array(id())),
        ("paid", money().nullable()),
        ("due", money().nullable()),
        ("refunded", money().nullable()),
        ("restHoursBefore", z::number().int().positive().nullable().optional()),
        ("restInvoiceId", id().nullable().optional()),
        ("restFailedAt", instant().nullable().optional()),
    ])
}

pub fn booking_location() -> Schema {
    z::object([
        ("kind", z::enumeration(&["video", "phone", "address", "none"])),
        ("provider", z::string().nullable().optional()),
        ("videoUrl", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("address", z::string().nullable()),
    ])
}

pub fn booked_as() -> Schema {
    z::object([("firstName", z::string()), ("lastName", z::string().nullable())])
}

fn booking_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("id", id()),
        ("calendarId", id()),
        ("contactId", id()),
        ("title", z::string().nullable()),
        ("bookedAs", booked_as().nullable()),
        ("status", z::string()),
        ("start", instant()),
        ("end", instant()),
        ("timeZone", z::string()),
        ("seats", z::number().int()),
        ("guests", z::array(z::object([("name", z::string()), ("email", z::string())]))),
        ("userIds", z::array(id())),
        ("resourceIds", z::array(id())),
        (
            "series",
            z::object([("id", id()), ("originalDate", local_date().nullable()), ("index", z::number().int().optional()), ("count", z::number().int().optional())]).nullable(),
        ),
        ("holdExpiresAt", instant().nullable()),
        ("payment", payment_state()),
        ("location", booking_location()),
        ("lines", z::array(booking_line())),
        ("total", money().nullable()),
        ("reminders", z::array(reminder())),
        ("noteIds", z::array(id())),
        ("answers", z::record(z::string(), z::unknown())),
        ("imported", z::boolean()),
        ("outsideEventId", z::string().nullable()),
        ("source", booking_source().nullable()),
        ("reschedules", z::number().int()),
        ("opportunityId", id().nullable()),
        ("selfService", z::object([("token", bearer_text(z::string())), ("link", bearer_text(z::string()))]).nullable()),
        ("createdAt", instant()),
        ("cancelledAt", instant().nullable()),
    ]
}

pub static BOOKING: LazyLock<Schema> = LazyLock::new(|| z::object(booking_fields()));

pub fn booking() -> Schema {
    BOOKING.clone()
}

pub fn occurrence() -> Schema {
    z::object([
        ("originalDate", local_date()),
        ("state", z::enumeration(&["booked", "moved", "cancelled"])),
        ("start", instant().nullable()),
        ("end", instant().nullable()),
        ("status", z::string()),
    ])
}

pub fn series_scope() -> Schema {
    z::enumeration(&["this", "following", "all"])
}

pub static BOOKING_WITH_OCCURRENCES: LazyLock<Schema> = LazyLock::new(|| booking().extend([("occurrences", z::array(occurrence()))]));

pub fn booking_with_occurrences() -> Schema {
    BOOKING_WITH_OCCURRENCES.clone()
}

pub fn booking_to_visitor() -> Schema {
    booking().extend([("contactId", id().nullable().describe("The Contact booked; null in the answer to a visitor (a booking page), whom it never names."))])
}

pub fn booking_to_visitor_with_occurrences() -> Schema {
    booking_to_visitor().extend([("occurrences", z::array(occurrence()))])
}

pub fn person() -> Schema {
    z::object([
        ("firstName", z::string().trim().min(1).max(200)),
        ("lastName", z::string().max(200).optional()),
        ("email", email_address().optional()),
        ("phone", typed_phone().optional()),
    ])
}

pub fn local_when() -> Schema {
    z::object([("date", local_date()), ("time", local_time()), ("offset", offset().optional())])
}

pub fn when() -> Vec<(&'static str, Schema)> {
    vec![("start", instant().optional()), ("local", local_when().optional()), ("timeZone", time_zone().optional())]
}

pub fn status() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("color", z::string().nullable()), ("builtIn", z::boolean())])
}

pub const BOOKING_FIELDS: [&str; 6] = ["{{contact.first_name}}", "{{booking.start}}", "{{booking.calendar}}", "{{booking.location}}", "{{booking.link}}", "{{booking.manageLink}}"];

pub fn connection() -> Schema {
    z::object([
        ("id", id()),
        ("userId", id()),
        ("provider", z::string()),
        ("kind", z::enumeration(&["calendar", "video"])),
        ("status", z::enumeration(&["connected", "broken", "disconnected"])),
        ("calendars", z::array(z::object([("id", z::string()), ("name", z::string()), ("blocks", z::boolean()), ("receivesBookings", z::boolean())]))),
        ("lastSyncedAt", instant().nullable()),
        ("refusedCalendar", z::string().nullable()),
        ("withoutLink", z::array(z::object([("bookingId", id()), ("calendar", z::string()), ("start", instant())]))),
    ])
}

pub fn clash() -> Schema {
    z::object([
        ("id", id()),
        ("userId", id()),
        ("bookingId", id()),
        ("outsideEventId", z::string()),
        ("message", z::string()),
        ("fixes", z::array(z::enumeration(&["reschedule", "cancel", "keep-both"]))),
        ("status", z::enumeration(&["open", "resolved"])),
    ])
}

fn menu_categories() -> Schema {
    z::array(z::object([("name", z::string()), ("services", z::array(z::object([("calendarId", id()), ("price", money()), ("addOns", z::array(add_on_out()))])))]))
}

fn page_form() -> Schema {
    z::object([("fields", z::array(stored_form_field())), ("consent", z::object([("wording", z::string())]).nullable())])
}

pub fn page_view() -> Schema {
    z::object([
        ("available", z::boolean()),
        ("message", z::string().nullable()),
        ("kind", z::enumeration(&["calendar", "group", "link", "menu"])),
        ("timeZone", z::string()),
        ("fixedTimeZone", z::boolean()),
        ("contact", z::object([("firstName", z::string())]).nullable().optional()),
        (
            "calendars",
            z::array(z::object([
                ("id", id()),
                ("name", z::string()),
                ("durations", z::array(z::number().int())),
                ("seatsLeft", z::number().int().nullable().optional()),
                ("form", page_form()),
                ("payment", z::object([("price", money().nullable()), ("deposit", money().nullable())]).nullable()),
                ("redirectUrl", z::string().nullable().optional()),
                ("guests", z::boolean().optional()),
                ("rental", rental_out().nullable().optional()),
                ("description", z::string().nullable().optional()),
            ])),
        ),
        ("menu", z::object([("categories", menu_categories())]).nullable().optional()),
        ("form", page_form()),
        ("country", z::string().nullable()),
        ("brand", z::string()),
        ("business", z::string()),
    ])
}

pub fn group() -> Schema {
    z::object([("id", id()), ("name", z::string()), ("link", z::string()), ("calendarIds", z::array(id())), ("active", z::boolean())])
}

pub fn menu() -> Schema {
    z::object([("id", id()), ("link", z::string()), ("categories", menu_categories())])
}

pub fn one_time_link() -> Schema {
    z::object([("id", id()), ("url", z::string()), ("token", z::string()), ("contactId", id().nullable()), ("expiresAt", instant().nullable()), ("usedAt", instant().nullable())])
}
