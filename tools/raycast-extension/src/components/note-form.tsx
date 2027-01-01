// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Form, Icon, useNavigation } from "@raycast/api";
import { FormValidation, useForm } from "@raycast/utils";
import { addNote, recordUrl } from "../lib/madops.ts";
import { draftHere, placeOf, startIn, store, type Target } from "../workspace.ts";
import { ContactField, PreferencesAction, ProblemInForm, SubAccountField, useChange } from "./fields.tsx";

export interface About {
  kind: "Contact" | "Opportunity";
  id: string;
  label: string;
}

export interface NoteValues {
  subAccountId: string;
  contactId: string;
  body: string;
}

export function NoteForm({
  target,
  about,
  draft,
}: {
  target: Target;
  about?: About;
  draft?: Partial<NoteValues> | null;
}) {
  const { pop } = useNavigation();
  const { run, running, error } = useChange();
  const { handleSubmit, itemProps, values, setValue, setValidationError, reset } = useForm<NoteValues>({
    initialValues: { contactId: "", body: "", ...draftHere(target, draft), subAccountId: startIn(target, draft) },
    validation: {
      subAccountId: (id) => (placeOf(target, id) ? undefined : "Choose a Sub-account"),
      contactId: (id) => (id || about ? undefined : "Choose a Contact"),
      body: FormValidation.Required,
    },
    onSubmit: async (form) => {
      const place = placeOf(target, form.subAccountId);
      if (!place) return;
      const recordId = about?.id ?? form.contactId;
      await run({
        doing: `Adding Note in ${place.label}`,
        work: async () => {
          await addNote({ store, connection: target.connection, subAccountId: place.id }, recordId, form.body.trim());
          return {
            title: "Note Added",
            message: about ? `${about.label} in ${place.label}` : place.label,
            url: recordUrl(
              target.connection,
              place.id,
              about?.kind === "Opportunity" ? "opportunities" : "contacts",
              recordId,
            ),
          };
        },
        onField: (path, message) => {
          if (path === "body") setValidationError("body", message);
          if (path.startsWith("recordIds") && !about) setValidationError("contactId", message);
        },
        onDone: () => (about ? pop() : reset({ contactId: "", body: "", subAccountId: place.id })),
      });
    },
  });
  const place = placeOf(target, values.subAccountId);

  return (
    <Form
      isLoading={running}
      enableDrafts={!about}
      navigationTitle={about ? "Add Note" : undefined}
      actions={
        <ActionPanel>
          <Action.SubmitForm
            title={place ? `Add Note in ${place.label}` : "Add Note"}
            icon={Icon.NewDocument}
            onSubmit={handleSubmit}
          />
          <PreferencesAction />
        </ActionPanel>
      }
    >
      <ProblemInForm error={error} />
      <SubAccountField target={target} itemProps={itemProps.subAccountId} onPick={() => setValue("contactId", "")} />
      {about ? (
        <Form.Description title={about.kind} text={about.label} />
      ) : (
        <ContactField
          target={target}
          subAccountId={place?.id ?? ""}
          itemProps={itemProps.contactId}
          none="Choose a Contact"
        />
      )}
      <Form.TextArea title="Note" placeholder="What should the team know?" {...itemProps.body} />
    </Form>
  );
}
