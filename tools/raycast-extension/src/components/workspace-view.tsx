// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Action, ActionPanel, Icon, List, openExtensionPreferences } from "@raycast/api";
import type { ReactNode } from "react";
import type { MadopsError } from "../lib/api.ts";
import { shortcuts } from "../shortcuts.ts";
import { useWorkspace, type Target } from "../workspace.ts";

export function ProblemEmptyView({ error, retry }: { error: MadopsError; retry: () => void }) {
  const tryAgain = (
    <Action key="retry" title="Try Again" icon={Icon.ArrowClockwise} shortcut={shortcuts.refresh} onAction={retry} />
  );
  const preferences = (
    <Action key="preferences" title="Open Extension Preferences" icon={Icon.Gear} onAction={openExtensionPreferences} />
  );
  return (
    <List.EmptyView
      icon={error.problem === "unreachable" ? Icon.WifiDisabled : Icon.Warning}
      title={error.title}
      description={error.message}
      actions={
        <ActionPanel>
          {error.fixedInPreferences && error.problem !== "unreachable"
            ? [preferences, tryAgain]
            : [tryAgain, preferences]}
        </ActionPanel>
      }
    />
  );
}

export function SubAccountDropdown({ target }: { target: Target }) {
  return (
    <List.Dropdown
      tooltip="Sub-account"
      placeholder="Search Sub-accounts"
      value={target.chosen?.id}
      onChange={target.choose}
    >
      {target.places.map((place) => (
        <List.Dropdown.Item key={place.id} value={place.id} title={place.label} icon={Icon.Building} />
      ))}
    </List.Dropdown>
  );
}

function ChooseSubAccount({ target }: { target: Target }) {
  return (
    <List searchBarPlaceholder="Choose the Sub-account to work in">
      {target.places.map((place) => (
        <List.Item
          key={place.id}
          title={place.label}
          icon={Icon.Building}
          actions={
            <ActionPanel>
              <Action title="Use This Sub-Account" icon={Icon.Check} onAction={() => target.choose(place.id)} />
            </ActionPanel>
          }
        />
      ))}
    </List>
  );
}

export function WithWorkspace({
  mustChoose = false,
  children,
}: {
  mustChoose?: boolean;
  children: (target: Target) => ReactNode;
}) {
  const workspace = useWorkspace();
  if (workspace.state === "loading") return <List isLoading searchBarPlaceholder="Connecting to madOps" />;
  if (workspace.state === "failed") {
    return (
      <List searchBarPlaceholder="madOps">
        <ProblemEmptyView error={workspace.error} retry={workspace.retry} />
      </List>
    );
  }
  const { target } = workspace;
  if (mustChoose && !target.chosen) return <ChooseSubAccount target={target} />;
  return children(target);
}
