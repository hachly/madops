// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface LiveChange {
  kind: string;
  id: string;
  version: number;
  tombstone: boolean;
}

export interface LiveNotice {
  changes: LiveChange[];
  many: string[];
  apart?: LiveChange[];
}

export interface Publication {
  feed: string;
  notice: LiveNotice;
  key: string;
}

export interface LivePublisher {
  publish(publications: readonly Publication[], signal?: AbortSignal): Promise<void>;
}
