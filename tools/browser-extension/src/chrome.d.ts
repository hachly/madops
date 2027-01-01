// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

declare namespace chrome {
  interface Tab {
    id?: number;
    url?: string;
    title?: string;
  }

  interface MessageSender {
    id?: string;
    url?: string;
  }

  interface StorageArea {
    get(key: string): Promise<Record<string, unknown>>;
    set(items: Record<string, unknown>): Promise<void>;
    remove(key: string): Promise<void>;
    setAccessLevel?(level: { accessLevel: 'TRUSTED_CONTEXTS' }): Promise<void>;
  }

  const storage: { local: StorageArea; session: StorageArea };

  const runtime: {
    id: string;
    getURL(path: string): string;
    openOptionsPage(): Promise<void>;
    sendMessage(message: unknown): Promise<unknown>;
    onInstalled: { addListener(listener: (details: { reason: string }) => void): void };
    onMessage: {
      addListener(listener: (message: unknown, sender: MessageSender, respond: (answer: unknown) => void) => boolean): void;
    };
  };

  const permissions: {
    request(asked: { origins: string[] }): Promise<boolean>;
    contains(asked: { origins: string[] }): Promise<boolean>;
    remove(asked: { origins: string[] }): Promise<boolean>;
  };

  const action: { openPopup?(): Promise<void> };

  const windows: { create(window: { url: string; type: 'popup'; width: number; height: number }): Promise<unknown> };

  const contextMenus: {
    create(item: { id: string; title: string; contexts: ('selection' | 'link')[]; targetUrlPatterns?: string[] }): void;
    removeAll(): Promise<void>;
    onClicked: { addListener(listener: (info: { linkUrl?: string; selectionText?: string }, tab?: Tab) => void): void };
  };

  const tabs: {
    query(which: { active: true; currentWindow: true }): Promise<Tab[]>;
    create(tab: { url: string }): Promise<Tab>;
  };

  const scripting: {
    executeScript<T, A extends unknown[] = []>(script: { target: { tabId: number; allFrames?: boolean }; func: (...args: A) => T; args?: A }): Promise<{ result?: T | null }[]>;
  };

  const commands: { getAll(): Promise<{ name?: string; shortcut?: string }[]> };
}
