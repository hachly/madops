// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Form, Icon, useNavigation } from "@raycast/api";
import { FormValidation, useForm, usePromise } from "@raycast/utils";
import { createTask, recordUrl, staff, type Priority } from "../lib/madops.ts";
import { draftHere, placeOf, startIn, store, type Target } from "../workspace.ts";
import { ContactField, PreferencesAction, ProblemInForm, SubAccountField, useChange } from "./fields.tsx";
import type { About } from "./note-form.tsx";

export interface TaskValues {
  subAccountId: string;
  title: string;
  contactId: string;
  dueAt: Date | null;
  priority: string;
  assigneeId: string;
  description: string;
}

const PRIORITIES: { value: Priority; title: string; icon: Icon }[] = [
  { value: "low", title: "Low", icon: Icon.ArrowDown },
  { value: "normal", title: "Normal", icon: Icon.Minus },
  { value: "high", title: "High", icon: Icon.ArrowUp },
  { value: "urgent", title: "Urgent", icon: Icon.ExclamationMark },
];

const empty = { title: "", contactId: "", dueAt: null, priority: "normal", assigneeId: "", description: "" };

function dueInstant(date: Date | null): string | undefined {
  if (!date) return undefined;
  const due = new Date(date);
  if (Form.DatePicker.isFullDay(date)) due.setHours(23, 59, 0, 0);
  return due.toISOString();
}

export function TaskForm({
  target,
  about,
  draft,
}: {
  target: Target;
  about?: About;
  draft?: Partial<TaskValues> | null;
}) {
  const { pop } = useNavigation();
  const { run, running, error } = useChange();
  const { handleSubmit, itemProps, values, setValue, setValidationError, reset, focus } = useForm<TaskValues>({
    initialValues: { ...empty, ...draftHere(target, draft), subAccountId: startIn(target, draft) },
    validation: {
      subAccountId: (id) => (placeOf(target, id) ? undefined : "Choose a Sub-account"),
      title: (title) => {
        if (!title?.trim()) return "Enter a title";
        return title.trim().length > 500 ? "Keep it under 500 characters" : undefined;
      },
      priority: FormValidation.Required,
    },
    onSubmit: async (form) => {
      const place = placeOf(target, form.subAccountId);
      if (!place) return;
      const recordId = about?.id ?? form.contactId;
      const title = form.title.trim();
      await run({
        doing: `Creating Task in ${place.label}`,
        work: async () => {
          const task = await createTask(
            { store, connection: target.connection, subAccountId: place.id },
            {
              title,
              description: form.description.trim() || undefined,
              dueAt: dueInstant(form.dueAt),
              priority: form.priority as Priority,
              recordIds: recordId ? [recordId] : [],
              assigneeIds: form.assigneeId ? [form.assigneeId] : [],
            },
          );
          return {
            title: "Task Created",
            message: `${title} in ${place.label}`,
            url: recordUrl(target.connection, place.id, "tasks", task.id),
          };
        },
        onField: (path, message) => {
          if (path === "title" || path === "description" || path === "dueAt") setValidationError(path, message);
          if (path.startsWith("recordIds") && !about) setValidationError("contactId", message);
          if (path.startsWith("assigneeIds")) setValidationError("assigneeId", message);
        },
        onDone: () => {
          if (about) return pop();
          reset({ ...empty, subAccountId: place.id });
          focus("title");
        },
      });
    },
  });
  const place = placeOf(target, values.subAccountId);
  const people = usePromise(
    (subAccountId: string) => staff({ connection: target.connection, subAccountId }),
    [place?.id ?? ""],
    { execute: place !== undefined, onError: () => undefined },
  );

  return (
    <Form
      isLoading={running}
      enableDrafts={!about}
      navigationTitle={about ? "Create Task" : undefined}
      actions={
        <ActionPanel>
          <Action.SubmitForm
            title={place ? `Create Task in ${place.label}` : "Create Task"}
            icon={Icon.CheckCircle}
            onSubmit={handleSubmit}
          />
          <PreferencesAction />
        </ActionPanel>
      }
    >
      <ProblemInForm error={error} />
      <SubAccountField
        target={target}
        itemProps={itemProps.subAccountId}
        onPick={() => {
          setValue("contactId", "");
          setValue("assigneeId", "");
        }}
      />
      <Form.TextField title="Title" placeholder="Call back about the quote" {...itemProps.title} />
      {about ? (
        <Form.Description title={about.kind} text={about.label} />
      ) : (
        <ContactField
          target={target}
          subAccountId={place?.id ?? ""}
          itemProps={itemProps.contactId}
          none="No Contact"
        />
      )}
      <Form.DatePicker title="Due" {...itemProps.dueAt} />
      <Form.Dropdown title="Priority" {...itemProps.priority}>
        {PRIORITIES.map((one) => (
          <Form.Dropdown.Item key={one.value} value={one.value} title={one.title} icon={one.icon} />
        ))}
      </Form.Dropdown>
      {people.data?.length ? (
        <Form.Dropdown
          title="Assignee"
          placeholder="Search by name or email"
          info="They get a notification."
          {...itemProps.assigneeId}
        >
          <Form.Dropdown.Item value="" title="No Assignee" icon={Icon.Person} />
          {people.data.map((user) => (
            <Form.Dropdown.Item
              key={user.id}
              value={user.id}
              title={user.name || user.email}
              keywords={[user.email]}
              icon={Icon.Person}
            />
          ))}
        </Form.Dropdown>
      ) : null}
      <Form.TextArea title="Description" placeholder="Anything that helps to do it" {...itemProps.description} />
    </Form>
  );
}
