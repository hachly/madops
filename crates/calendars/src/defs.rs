// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::kit::VISITOR_SENDS;
use madops_base::tenant::PrincipalKind;
use madops_base::shared::still_due::STILL_DUE_UNLISTED;
use madops_base::tool::{ActionClass, CopyRule, Exposure, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolNeed, ToolScope, UndoRule};
use serde_json::json;

pub fn calendars_availability_set() -> Tool {
    Tool {
        name: "calendars.availability.set",
        title: "Set a Calendar's hours",
        description: "Sets a Calendar's own opening hours (weekly windows in a named zone, and dates with other hours or closed), its buffers before and after, minimum notice, how far ahead people may book, and its slot interval. The Calendar's hours narrow its Users' own.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "noticeMinutes": 240})],
        ..Tool::default()
    }
}

pub fn calendars_blocks_create() -> Tool {
    Tool {
        name: "calendars.blocks.create",
        title: "Block off time",
        description: "Use this to block off time for one User, Calendar or Resource (a lunch, a day off, a room being cleaned), once or as a series: no slot is offered then and nobody books it, staff included. Appointments already in that time keep it; the answer names them so they can be moved.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"title": "Lunch", "userId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "start": "2027-06-15T12:00:00Z", "end": "2027-06-15T13:00:00Z", "timeZone": "Europe/London"})],
        ..Tool::default()
    }
}

pub fn calendars_blocks_delete() -> Tool {
    Tool {
        name: "calendars.blocks.delete",
        title: "Remove blocked off time",
        description: "Removes blocked off time (the whole series, for one): its time is open to appointments again. Undo puts it back.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_blocks_list() -> Tool {
    Tool {
        name: "calendars.blocks.list",
        title: "List blocked off time",
        description: "Blocked off time between two dates (at most 62 days), for the calendar grid: each block with its occurrences in the range, filtered by Users, Calendars or Resources (all when none is given).",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"from": "2027-06-14", "to": "2027-06-20"})],
        ..Tool::default()
    }
}

