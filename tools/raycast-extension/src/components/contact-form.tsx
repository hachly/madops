// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Form, Icon, useNavigation } from "@raycast/api";
import { useForm } from "@raycast/utils";
import { contactName, createContact, recordUrl, type NewContact } from "../lib/madops.ts";
import { placeOf, startIn, store, type Target } from "../workspace.ts";
import { PreferencesAction, ProblemInForm, SubAccountField, useChange } from "./fields.tsx";

export interface ContactValues {
  subAccountId: string;
  firstName: string;
  lastName: string;
  email: string;
  phone: string;
  companyName: string;
}

const given = (text: string): string | undefined => text.trim() || undefined;

export function ContactForm({
  target,
  start = {},
  draft,
  onCreated,
}: {
  target: Target;
  start?: NewContact;
  draft?: Partial<ContactValues> | null;
  onCreated?: () => void;
}) {
  const { pop } = useNavigation();
  const { run, running, error } = useChange();
  const root = draft !== undefined;
  const empty = { firstName: "", lastName: "", email: "", phone: "", companyName: "" };
  const { handleSubmit, itemProps, values, setValidationError, reset, focus } = useForm<ContactValues>({
    initialValues: { ...empty, ...start, ...draft, subAccountId: startIn(target, draft) },
    validation: {
      subAccountId: (id) => (placeOf(target, id) ? undefined : "Choose a Sub-account"),
      email: (email) => {
        if (!email?.trim()) return undefined;
        return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email.trim()) ? undefined : "This is not an email address";
      },
      phone: (phone): string | undefined => {
        if (!phone?.trim()) return values.email.trim() ? undefined : "Enter an email or a phone";
        const digits = phone.replace(/\D/g, "").length;
        return /^[+\d\s().-]+$/.test(phone.trim()) && digits >= 5 && digits <= 15
          ? undefined
          : "This is not a phone number";
      },
    },
    onSubmit: async (form) => {
      const place = placeOf(target, form.subAccountId);
      if (!place) return;
      await run({
        doing: `Creating Contact in ${place.label}`,
        work: async () => {
          const { result, contact, skipped } = await createContact(
            { store, connection: target.connection, subAccountId: place.id },
            {
              firstName: given(form.firstName),
              lastName: given(form.lastName),
              email: given(form.email),
              phone: given(form.phone),
              companyName: given(form.companyName),
            },
          );
          const url = recordUrl(target.connection, place.id, "contacts", contact.id);
          const name = contactName(contact);
          if (result === "created") return { title: "Contact Created", message: `${name} in ${place.label}`, url };
          const held = skipped.map((one) => one.field).join(" and ");
          return {
            title: "Already a Contact",
            message: held
              ? `${name} in ${place.label}. Another Contact has that ${held}.`
              : `${name} in ${place.label}. Only what was missing was added.`,
            url,
          };
        },
        onField: (path, message) => {
          if (path in empty) setValidationError(path as keyof ContactValues, message);
        },
        onDone: () => {
          onCreated?.();
          if (!root) return pop();
          reset({ ...empty, subAccountId: place.id });
          focus("firstName");
        },
      });
    },
  });
  const place = placeOf(target, values.subAccountId);

  return (
    <Form
      isLoading={running}
      enableDrafts={root}
      navigationTitle={root ? undefined : "Create Contact"}
      actions={
        <ActionPanel>
          <Action.SubmitForm
            title={place ? `Create Contact in ${place.label}` : "Create Contact"}
            icon={Icon.AddPerson}
            onSubmit={handleSubmit}
          />
          <PreferencesAction />
        </ActionPanel>
      }
    >
      <ProblemInForm error={error} />
      <SubAccountField target={target} itemProps={itemProps.subAccountId} />
      <Form.TextField title="First Name" placeholder="Ada" {...itemProps.firstName} />
      <Form.TextField title="Last Name" placeholder="Lovelace" {...itemProps.lastName} />
      <Form.TextField
        title="Email"
        placeholder="ada@example.com"
        {...itemProps.email}
        onChange={(email) => {
          itemProps.email.onChange?.(email);
          if (email.trim() && !values.phone.trim()) setValidationError("phone", undefined);
        }}
      />
      <Form.TextField
        title="Phone"
        placeholder="+1 202 555 0143"
        info="Start with + and the country code for a number from another country."
        {...itemProps.phone}
      />
      <Form.TextField title="Company" placeholder="Analytical Engines" {...itemProps.companyName} />
    </Form>
  );
}
