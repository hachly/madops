// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Color, Icon, List } from "@raycast/api";
import { usePromise } from "@raycast/utils";
import { useRef, useState } from "react";
import { RecordActions } from "./components/record-actions.tsx";
import { ProblemEmptyView, SubAccountDropdown, WithWorkspace } from "./components/workspace-view.tsx";
import { contactName, findOpportunities, money, type OpportunityRow } from "./lib/madops.ts";
import { shortcuts } from "./shortcuts.ts";
import { asMadopsError, type Target } from "./workspace.ts";

const STATUSES: Record<OpportunityRow["status"], { title: string; icon: Icon; color: Color }> = {
  open: { title: "Open", icon: Icon.Circle, color: Color.Blue },
  won: { title: "Won", icon: Icon.CheckCircle, color: Color.Green },
  lost: { title: "Lost", icon: Icon.XMarkCircle, color: Color.Red },
  abandoned: { title: "Abandoned", icon: Icon.MinusCircle, color: Color.SecondaryText },
};

export default function Command() {
  return (
    <WithWorkspace mustChoose>{(target) => <Opportunities key={target.chosen?.id} target={target} />}</WithWorkspace>
  );
}

function Opportunities({ target }: { target: Target }) {
  const [text, setText] = useState("");
  const abortable = useRef<AbortController>(null);
  const place = target.chosen;
  const { data, isLoading, error, revalidate } = usePromise(
    (subAccountId: string, q: string) =>
      findOpportunities({ connection: target.connection, subAccountId, signal: abortable.current?.signal }, q),
    [place?.id ?? "", text],
    { abortable, execute: place !== undefined, onError: () => undefined },
  );
  if (!place) return null;

  const rows = data?.opportunities ?? [];
  const more = data && data.count > rows.length ? `, newest ${rows.length} of ${data.count}` : "";
  return (
    <List
      isLoading={isLoading}
      searchBarPlaceholder={`Search Opportunities in ${place.label}`}
      onSearchTextChange={setText}
      throttle
      searchBarAccessory={target.places.length > 1 ? <SubAccountDropdown target={target} /> : null}
    >
      {error ? (
        <ProblemEmptyView error={asMadopsError(error)} retry={revalidate} />
      ) : isLoading ? null : (
        <List.EmptyView
          icon={Icon.LineChart}
          title={text.trim() ? "No Opportunities Found" : "No Opportunities Yet"}
          description={
            text.trim()
              ? `None in ${place.label} has "${text.trim()}" in its name.`
              : `Those added in ${place.label} show here.`
          }
          actions={
            <ActionPanel>
              <Action.OpenInBrowser
                title="Open Opportunities in madOps"
                url={`${target.connection.address}/s/${place.id}/opportunities`}
              />
            </ActionPanel>
          }
        />
      )}
      <List.Section title={text.trim() ? "Matches" : "Newest"} subtitle={`${place.label}${more}`}>
        {rows.map((one) => (
          <List.Item
            key={one.id}
            title={one.name}
            subtitle={one.contact && contactName(one.contact) !== one.name ? contactName(one.contact) : undefined}
            icon={{
              value: { source: STATUSES[one.status].icon, tintColor: STATUSES[one.status].color },
              tooltip: STATUSES[one.status].title,
            }}
            accessories={accessories(one)}
            actions={
              <RecordActions
                target={target}
                about={{ kind: "Opportunity", id: one.id, label: one.name }}
                email={one.contact?.email}
                phone={one.contact?.phone}
              >
                <Action title="Refresh" icon={Icon.ArrowClockwise} shortcut={shortcuts.refresh} onAction={revalidate} />
              </RecordActions>
            }
          />
        ))}
      </List.Section>
    </List>
  );
}

function accessories(one: OpportunityRow): List.Item.Accessory[] {
  const shown: List.Item.Accessory[] = [];
  if (one.value) shown.push({ text: money(one.value) });
  if (one.status !== "open") {
    shown.push({ tag: { value: STATUSES[one.status].title, color: STATUSES[one.status].color } });
  } else if (one.stage) {
    const days = one.daysSinceStageChange;
    const tooltip = `${one.pipeline}: in this stage for ${days === 1 ? "1 day" : `${days} days`}`;
    shown.push({ tag: one.stage, tooltip });
  }
  return shown;
}