pub fn calendars_blocks_update() -> Tool {
    Tool {
        name: "calendars.blocks.update",
        title: "Change blocked off time",
        description: "Changes blocked off time: its title, whose time it blocks, its times or its series (null for none). Appointments in the new time keep it; the answer names them.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "title": "Long lunch"})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_cancel() -> Tool {
    Tool {
        name: "calendars.bookings.cancel",
        title: "Cancel an appointment",
        description: "Use this to cancel an appointment (id from calendars.bookings.list). For a series, occurrenceDate names an occurrence and scope how far the cancel reaches: 'this' occurrence alone (the default), 'following' (the series ends the day before it and no payment is refunded; from the first occurrence it is the whole series) or 'all' (the whole series, as with no occurrenceDate). Its time is freed, its reminders stop, and when the whole appointment is cancelled a payment is refunded if the Calendar's refund rule allows. A service menu visit is cancelled as one, whichever of its appointments is named: its services still on (not cancelled or attended); its payment is refunded only once nothing of it is left and none of it was attended. Undo brings back what it cancelled at its old times, checked as a staff appointment, with its reminders and the Calendar's confirmation: a time taken since refuses the undo, naming it. A cancel that refunded a payment cannot be undone; book again instead.",
        tables: vec!["records", "bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor, PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        includes: vec!["live-ai-agents.verify.use", "payments.checkouts.close"],
        mcp_core: true,
        not_shown_once: vec!["selfService"],
        ..Tool::default()
    }
}

pub fn calendars_bookings_clashes_check() -> Tool {
    Tool {
        name: "calendars.bookings.clashes.check",
        title: "Check bookings against other Sub-accounts",
        description: "Reads this Sub-account's coming bookings (the next year) and finds each whose User is also booked or busy at an overlapping time in another Sub-account of the Account. With any, the Sub-account keeps one Needs attention item naming each: its Calendar, its time, the User and the time they are held elsewhere, never the other Sub-account or its booking; with none, the item goes. Nothing is moved or cancelled: a person moves or cancels one of the two. clients.restore runs it for the Sub-account it restores, since a Sub-account's bookings hold nobody's time while it is in the trash; the item is read again when one of the bookings it names is moved or cancelled here.",
        tables: vec!["bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_clashes_recheck() -> Tool {
    Tool {
        name: "calendars.bookings.clashes.recheck",
        title: "Read a Sub-account's booking clashes again",
        description: "For the platform's timers only: when the time of a Sub-account's soonest clash with another Sub-account has passed, or a time it clashed with changed there (a booking moved or cancelled, an outside event removed, a calendar disconnected, a User's blocked off time placed, moved or removed, the Sub-account put in the trash), reads its bookings against the other Sub-accounts again and keeps its Needs attention item as it now stands: updated, or taken away once nothing clashes. An item that still says what it said is left as it is, with no Activity log entry.",
        tables: vec!["bookings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It only reads the bookings again and keeps the item as it stands; there is nothing to take back."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "calendars.bookings.clashes.recheck-due", "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2026-11-11T09:00:00.000Z"})],
        settles: true,
        ..Tool::default()
    }
}

pub fn calendars_bookings_clashes_recheck_elsewhere() -> Tool {
    Tool {
        name: "calendars.bookings.clashes.recheck-elsewhere",
        title: "Have other Sub-accounts' booking clashes read again",
        description: "For a Sub-account about to go to its Account's trash, where its bookings, outside events and blocked off time hold nobody's time: has each other Sub-account of the Account whose Needs attention item may name a clash with one of them read its item again, so a clash that is over leaves no item there. It changes nothing here and answers nothing of the other Sub-accounts. clients.delete runs it for the Sub-account it deletes, and so does an undo that may put one back in the trash.",
        tables: vec!["bookings", "calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_create() -> Tool {
    Tool {
        name: "calendars.bookings.create",
        title: "Book",
        description: "Use this to book a Contact (id from contacts.list) on a Calendar at a start calendars.slots.list offers; a time no longer free is refused. The Contact gets the Calendar's confirmation, and on a paid Calendar the price is left due. A series' answer lists the reminders of its first 10 occurrences; calendars.bookings.get has them all.",
        tables: vec!["records", "bookings", "calendar_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "calendars", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor, PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "start": "2027-06-15T13:00:00Z"})],
        mcp_core: true,
        not_shown_once: vec!["selfService", "visit.selfService"],
        attempt_limits: VISITOR_SENDS.to_vec(),
        ..Tool::default()
    }
}

pub fn calendars_bookings_details_get() -> Tool {
    Tool {
        name: "calendars.bookings.details-get",
        title: "Read an appointment from its details link",
        description: "For the appointment's details page: the business it is with (the Sub-account's name, else the Brand's), the Calendar, the time in the appointment's zone, and the first name already on the Contact.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::Visitor],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "01890a5d-ac96-7a7e-8000-000000000000", "token": "01890a5d-ac96-7a7e-8000-000000000000.example"})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_details_link() -> Tool {
    Tool {
        name: "calendars.bookings.details-link",
        title: "Make an appointment's details link",
        description: "A link to a short page showing the appointment, where the person enters their full name and email, saved on the appointment's Contact. It works once, for 7 days. An AI agent texts it after booking someone by phone.",
        tables: vec!["bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "01890a5d-ac96-7a7e-8000-000000000000"})],
        bearer: Some((vec!["link"], RoleAction::Edit)),
        ..Tool::default()
    }
}

pub fn calendars_bookings_details_save() -> Tool {
    Tool {
        name: "calendars.bookings.details-save",
        title: "Save a person's details from their appointment's link",
        description: "For the appointment's details page: the person's full name and email, saved on the appointment's Contact (contacts.update). The link then stops working.",
        tables: vec!["bookings"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::Visitor],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "01890a5d-ac96-7a7e-8000-000000000000", "token": "01890a5d-ac96-7a7e-8000-000000000000.example", "firstName": "Sam", "lastName": "Taylor", "email": "sam@example.com"})],
        includes: vec!["contacts.update"],
        ..Tool::default()
    }
}

pub fn calendars_bookings_erased_follow() -> Tool {
    Tool {
        name: "calendars.bookings.erased.follow",
        title: "Cancel an erased Contact's appointments still to come",
        description: "The platform's own job, once a Contact is erased (the erasure has already blanked their appointments): cancels for good each appointment of theirs still to come (a series that has begun ends before its next occurrence), so its reminders stop, its outside copies and meeting go and the times it held are read again for clashes. Nobody is told and no money moves: an appointment paid for puts a refund-due item in Needs attention. Bookings past stay as they are.",
        tables: vec!["bookings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An erasure is for good, and so is what follows from it."),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "contacts.erased", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["contacts.erased"],
        ..Tool::default()
    }
}

pub fn calendars_bookings_export() -> Tool {
    Tool {
        name: "calendars.bookings.export",
        title: "Export appointments",
        description: "Exports the appointments the caller may see as a CSV file, opened through records.files.link, filtered as calendars.bookings.list filters them. An internal agent waits for a person: every bulk export does.",
        tables: vec!["calendar_objects", "owned_files"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "calendars", action: RoleAction::Export },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"filter": "all"})],
        sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
        ..Tool::default()
    }
}

pub fn calendars_bookings_get() -> Tool {
    Tool {
        name: "calendars.bookings.get",
        title: "Read an appointment",
        description: "An appointment with its status, times in its zone, who and what is booked, payment, location, reminders, linked notes and, for a series, every occurrence with its own time and status. With occurrenceDate, the answer is that one occurrence of a series: its own start, end and status, and its place in the series (series.index of series.count). An appointment whose Contact the caller may not see is not found.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        bearer: Some((vec!["selfService"], RoleAction::Edit)),
        ..Tool::default()
    }
}

pub fn calendars_bookings_list() -> Tool {
    Tool {
        name: "calendars.bookings.list",
        title: "List appointments",
        description: "Use this to find appointments, upcoming by default, by dates, Calendar, User, Contact or status, in start order. Returns each appointment's id, Calendar, Contact and start, for calendars.bookings.reschedule or calendars.bookings.cancel; pass cursor for the next page until it is null.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({}), json!({"filter": "all", "view": "week", "from": "2027-06-14", "to": "2027-06-20"})],
        mcp_core: true,
        bearer: Some((vec!["bookings.selfService"], RoleAction::Edit)),
        ..Tool::default()
    }
}

pub fn calendars_bookings_manage_get() -> Tool {
    Tool {
        name: "calendars.bookings.manage-get",
        title: "Read an appointment from its change-or-cancel link",
        description: "For the page an appointment's self-service link opens: the business it is with (the Sub-account's name, else the Brand's), its Calendar (id and name), its time in the appointment's zone, whether it is cancelled, and until when it may still be moved or cancelled there (null: until it starts). For a series, its occurrences still to come, each with its own time and cut-off, to pick one to move or cancel (with occurrenceDate); the time is the next one's. For a service menu visit, each of its services still on and its time, which move and cancel together, though this appointment itself was cancelled or attended (then its Calendar and time are the first service's still on); it may be changed there until the earliest service's cut-off. Where it meets, as it stands now: its address, or its video meeting's link once that is made.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::Visitor],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "01890a5d-ac96-7a7e-8000-000000000000", "token": "example-token"})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_metrics_backfill() -> Tool {
    Tool {
        name: "calendars.bookings.metrics.backfill",
        title: "Count existing series by their occurrences in Reporting",
        description: "For the platform's start-up job only: for up to 25 series here whose booking Metrics still hold one fact for the whole series, raises the events that write a fact for each occurrence and withdraw the old one, as the series' next save would. `more` says whether further series wait.",
        tables: vec!["bookings", "records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It only tells Reporting what is there; no booking changes."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It only tells Reporting what is there; a copy counts its own bookings as it makes them.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_payment_follow() -> Tool {
    Tool {
        name: "calendars.bookings.payment.follow",
        title: "Show a refund on the appointment it paid for",
        description: "The platform's own job: when a payment that paid for an appointment is refunded in Payments, the appointment shows what is refunded, and reads refunded once all it paid is (a service menu visit's appointments alike); a partial refund leaves it paid. A refund of a payment no appointment holds changes nothing.",
        tables: vec!["bookings", "records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A payment shown follows Payments; a refund there is not undone here."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It charges a payment, which is never copied.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "payments.refund.made", "recordKind": "refund", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["payments.refund.made"],
        platform_calls: vec!["payments.payments.get"],
        ..Tool::default()
    }
}

pub fn calendars_bookings_payment_found() -> Tool {
    Tool {
        name: "calendars.bookings.payment.found",
        title: "Apply an appointment's payment the platform found",
        description: "For the platform's look at pending payments only (payments.charges.look): an appointment's checkout payment whose provider never sent word of it, read from the provider since, applied as the provider's event would apply it: paid, the appointment is booked (or cancelled and refunded in full when its time was taken meanwhile); failed, its hold runs out.",
        tables: vec!["records", "bookings"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "calendars", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"bookingId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "checkoutId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "paymentId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "status": "paid", "amount": {"amountMicros": 60000000, "currency": "GBP"}})],
        not_shown_once: vec!["selfService"],
        settles: true,
        ..Tool::default()
    }
}

pub fn calendars_bookings_payment_found_takes() -> Tool {
    Tool {
        name: "calendars.bookings.payment.found-takes",
        title: "Name what reporting a found appointment payment locks",
        description: "For the platform's looks at pending payments and refunds only (payments.charges.look, payments.refunds.look): the Records calendars.bookings.payment.found locks for an appointment, as ids, as calendars.bookings.payment.takes names them for Payments' other paying calls.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"bookingId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        settles: true,
        nested_in: Some(vec!["payments.charges.look", "payments.refunds.look"]),
        ..Tool::default()
    }
}

pub fn calendars_bookings_payment_report() -> Tool {
    Tool {
        name: "calendars.bookings.payment.report",
        title: "Apply an appointment's payment",
        description: "Payments reports a paid, failed or refunded checkout for an appointment, inside its own paying calls only: as the payer on the hosted page, the provider's signed event, or staff marking an order paid or unpaid by hand. A paid appointment is booked (or, if its hold ran out and the time was taken meanwhile, cancelled, and the answer asks Payments to refund the payment in full); a failed payment lets the hold run out; a refund shows on the booking.",
        tables: vec!["records", "bookings"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "calendars", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor, PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"bookingId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "checkoutId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "paymentId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "status": "paid", "amount": {"amountMicros": 60000000, "currency": "GBP"}})],
        not_shown_once: vec!["selfService"],
        nested_in: Some(vec!["payments.checkouts.complete", "payments.checkout-pages.checked", "payments.events.receive", "payments.orders.mark-paid", "payments.orders.mark-unpaid"]),
        ..Tool::default()
    }
}

pub fn calendars_bookings_payment_takes() -> Tool {
    Tool {
        name: "calendars.bookings.payment.takes",
        title: "Name what an appointment's payment report locks",
        description: "For Payments only, inside its own paying calls: the Records calendars.bookings.payment.report locks for an appointment, as ids: the appointment and every other appointment of its service menu visit, and their Contact. The paying call takes them before any Payments row. An id that names no appointment names nothing.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor, PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"bookingId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        nested_in: Some(vec!["payments.checkouts.complete", "payments.checkout-pages.checked", "payments.events.receive", "payments.orders.mark-paid", "payments.orders.mark-unpaid"]),
        ..Tool::default()
    }
}

pub fn calendars_bookings_preview() -> Tool {
    Tool {
        name: "calendars.bookings.preview",
        title: "Preview a repeating appointment",
        description: "Use this to see the dates a repeating appointment would take before booking it with calendars.bookings.create (the same calendarId, start, durationMinutes, userId, recurrence and exceptDates): each occurrence's start and end, and whether its time is taken. Nothing is booked; a date that clashes goes in exceptDates to book the rest.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "start": "2027-06-15T13:00:00Z", "recurrence": {"rule": "FREQ=WEEKLY", "timeZone": "UTC", "startsOn": "2027-06-15", "count": 6}})],
        ..Tool::default()
    }
}

pub fn calendars_bookings_purge_meetings() -> Tool {
    Tool {
        name: "calendars.bookings.purge.meetings",
        title: "End the video meetings of appointments purged from the trash",
        description: "The platform's own job on each purge of the trash: an appointment that went to the trash with its Contact keeps its video meeting while it may come back; once it is purged for good, its meeting is ended at the provider, as a cancel ends it. It reads which appointments are gone from the database, never from the event; a meeting the provider could not end now is tried again at the next purge. Each run that ended or let go of a meeting says so in one event, calendars.bookings.purge.meetings-ended, naming the appointments.",
        tables: vec!["bookings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A purged booking never comes back, and an ended meeting cannot be opened again."),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "records.trash.purged", "recordKind": null, "recordId": null})],
        on_events: vec!["records.trash.purged"],
        ..Tool::default()
    }
}

pub fn calendars_bookings_reschedule() -> Tool {
    Tool {
        name: "calendars.bookings.reschedule",
        title: "Move an appointment",
        description: "Use this to move an appointment (id from calendars.bookings.list) to a new start calendars.slots.list shows free; if that time is taken, the appointment keeps its time. For a series, occurrenceDate names the occurrence and scope how far the move reaches: 'this' occurrence alone (the default), 'following' (it and every later one keep their days apart and move by as much, at the new time of day), or 'all' (every occurrence that has not started); seriesStartsAt moves every occurrence that has not started to a new time of day. A local time is read in timeZone; moved by anyone but the Contact, an appointment the Contact booked themselves keeps the zone they chose, which their messages use. A Contact's own move is refused when any occurrence it would move is within the Calendar's cut-off. If any moved occurrence's time is taken, nothing moves and the dates are named. A service menu visit moves as one: each of its services still on by as much as the named appointment (or, when that one is no longer on, the first still on), back to back as booked; if one cannot move, none does and the service is named. Undo puts back what it moved, to where it was, checked as a staff move: a time taken since refuses the undo, naming it.",
        tables: vec!["records", "bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor, PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "start": "2027-06-16T10:00:00Z"})],
        includes: vec!["live-ai-agents.verify.use"],
        mcp_core: true,
        not_shown_once: vec!["selfService"],
        attempt_limits: VISITOR_SENDS.to_vec(),
        ..Tool::default()
    }
}

pub fn calendars_bookings_trash_follow() -> Tool {
    Tool {
        name: "calendars.bookings.trash.follow",
        title: "Follow a Contact's appointments into or out of the trash",
        description: "The platform's own job, once a Contact's appointments went to the trash with it or came back with it (or an undo put either back): has their copies in outside calendars taken out or written back; puts the reminders and rest charge of those back on their timers and sends a confirmation that waited in the trash, once; reads clashes again, keeping a Needs attention item naming each appointment brought back whose time was taken here since (a warning: nothing is moved or cancelled) and having other Sub-accounts read theirs. Nobody is told. Once a clash it names is over, reads that item again.",
        tables: vec!["bookings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It only brings what follows from the trash in line with the bookings as they stand; there is nothing to take back."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "calendars.contact.trash-moved", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["calendars.contact.trash-moved", "calendars.bookings.clashes-restored.recheck-due"],
        ..Tool::default()
    }
}

pub fn calendars_bookings_update() -> Tool {
    Tool {
        name: "calendars.bookings.update",
        title: "Change an appointment's status or answers",
        description: "Sets an appointment's status (booked, confirmed, showed, no-show or one of the Sub-account's own), its title, its form answers or the Opportunity it is for (null for none). Setting a cancelled appointment's status books it again, when its time is still free. For a series, occurrenceDate sets the status of one occurrence (showed and no-show only this way, once it has started) and scope widens it to that occurrence and every later one or to the whole series, which take booked or confirmed; the title, answers and Opportunity are the whole series'. To cancel, use calendars.bookings.cancel.",
        tables: vec!["records", "bookings", "record_links"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "status": "showed"})],
        not_shown_once: vec!["selfService"],
        ..Tool::default()
    }
}

pub fn calendars_clashes_list() -> Tool {
    Tool {
        name: "calendars.clashes.list",
        title: "List clashes",
        description: "The caller's own clashes a sync found between an appointment and an outside event, each with its fixes. Nothing is changed for them until they act.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({}), json!({"status": "open"})],
        ..Tool::default()
    }
}

pub fn calendars_clashes_resolve() -> Tool {
    Tool {
        name: "calendars.clashes.resolve",
        title: "Resolve a clash",
        description: "Acts on one of the caller's clashes: moves the appointment to a free time, cancels it, or keeps both. When the new time is taken, the clash stays open.",
        tables: vec!["calendar_objects", "bookings", "records"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "fix": "keep-both"})],
        ..Tool::default()
    }
}

pub fn calendars_confirmations_send() -> Tool {
    Tool {
        name: "calendars.confirmations.send",
        title: "Send an appointment's confirmations",
        description: "The platform's own job: once an appointment is made (or a held one is paid), sends each confirmation its Calendar sets to the Contact, as the Sub-account, through conversations.send and its checks (consent for appointment messages, the Wallet), with the appointment's fields filled in, its times in the zone the Contact chose when they booked it themselves, else the Contact's own zone, else the Calendar's; emails the appointment's guests the time too, in the Calendar's zone, with no link to change it, and each address on the Calendar's notify list in its User's own zone, else the Calendar's; each time it is moved, tells the Contact it moved and its new time, and once it is cancelled, that it is cancelled, on each of those Channels; once an undo of its cancel books it again, sends its confirmations again.",
        tables: vec!["messages", "message_dispatches"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A confirmation sent cannot be taken back."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It sends messages, which are never copied.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "calendars.booking.created", "recordKind": "booking", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["calendars.booking.created", "calendars.booking.payment-paid", "calendars.booking.cancelled", "calendars.booking.rescheduled", "calendars.booking.status-changed", "calendars.booking.confirm-again"],
        platform_calls: vec!["conversations.send", "contacts.get", "email.send"],
        ..Tool::default()
    }
}

pub fn calendars_connections_approval() -> Tool {
    Tool {
        name: "calendars.connections.approval",
        title: "An outside calendar's approval screen",
        description: "The address of an outside calendar or video provider's approval screen for the caller's own account, and the state it carries (made for this Sub-account, provider and User, working an hour). The screen sends the person back to our page, which hands the code and state to the page that asked; calendars.connections.connect then connects with both.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"provider": "fake-calendar", "kind": "calendar"})],
        ..Tool::default()
    }
}

pub fn calendars_connections_connect() -> Tool {
    Tool {
        name: "calendars.connections.connect",
        title: "Connect an outside calendar or video account",
        description: "Connects the caller's own outside calendar (its busy events block their time, and appointments are pushed to it) or video account (each appointment gets its own meeting link), with the code the provider's approval screen gave and the state calendars.connections.approval made (for this Sub-account, provider and User, and unexpired; any other is refused). A Google service can also use googleMailboxId for the caller's own connected Gmail mailbox with the required permissions. Nobody connects another User's account.",
        tables: vec!["calendar_objects", "bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"provider": "fake-calendar", "kind": "calendar", "code": "code-1", "state": "the-state-calendars.connections.approval-answered"})],
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        ..Tool::default()
    }
}

pub fn calendars_connections_disconnect() -> Tool {
    Tool {
        name: "calendars.connections.disconnect",
        title: "Disconnect an outside calendar",
        description: "Disconnects an outside calendar or video account: its events stop blocking time and appointments are no longer pushed to it.",
        tables: vec!["calendar_objects", "bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_connections_list() -> Tool {
    Tool {
        name: "calendars.connections.list",
        title: "List my outside calendar connections",
        description: "The caller's own outside calendar and video connections, each with its status: a broken one lost its access at the provider and needs signing in again; and the providers this server has, each with whether its approval screen can start a connection (calendars.connections.approval).",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_connections_update() -> Tool {
    Tool {
        name: "calendars.connections.update",
        title: "Change an outside calendar connection",
        description: "Picks which outside calendars block the User's time and the one that receives appointments.",
        tables: vec!["calendar_objects", "bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "calendars": []})],
        ..Tool::default()
    }
}

pub fn calendars_create() -> Tool {
    Tool {
        name: "calendars.create",
        title: "Set up a Calendar",
        description: "Sets up a Calendar in a named time zone: who is booked (one User, round robin, everyone, Resources or a mix), seats, duration, slot interval, hours, buffers, notice, booking window, payment, location and form fields. A preset (class, round robin, rental, table booking) only fills in options; every option can change later. Its booking page gets a readable link from its name (customSlug: \"Signature Facial\" is /book/signature-facial; a name another Calendar of the Brand has gets the free variant, signature-facial-2), which calendars.update's customSlug changes; the page's own link (link) keeps working beside it. Past the Account's Plan's Calendar limit (Free: 1 in a Sub-account) it is refused, naming the limit and the Plan that allows more.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"name": "Intro call", "timeZone": "Europe/London", "durationMinutes": 30})],
        includes: vec!["billing.limits.check"],
        ..Tool::default()
    }
}

pub fn calendars_delete() -> Tool {
    Tool {
        name: "calendars.delete",
        title: "Delete a Calendar",
        description: "Moves a Calendar to the trash, where it stays restorable for 30 days; its booking page then says it is not available. Its appointments stay as they are.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_duplicate() -> Tool {
    Tool {
        name: "calendars.duplicate",
        title: "Copy a Calendar",
        description: "A new Calendar with the same options under a new id and link, and no appointments; its readable link comes from its own name, as calendars.create gives one, never the copied Calendar's. Past the Account's Plan's Calendar limit it is refused, as calendars.create is.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        includes: vec!["billing.limits.check"],
        ..Tool::default()
    }
}

pub fn calendars_follow_ups_send() -> Tool {
    Tool {
        name: "calendars.follow-ups.send",
        title: "Send an appointment's follow-up",
        description: "The platform's own job: some minutes after staff mark an appointment showed (its Calendar's followUp), sends each follow-up message to the Contact, as the Sub-account, through conversations.send and its checks, once per appointment; nothing goes for an appointment that is no longer marked showed (moved back, cancelled, a no-show).",
        tables: vec!["messages", "message_dispatches"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It sends messages, which are never copied.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "calendars.follow-up.due", "recordKind": "booking", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["calendars.follow-up.due"],
        platform_calls: vec!["conversations.send", "contacts.get"],
        ..Tool::default()
    }
}

pub fn calendars_get() -> Tool {
    Tool {
        name: "calendars.get",
        title: "Read a Calendar",
        description: "A Calendar and all its options, with its booking page's whole address on the Brand's app host (url, which never changes), its readable link's (customLink, the one to give people; null when it has none) and its embed code. A Calendar in the trash or in another Sub-account is not found.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_groups_create() -> Tool {
    Tool {
        name: "calendars.groups.create",
        title: "Group Calendars",
        description: "Puts Calendars on one page, where a booker picks one.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"name": "Sales", "calendarIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"]})],
        ..Tool::default()
    }
}

pub fn calendars_groups_list() -> Tool {
    Tool {
        name: "calendars.groups.list",
        title: "List Calendar groups",
        description: "The Sub-account's Calendar groups: each with its name, its page address, its Calendars and whether its page is on.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_groups_update() -> Tool {
    Tool {
        name: "calendars.groups.update",
        title: "Change a Calendar group",
        description: "Renames a group, changes its Calendars, or switches its page off and on. The Calendars themselves keep taking appointments on their own pages.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "active": false})],
        ..Tool::default()
    }
}

pub fn calendars_history_add() -> Tool {
    Tool {
        name: "calendars.history.add",
        title: "Import a past appointment",
        description: "For an Import: an appointment a Contact had before, as history, on one of the Sub-account's Calendars, marked imported. No availability is checked and no confirmation, reminder, Notification or payment follows. A row imported again (the same externalId) adds nothing, unless the import that brought it in was removed.",
        tables: vec!["bookings", "records"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Create },
        principals: vec![PrincipalKind::Import],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's booking, not setup.") },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "startsAt": "2026-01-15T10:00:00Z", "externalId": "appt-1001"})],
        not_shown_once: vec!["selfService"],
        history: true,
        ..Tool::default()
    }
}

pub fn calendars_history_remove() -> Tool {
    Tool {
        name: "calendars.history.remove",
        title: "Remove imported appointments",
        description: "For removing an Import: cancels the imported appointments named, sending no cancellation notice and raising no event. An appointment that was not imported is not found.",
        tables: vec!["bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Contact's booking, not setup.") },
        examples: vec![json!({"ids": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"]})],
        nested_in: Some(vec!["imports.remove"]),
        ..Tool::default()
    }
}

pub fn calendars_links_create() -> Tool {
    Tool {
        name: "calendars.links.create",
        title: "Create a one-time booking link",
        description: "A booking link that works once, optionally for one Contact (who is then booked whatever details the visitor types) and until a time.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        not_shown_once: vec!["token"],
        ..Tool::default()
    }
}

pub fn calendars_list() -> Tool {
    Tool {
        name: "calendars.list",
        title: "List Calendars",
        description: "Use this to see the Sub-account's Calendars, with each one's options and the id calendars.slots.list and calendars.bookings.create take. trash: true lists deleted ones instead.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({}), json!({"trash": true})],
        mcp_core: true,
        ..Tool::default()
    }
}

pub fn calendars_menus_get() -> Tool {
    Tool {
        name: "calendars.menus.get",
        title: "Read the service menu",
        description: "The Sub-account's service menu: its categories, services, prices and add-ons, and its page address. Null until one is set.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_menus_update() -> Tool {
    Tool {
        name: "calendars.menus.update",
        title: "Change the service menu",
        description: "The Sub-account's service menu: categories of Calendars offered as services, each with its price and add-ons (with extra minutes). A visitor books several services back to back in one visit and pays once.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"categories": [{"name": "Hair", "services": []}]})],
        ..Tool::default()
    }
}

pub fn calendars_money_held_get() -> Tool {
    Tool {
        name: "calendars.money-held.get",
        title: "Check Calendars for amounts",
        description: "Whether any of this Sub-account's Calendars, service menus or Resources holds an amount in its currency (a price, deposit, rental rate or add-on), those in the trash too. Its currency can change only while none does (clients.update asks this as part of itself).",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_notices_due() -> Tool {
    Tool {
        name: "calendars.notices.due",
        title: "Say whether an appointment's notice is still true",
        description: "Whether a booking's confirmation, move or cancel notice to its Contact, waiting to go or stopped and sent again, still tells the truth as it leaves: not once the appointment was cancelled, moved again or booked again since (a notice of several dates of a series, once none of them is still cancelled; of a whole series, once it is booked again), went to the trash with its Contact, or its time (the last it names) has passed.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        exposure: Exposure::Unlisted { reason: STILL_DUE_UNLISTED },
        examples: vec![json!({"bookingId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "kind": "moved", "start": "2026-01-06T10:00:00Z"})],
        ..Tool::default()
    }
}

pub fn calendars_notifications_update() -> Tool {
    Tool {
        name: "calendars.notifications.update",
        title: "Set a Calendar's confirmations",
        description: "Sets what goes to a Contact at once when they book (confirmations), when an appointment is cancelled (cancellations) or moved (reschedules), and some minutes after it is marked showed (followUp), per Channel, with the booking merge fields; and whether staff get a Notification for each appointment. Cancellations and reschedules left null say it in our own words on each confirmation Channel; a field left out keeps what is set. They are informational messages: a marketing opt-out does not stop them.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "confirmations": [{"channel": "email", "subject": "Booked", "body": "See you on {{booking.start}}"}]})],
        ..Tool::default()
    }
}

pub fn calendars_pages_get() -> Tool {
    Tool {
        name: "calendars.pages.get",
        title: "Open a booking page",
        description: "What a visitor sees at a page's address: a Calendar's booking page, a group of Calendars, a one-time link or the service menu, with the Calendars to pick from, the form and the Brand. A page that takes no appointments (a Calendar deleted or switched off, a group switched off, a link used or expired) says why.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"link": "/book/c-abcdefgh12345678"})],
        ..Tool::default()
    }
}

pub fn calendars_pages_resolve() -> Tool {
    Tool {
        name: "calendars.pages.resolve",
        title: "Open a custom booking link",
        description: "What a Calendar's custom booking link on the Brand's app host opens (/book/intro-call): the page's own address, for calendars.pages.get, and the link's current name, which differs when the Calendar's link was renamed since. Not found for a name that opens no live, published Calendar of this Brand.",
        scope: ToolScope::Account,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::Visitor],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"slug": "intro-call"})],
        ..Tool::default()
    }
}

pub fn calendars_pages_update() -> Tool {
    Tool {
        name: "calendars.pages.update",
        title: "Change a booking page",
        description: "Changes a Calendar's booking page: its form fields and consent checkbox wording, whether bookers see times only in the Calendar's zone, whether they may add guests, where a visitor goes once booked (redirectUrl; null for the page's own confirmation), and whether it is published. Gives its address, its whole address on the Brand's app host and the embed code for a website.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "published": true})],
        ..Tool::default()
    }
}

pub fn calendars_reminders_due() -> Tool {
    Tool {
        name: "calendars.reminders.due",
        title: "Say whether a reminder is still due",
        description: "Whether a booking's reminder for the occurrence starting at `start` (a series' named by its originalDate too), sent and waiting to go (or stopped and sent again), is still due as it leaves: not when the booking was cancelled or moved, that occurrence was cancelled or moved, or it was marked showed or no-show, meanwhile, nor once it has started.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        exposure: Exposure::Unlisted { reason: STILL_DUE_UNLISTED },
        examples: vec![json!({"bookingId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "start": "2026-01-06T10:00:00Z"})],
        ..Tool::default()
    }
}

pub fn calendars_reminders_send() -> Tool {
    Tool {
        name: "calendars.reminders.send",
        title: "Send an appointment's due reminders",
        description: "The platform's own job: when an appointment's reminder comes due, reads the appointment and its Contact again and sends each queued reminder whose time has come, as the Sub-account, through conversations.send and its checks (consent for appointment messages, the Wallet), once per reminder. The send window is checked again in the Contact's zone: a reminder that may not go yet moves to the window's next opening, or drops when that is after the start. One whose time passed while the Sub-account was in the trash or paused is dropped with why, never sent late.",
        tables: vec!["bookings", "messages", "message_dispatches"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A reminder sent cannot be taken back."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It sends messages, which are never copied.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "calendars.reminder.due", "recordKind": "booking", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["calendars.reminder.due"],
        platform_calls: vec!["conversations.send", "contacts.get", "whatsapp-templates.list"],
        ..Tool::default()
    }
}

pub fn calendars_reminders_set() -> Tool {
    Tool {
        name: "calendars.reminders.set",
        title: "Set a Calendar's reminders",
        description: "Sets the reminders each new appointment gets, each some minutes before the start on a Channel, and an optional send window in the recipient's local time: a reminder due outside it runs when it opens, and is dropped if that is after the start.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "reminders": [{"minutesBefore": 1440, "channel": "sms", "body": "See you {{booking.start}}"}], "window": null})],
        ..Tool::default()
    }
}

pub fn calendars_resources_create() -> Tool {
    Tool {
        name: "calendars.resources.create",
        title: "Add a Resource",
        description: "Adds a Resource (a room, chair, table or vehicle) with its opening hours in a named time zone, so Calendars can book it.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"name": "Room 1", "timeZone": "America/Chicago", "hours": {"timeZone": "America/Chicago", "weekly": [{"day": "mon", "windows": [{"opens": "09:00", "closes": "18:00"}]}], "exceptions": []}})],
        ..Tool::default()
    }
}

pub fn calendars_resources_delete() -> Tool {
    Tool {
        name: "calendars.resources.delete",
        title: "Delete a Resource",
        description: "Deletes a Resource. Its appointments stay as they are; nothing new books it.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_resources_get() -> Tool {
    Tool {
        name: "calendars.resources.get",
        title: "Read a Resource",
        description: "One Resource with its hours. A Resource deleted or in another Sub-account is not found, exactly as one that never existed.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_resources_list() -> Tool {
    Tool {
        name: "calendars.resources.list",
        title: "List Resources",
        description: "The Sub-account's Resources with their hours.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_resources_update() -> Tool {
    Tool {
        name: "calendars.resources.update",
        title: "Change a Resource",
        description: "Renames a Resource or changes its time zone or opening hours.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "name": "Studio"})],
        ..Tool::default()
    }
}

pub fn calendars_rest_charge() -> Tool {
    Tool {
        name: "calendars.rest.charge",
        title: "Charge an appointment's rest",
        description: "The platform's own job: when a deposit's rest comes due, charges what the appointment still owes to the Contact's saved card, as the Sub-account. Declined, the appointment stays booked with the rest unpaid, the Contact is emailed a link to pay it, and Needs attention shows the failed payment.",
        tables: vec!["bookings", "records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A payment taken is refunded through Payments, not undone."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It charges a payment, which is never copied.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "calendars.booking.rest-due", "recordKind": "booking", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["calendars.booking.rest-due"],
        platform_calls: vec!["payments.cards.charge", "payments.invoices.create", "payments.invoices.send"],
        ..Tool::default()
    }
}

pub fn calendars_rest_settle() -> Tool {
    Tool {
        name: "calendars.rest.settle",
        title: "Settle an appointment's rest from its invoice",
        description: "The platform's own job: when the invoice a Contact was sent for an appointment's rest is paid, the appointment shows the rest paid.",
        tables: vec!["bookings", "records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A payment shown follows Payments; a refund there shows here."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It charges a payment, which is never copied.") },
        examples: vec![json!({"eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "payments.invoice.paid", "recordKind": "invoice", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"})],
        on_events: vec!["payments.invoice.paid"],
        platform_calls: vec!["payments.invoices.list"],
        ..Tool::default()
    }
}

pub fn calendars_restore() -> Tool {
    Tool {
        name: "calendars.restore",
        title: "Restore a Calendar",
        description: "Brings a Calendar back from the trash with the same link and options. Past the Account's Plan's Calendar limit it is refused, as calendars.create is.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        includes: vec!["billing.limits.check"],
        ..Tool::default()
    }
}

pub fn calendars_schedules_list() -> Tool {
    Tool {
        name: "calendars.schedules.list",
        title: "Read weekly hours",
        description: "The weekly hours Users have set in the Sub-account, each in its named time zone; a User without any works Monday to Friday, 09:00 to 17:00 in each Calendar's zone.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_schedules_set() -> Tool {
    Tool {
        name: "calendars.schedules.set",
        title: "Set weekly hours",
        description: "Sets a User's weekly working hours in a named time zone, shared by every Calendar they are on (a User sets their own; manage settings in Calendars sets anyone's), or a Resource's opening hours.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"hours": {"timeZone": "Europe/London", "weekly": [{"day": "mon", "windows": [{"opens": "09:00", "closes": "17:00"}]}], "exceptions": []}})],
        needs: vec![ToolNeed { action: RoleAction::ManageSettings, module: None, for_: "setting a Resource's hours", when: None }],
        ..Tool::default()
    }
}

pub fn calendars_slots_list() -> Tool {
    Tool {
        name: "calendars.slots.list",
        title: "List open slots",
        description: "Use this to find open times on a Calendar (id from calendars.list) between two dates, before booking with calendars.bookings.create. Returns each slot's start in the booker's time zone, the seats left and who would be booked.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Visitor, PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({"calendarId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "from": "2027-06-15", "to": "2027-06-15"})],
        mcp_core: true,
        ..Tool::default()
    }
}

pub fn calendars_statuses_create() -> Tool {
    Tool {
        name: "calendars.statuses.create",
        title: "Add an appointment status",
        description: "Adds an appointment status of the Sub-account's own, such as 'Arrived late', that staff can set on any appointment and filter by.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"name": "Arrived late", "color": "orange"})],
        ..Tool::default()
    }
}

pub fn calendars_statuses_delete() -> Tool {
    Tool {
        name: "calendars.statuses.delete",
        title: "Remove an appointment status",
        description: "Removes a status of the Sub-account's own; appointments that have it keep it, and it is no longer offered. Built-in statuses stay.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        ..Tool::default()
    }
}

pub fn calendars_statuses_list() -> Tool {
    Tool {
        name: "calendars.statuses.list",
        title: "List appointment statuses",
        description: "The statuses an appointment can have: the built-in ones, then the Sub-account's own.",
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "calendars", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") },
        examples: vec![json!({})],
        ..Tool::default()
    }
}

pub fn calendars_update() -> Tool {
    Tool {
        name: "calendars.update",
        title: "Change a Calendar's options",
        description: "Changes any of a Calendar's options: who is booked and the round robin pool, seats, times, payment and its Payment account, rental prices, meeting location and its custom booking link. The Calendar keeps its id, link and appointments; appointments already made keep their User. Picking another Payment account needs manage settings in Payments, and an internal agent waits for a person.",
        tables: vec!["calendar_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "calendars", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "durationMinutes": 45})],
        ..Tool::default()
    }
}
