// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{ID, TAG};
use madops_base::shared::recurrence::LAST_DAY_WORDS;
use madops_base::shared::wall_clock::known_time_zone;
use madops_base::z::{self, Schema};

pub const PRIORITIES: [&str; 4] = ["low", "normal", "high", "urgent"];

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub fn recurrence(time_zone: Schema) -> Schema {
    z::object([
        (
            "rule",
            z::string().regex("^FREQ=(DAILY|WEEKLY|MONTHLY|YEARLY)(;[A-Z]+=[^;]+)*$", None).describe(LAST_DAY_WORDS),
        ),
        ("timeZone", time_zone),
        ("startsOn", local_date()),
        (
            "startsAt",
            z::string()
                .regex("^([01]\\d|2[0-3]):[0-5]\\d$", None)
                .optional(),
        ),
    ])
}

pub fn priority() -> Schema {
    z::enumeration(&PRIORITIES)
}

pub fn task_status() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("done", z::boolean()),
        ("position", z::number().int()),
    ])
}

pub fn reminder() -> Schema {
    z::object([("minutesBefore", z::number().int().positive())])
}

pub fn task() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("title", z::string().optional()),
        ("description", z::string().optional()),
        ("assigneeIds", z::array(ID.clone()).optional()),
        ("dueAt", instant().nullable().optional()),
        ("priority", priority().optional()),
        ("statusId", ID.clone().optional()),
        ("done", z::boolean().optional()),
        ("completedAt", instant().nullable().optional()),
        ("completedBy", ID.clone().nullable().optional()),
        ("overdue", z::boolean().optional()),
        ("projectId", ID.clone().nullable().optional()),
        ("parentId", ID.clone().nullable().optional()),
        (
            "subtasks",
            z::object([
                ("total", z::number().int()),
                ("done", z::number().int().optional()),
            ])
            .optional(),
        ),
        ("waitsOn", z::array(ID.clone()).optional()),
        ("blocks", z::array(ID.clone()).optional()),
        ("recordIds", z::array(ID.clone()).optional()),
        (
            "about",
            z::array(z::object([
                ("id", ID.clone()),
                ("kind", z::string()),
                ("name", z::string()),
            ]))
            .optional()
            .describe("The linked Records you may see, by name, on tasks.get and tasks.list."),
        ),
        ("reminders", z::array(reminder()).optional()),
        ("seriesId", ID.clone().nullable().optional()),
        (
            "series",
            z::object([
                ("id", ID.clone()),
                ("recurrence", recurrence(known_time_zone())),
                ("endsOn", local_date().nullable()),
                ("active", z::boolean()),
                ("nextAt", instant().nullable()),
            ])
            .nullable()
            .optional()
            .describe("How it repeats, on tasks.get; null when it does not."),
        ),
        ("followerIds", z::array(ID.clone())),
        ("tags", z::array(TAG.clone())),
        ("fields", z::record(z::string(), z::unknown())),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn series() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("title", z::string()),
        ("description", z::string()),
        ("assigneeIds", z::array(ID.clone())),
        ("recordIds", z::array(ID.clone())),
        ("projectId", ID.clone().nullable()),
        ("recurrence", recurrence(known_time_zone())),
        ("endsOn", local_date().nullable()),
        ("active", z::boolean()),
        ("nextAt", instant().nullable()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn status_list() -> Schema {
    z::object([
        ("projectId", ID.clone().nullable()),
        ("statuses", z::array(task_status())),
    ])
}

pub fn project() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("name", z::string()),
        ("description", z::string()),
        ("ownerId", ID.clone().nullable()),
        ("memberIds", z::array(ID.clone())),
        ("startOn", local_date().nullable()),
        ("dueOn", local_date().nullable()),
        ("recordId", ID.clone().nullable()),
        ("private", z::boolean()),
        ("folderId", ID.clone().nullable()),
        (
            "progress",
            z::object([("total", z::number().int()), ("done", z::number().int())]),
        ),
        ("followerIds", z::array(ID.clone())),
        ("tags", z::array(TAG.clone())),
        ("fields", z::record(z::string(), z::unknown())),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

pub fn project_folder() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("parentId", ID.clone().nullable()),
    ])
}

pub fn template_task() -> Schema {
    z::object([
        ("title", z::string()),
        ("dueAfterDays", z::number().int().nullable()),
        ("role", z::string().nullable()),
        ("parent", z::number().int().nullable()),
        ("waitsOn", z::array(z::number().int())),
        ("status", z::string()),
    ])
}

pub fn template_definition() -> Schema {
    z::object([
        ("roles", z::array(z::string())),
        ("tasks", z::array(template_task())),
    ])
}

pub fn project_template() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("roles", z::array(z::string())),
        ("tasks", z::array(template_task())),
    ])
}
