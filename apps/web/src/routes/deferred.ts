// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export function deferred<T>(load: () => Promise<T>) {
  let ready: T | undefined;
  let loading: Promise<T> | undefined;
  const read = () => loading ??= load().then((component) => {
    ready = component;
    return component;
  }).catch((error: unknown) => {
    loading = undefined;
    throw error;
  });
  const prepare = () => {
    if (!ready) void read().catch(() => undefined);
  };
  return { read, prepare, current: () => ready };
}

export type Deferred<T> = ReturnType<typeof deferred<T>>;
