// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Icon } from "@raycast/api";
import { recordUrl } from "../lib/madops.ts";
import { shortcuts } from "../shortcuts.ts";
import type { Target } from "../workspace.ts";
import { NoteForm, type About } from "./note-form.tsx";
import { TaskForm } from "./task-form.tsx";

export function RecordActions({
  target,
  about,
  email,
  phone,
  children,
}: {
  target: Target;
  about: About;
  email?: string | null;
  phone?: string | null;
  children?: React.ReactNode;
}) {
  const place = target.chosen;
  if (!place) return null;
  const path = about.kind === "Contact" ? "contacts" : "opportunities";
  const url = recordUrl(target.connection, place.id, path, about.id);
  const here: Target = { ...target, places: [place] };
  return (
    <ActionPanel>
      <ActionPanel.Section title={`${about.label} in ${place.label}`}>
        <Action.OpenInBrowser title="Open in madOps" url={url} />
        <Action.Push
          title="Add Note"
          icon={Icon.NewDocument}
          shortcut={shortcuts.addNote}
          target={<NoteForm target={here} about={about} />}
        />
        <Action.Push
          title="Create Task"
          icon={Icon.CheckCircle}
          shortcut={shortcuts.createTask}
          target={<TaskForm target={here} about={about} />}
        />
      </ActionPanel.Section>
      <ActionPanel.Section>
        {email ? <Action.CopyToClipboard title="Copy Email" content={email} shortcut={shortcuts.copyEmail} /> : null}
        {phone ? <Action.CopyToClipboard title="Copy Phone" content={phone} shortcut={shortcuts.copyPhone} /> : null}
        <Action.CopyToClipboard title="Copy Link" icon={Icon.Link} content={url} shortcut={shortcuts.copyLink} />
      </ActionPanel.Section>
      <ActionPanel.Section>{children}</ActionPanel.Section>
    </ActionPanel>
  );
}
