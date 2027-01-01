// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export default class Emitter {
  private listeners = new Map<string, ((...args: unknown[]) => void)[]>();
  on(name: string, listener: (...args: unknown[]) => void): this {
    this.listeners.set(name, [...(this.listeners.get(name) ?? []), listener]);
    return this;
  }
  emit(name: string, ...args: unknown[]): boolean {
    const all = this.listeners.get(name) ?? [];
    for (const listener of all) listener(...args);
    return all.length > 0;
  }
  removeAllListeners(): this {
    this.listeners.clear();
    return this;
  }
}
