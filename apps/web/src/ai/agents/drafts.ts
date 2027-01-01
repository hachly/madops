// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createContext, useContext } from 'react';
import type { ToolCallError } from '../../api/tools.ts';

type Send = (quiet: boolean) => Promise<ToolCallError | null>;

interface Held {
  draft: unknown;
  send: Send;
  saving: Promise<ToolCallError | null> | null;
  error: ToolCallError | null;
}

export class Drafts {
  readonly #held = new Map<string, Held>();
  readonly #listeners = new Set<() => void>();

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => void this.#listeners.delete(listener);
  };

  readonly any = (): boolean => this.#held.size > 0;

  get(id: string): Held | undefined {
    return this.#held.get(id);
  }

  #put(id: string, held: Held | null): void {
    if (held) this.#held.set(id, held);
    else this.#held.delete(id);
    this.#listeners.forEach((listener) => listener());
  }

  hold(id: string, draft: unknown, send: Send): void {
    const now = this.#held.get(id);
    this.#put(id, { draft, send, saving: now?.saving ?? null, error: now?.error ?? null });
  }

  drop(id: string): void {
    this.#put(id, null);
  }

  clear(): void {
    for (const id of [...this.#held.keys()]) this.drop(id);
  }

  save(id: string, quiet = false): Promise<ToolCallError | null> {
    const held = this.#held.get(id);
    if (!held) return Promise.resolve(null);
    if (held.saving) return held.saving;
    const saving = held.send(quiet).then((error) => {
      const now = this.#held.get(id);
      if (now) this.#put(id, error === null && now.draft === held.draft ? null : { ...now, saving: null, error });
      return error;
    });
    this.#put(id, { ...held, saving, error: null });
    return saving;
  }

  async saveAll(except: readonly string[] = []): Promise<{ id: string; error: ToolCallError } | null> {
    for (const id of [...this.#held.keys()].filter((held) => !except.includes(held))) {
      const error = (await this.#held.get(id)?.saving) ?? (await this.save(id, true));
      if (error) return { id, error };
    }
    return null;
  }
}

interface BuilderState {
  drafts: Drafts;
  readOnly: boolean;
  saveScreen: (what: 'all' | 'draft') => Promise<string | null>;
}

export const BuilderContext = createContext<BuilderState>({ drafts: new Drafts(), readOnly: false, saveScreen: () => Promise.resolve(null) });

export const useBuilder = () => useContext(BuilderContext);
