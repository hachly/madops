// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, Form, Icon, open, openExtensionPreferences, showToast, Toast } from "@raycast/api";
import { usePromise } from "@raycast/utils";
import { useRef, useState } from "react";
import type { MadopsError } from "../lib/api.ts";
import { contactLabel, contactsByIds, findContacts, type Contact } from "../lib/madops.ts";
import { asMadopsError, type Target } from "../workspace.ts";

type DropdownItemProps = Partial<Form.ItemProps<string>> & { id: string };

export function SubAccountField({
  target,
  itemProps,
  onPick,
}: {
  target: Target;
  itemProps: DropdownItemProps;
  onPick?: () => void;
}) {
  if (target.places.length === 1) return <Form.Description title="Sub-account" text={target.places[0].label} />;
  return (
    <Form.Dropdown
      title="Sub-account"
      placeholder="Search Sub-accounts"
      info="What you enter is saved in this Sub-account only."
      {...itemProps}
      onChange={(id) => {
        if (id === itemProps.value) return;
        itemProps.onChange?.(id);
        target.choose(id);
        onPick?.();
      }}
    >
      {itemProps.value ? null : <Form.Dropdown.Item value="" title="Choose a Sub-account" icon={Icon.Building} />}
      {target.places.map((place) => (
        <Form.Dropdown.Item key={place.id} value={place.id} title={place.label} icon={Icon.Building} />
      ))}
    </Form.Dropdown>
  );
}

export function ContactField({
  target,
  subAccountId,
  itemProps,
  none,
}: {
  target: Target;
  subAccountId: string;
  itemProps: DropdownItemProps;
  none: string;
}) {
  const [text, setText] = useState("");
  const abortable = useRef<AbortController>(null);
  const found = usePromise(
    (id: string, q: string) =>
      findContacts({ connection: target.connection, subAccountId: id, signal: abortable.current?.signal }, q),
    [subAccountId, text],
    { abortable, execute: subAccountId !== "", onError: () => undefined },
  );
  const [picked, setPicked] = useState<Contact>();
  const value = itemProps.value ?? "";
  const listed = found.data ?? [];
  const known = [...listed, ...(picked ? [picked] : [])].find((contact) => contact.id === value);
  const kept = usePromise(
    (id: string, contactId: string) => contactsByIds({ connection: target.connection, subAccountId: id }, [contactId]),
    [subAccountId, value],
    { execute: subAccountId !== "" && value !== "" && !known, onError: () => undefined },
  );
  const chosen = known ?? kept.data?.find((contact) => contact.id === value);

  if (subAccountId === "") return <Form.Description title="Contact" text="Choose a Sub-account first." />;
  const noneItem = <Form.Dropdown.Item key="none" value="" title={none} icon={Icon.Person} />;
  return (
    <Form.Dropdown
      title="Contact"
      placeholder="Search by name, email or phone"
      {...itemProps}
      error={itemProps.error ?? (found.error ? asMadopsError(found.error).message : undefined)}
      isLoading={found.isLoading}
      throttle
      onSearchTextChange={setText}
      onChange={(id) => {
        setPicked(listed.find((contact) => contact.id === id) ?? chosen);
        itemProps.onChange?.(id);
      }}
    >
      {text === "" ? noneItem : null}
      {listed.map((contact) => (
        <Form.Dropdown.Item key={contact.id} value={contact.id} title={contactLabel(contact)} icon={Icon.Person} />
      ))}
      {value !== "" && !listed.some((contact) => contact.id === value) ? (
        <Form.Dropdown.Item
          key={value}
          value={value}
          title={chosen ? contactLabel(chosen) : "Chosen Contact"}
          icon={Icon.Person}
        />
      ) : null}
      {text !== "" && value === "" ? noneItem : null}
    </Form.Dropdown>
  );
}

export function ProblemInForm({ error }: { error?: MadopsError }) {
  if (!error) return null;
  return <Form.Description title={error.settled ? "Not Saved" : "Not Confirmed"} text={error.message} />;
}

export const PreferencesAction = () => (
  <Action title="Open Extension Preferences" icon={Icon.Gear} onAction={openExtensionPreferences} />
);

export function useChange() {
  const busy = useRef(false);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<MadopsError>();
  const run = async (options: {
    doing: string;
    work: () => Promise<{ title: string; message?: string; url: string }>;
    onField?: (path: string, message: string) => void;
    onDone: () => void;
  }): Promise<void> => {
    if (busy.current) return;
    busy.current = true;
    setRunning(true);
    setError(undefined);
    const toast = await showToast({ style: Toast.Style.Animated, title: options.doing });
    try {
      const { title, message, url } = await options.work();
      options.onDone();
      toast.style = Toast.Style.Success;
      toast.title = title;
      toast.message = message;
      toast.primaryAction = { title: "Open in madOps", onAction: () => open(url) };
    } catch (caught) {
      const problem = asMadopsError(caught);
      setError(problem);
      for (const { path, message } of problem.fields) options.onField?.(path, message);
      toast.style = Toast.Style.Failure;
      toast.title = problem.title;
      toast.message = problem.message;
      const { approvalUrl } = problem;
      if (approvalUrl) toast.primaryAction = { title: "Open in madOps", onAction: () => open(approvalUrl) };
      else if (problem.fixedInPreferences) {
        toast.primaryAction = { title: "Open Extension Preferences", onAction: () => openExtensionPreferences() };
      }
    } finally {
      busy.current = false;
      setRunning(false);
    }
  };
  return { run, running, error };
}
