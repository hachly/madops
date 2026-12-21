// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

declare const HELD: unique symbol;

export interface HeldHosts {
  readonly hosts: readonly string[];
  readonly [HELD]: true;
}

const MADE = Symbol.for('@mados/code-runtime held hosts');
const shared = globalThis as unknown as Record<symbol, WeakSet<object> | undefined>;
const made: WeakSet<object> = (shared[MADE] ??= new WeakSet<object>());

function make(hosts: readonly string[]): HeldHosts {
  const held = Object.freeze({ hosts: Object.freeze([...hosts]) }) as unknown as HeldHosts;
  made.add(held);
  return held;
}

export const NO_HOSTS: HeldHosts = make([]);
