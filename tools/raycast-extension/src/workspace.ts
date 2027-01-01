// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash } from "node:crypto";
import { getPreferenceValues, LocalStorage } from "@raycast/api";
import { useCachedPromise, useCachedState } from "@raycast/utils";
import { useState } from "react";
import { connectionOf, MadopsError, subAccountIdsOf, type Connection } from "./lib/api.ts";
import { subAccounts, type SubAccount } from "./lib/madops.ts";
import type { Store } from "./lib/submit.ts";

export const store: Store = LocalStorage;

export interface Target {
  connection: Connection;
  places: SubAccount[];
  chosen?: SubAccount;
  choose: (subAccountId: string) => void;
}

export type Workspace =
  | { state: "loading" }
  | { state: "failed"; error: MadopsError; retry: () => void }
  | { state: "ready"; target: Target };

export const asMadopsError = (error: unknown): MadopsError =>
  error instanceof MadopsError
    ? error
    : new MadopsError("other", error instanceof Error ? error.message : String(error));

function settings(): { connection: Connection; given: string[] } | { error: MadopsError } {
  try {
    const preferences = getPreferenceValues<Preferences>();
    return { connection: connectionOf(preferences), given: subAccountIdsOf(preferences.subAccountId) };
  } catch (error) {
    return { error: asMadopsError(error) };
  }
}

export function useWorkspace(): Workspace {
  const [current, setCurrent] = useState(settings);
  const ready = "connection" in current ? current : undefined;
  const scope = createHash("sha256")
    .update(JSON.stringify(ready ?? null))
    .digest("hex");
  const [kept, keep] = useCachedState<{ scope: string; id: string } | null>("chosen-sub-account", null);
  const {
    data: found,
    error,
    revalidate,
  } = useCachedPromise(
    async (from: string) => ({ from, places: ready ? await subAccounts(ready.connection, ready.given) : [] }),
    [scope],
    { execute: ready !== undefined, onError: () => undefined },
  );
  const data = found?.from === scope ? found.places : undefined;
  const retry = () => {
    setCurrent(settings());
    void revalidate();
  };

  if (!ready) return { state: "failed", error: (current as { error: MadopsError }).error, retry };
  const problem = error ? asMadopsError(error) : undefined;
  if (problem && (!data || problem.problem !== "unreachable")) return { state: "failed", error: problem, retry };
  if (!data) return { state: "loading" };
  const at = (id: string | undefined) => data.find((place) => place.id === id);
  return {
    state: "ready",
    target: {
      connection: ready.connection,
      places: data,
      chosen: data.length === 1 ? data[0] : (at(kept?.scope === scope ? kept.id : undefined) ?? at(ready.given[0])),
      choose: (id) => {
        if (at(id) && !(kept?.scope === scope && kept.id === id)) keep({ scope, id });
      },
    },
  };
}

export const placeOf = (target: Target, subAccountId: string | undefined): SubAccount | undefined =>
  target.places.length === 1 ? target.places[0] : target.places.find((place) => place.id === subAccountId);

type Draft = { subAccountId?: string; contactId?: string; assigneeId?: string } | null | undefined;

export const startIn = (target: Target, draft: Draft): string =>
  (placeOf(target, draft?.subAccountId) ?? target.chosen)?.id ?? "";

export function draftHere<T extends Draft>(target: Target, draft: T): T {
  if (!draft?.subAccountId || target.places.some((place) => place.id === draft.subAccountId)) return draft;
  return { ...draft, contactId: "", assigneeId: "" };
}
