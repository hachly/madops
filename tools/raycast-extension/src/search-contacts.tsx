// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Color, Icon, List } from "@raycast/api";
import { getAvatarIcon, useCachedState, usePromise } from "@raycast/utils";
import { useRef, useState } from "react";
import { ContactForm } from "./components/contact-form.tsx";
import { RecordActions } from "./components/record-actions.tsx";
import { ProblemEmptyView, SubAccountDropdown, WithWorkspace } from "./components/workspace-view.tsx";
import { contactFromSearch, contactLabel, contactName, findContacts, type Contact } from "./lib/madops.ts";
import { shortcuts } from "./shortcuts.ts";
import { asMadopsError, type Target } from "./workspace.ts";

const CHANNELS: Record<string, string> = {
  sms: "Texts",
  email: "Email",
  calls: "Calls",
  whatsapp: "WhatsApp",
  social: "Social messages",
};

export default function Command() {
  return <WithWorkspace mustChoose>{(target) => <Contacts key={target.chosen?.id} target={target} />}</WithWorkspace>;
}

function Contacts({ target }: { target: Target }) {
  const [text, setText] = useState("");
  const [details, setDetails] = useCachedState("contact-details", false);
  const abortable = useRef<AbortController>(null);
  const place = target.chosen;
  const { data, isLoading, error, revalidate } = usePromise(
    (subAccountId: string, q: string) =>
      findContacts({ connection: target.connection, subAccountId, signal: abortable.current?.signal }, q),
    [place?.id ?? "", text],
    { abortable, execute: place !== undefined, onError: () => undefined },
  );
  if (!place) return null;

  const create = (
    <Action.Push
      title="Create Contact"
      icon={Icon.AddPerson}
      shortcut={shortcuts.createContact}
      target={
        <ContactForm target={{ ...target, places: [place] }} start={contactFromSearch(text)} onCreated={revalidate} />
      }
    />
  );
  return (
    <List
      isLoading={isLoading}
      isShowingDetail={details && Boolean(data?.length)}
      searchBarPlaceholder={`Search Contacts in ${place.label}`}
      onSearchTextChange={setText}
      throttle
      searchBarAccessory={target.places.length > 1 ? <SubAccountDropdown target={target} /> : null}
    >
      {error ? (
        <ProblemEmptyView error={asMadopsError(error)} retry={revalidate} />
      ) : isLoading ? null : (
        <List.EmptyView
          icon={Icon.PersonLines}
          title={text.trim() ? "No Contacts Found" : "No Contacts Yet"}
          description={
            text.trim()
              ? `Nobody in ${place.label} matches "${text.trim()}".`
              : `Create the first one in ${place.label}.`
          }
          actions={<ActionPanel>{create}</ActionPanel>}
        />
      )}
      <List.Section title={text.trim() ? "Best Matches" : "Recently Active"} subtitle={place.label}>
        {data?.map((contact) => (
          <List.Item
            key={contact.id}
            title={contactName(contact)}
            subtitle={details ? undefined : (contact.companyName ?? undefined)}
            icon={getAvatarIcon(contactName(contact))}
            accessories={details ? undefined : accessories(contact)}
            detail={<Details contact={contact} subAccount={place.label} />}
            actions={
              <RecordActions
                target={target}
                about={{ kind: "Contact", id: contact.id, label: contactLabel(contact) }}
                email={contact.email}
                phone={contact.phone}
              >
                <Action
                  title={details ? "Hide Details" : "Show Details"}
                  icon={Icon.Sidebar}
                  shortcut={shortcuts.toggleDetails}
                  onAction={() => setDetails(!details)}
                />
                {create}
                <Action title="Refresh" icon={Icon.ArrowClockwise} shortcut={shortcuts.refresh} onAction={revalidate} />
              </RecordActions>
            }
          />
        ))}
      </List.Section>
    </List>
  );
}

function accessories(contact: Contact): List.Item.Accessory[] {
  const shown: List.Item.Accessory[] = [];
  if (contact.dnd?.length) shown.push({ icon: Icon.BellDisabled, tooltip: `Do not contact by: ${channels(contact)}` });
  const reach = contact.email ?? contact.phone;
  if (reach && reach !== contactName(contact)) shown.push({ text: reach });
  if (contact.lastActivityAt) {
    const at = new Date(contact.lastActivityAt);
    shown.push({ date: at, tooltip: `Last activity: ${at.toLocaleString("en-US")}` });
  }
  return shown;
}

const channels = (contact: Contact) => (contact.dnd ?? []).map((one) => CHANNELS[one] ?? one).join(", ");

function Details({ contact, subAccount }: { contact: Contact; subAccount: string }) {
  const day = (at: string) => new Date(at).toLocaleDateString("en-US", { dateStyle: "medium" });
  const { Label, Separator, TagList } = List.Item.Detail.Metadata;
  return (
    <List.Item.Detail
      metadata={
        <List.Item.Detail.Metadata>
          <Label title="Name" text={contactName(contact)} />
          {contact.email ? <Label title="Email" text={contact.email} /> : null}
          {contact.phone ? <Label title="Phone" text={contact.phone} /> : null}
          {contact.companyName ? <Label title="Company" text={contact.companyName} /> : null}
          {contact.city ? <Label title="City" text={contact.city} /> : null}
          {contact.type ? <Label title="Type" text={contact.type === "customer" ? "Customer" : "Lead"} /> : null}
          {contact.dnd?.length ? (
            <Label title="Do Not Contact By" text={channels(contact)} icon={Icon.BellDisabled} />
          ) : null}
          {contact.tags.length ? (
            <TagList title="Tags">
              {contact.tags.map((tag) => (
                <TagList.Item key={tag.id} text={tag.name} color={Color.SecondaryText} />
              ))}
            </TagList>
          ) : null}
          <Separator />
          <Label title="Sub-account" text={subAccount} />
          {contact.lastActivityAt ? <Label title="Last Activity" text={day(contact.lastActivityAt)} /> : null}
          <Label title="Created" text={day(contact.createdAt)} />
        </List.Item.Detail.Metadata>
      }
    />
  );
}
