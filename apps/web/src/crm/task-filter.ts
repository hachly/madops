// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export function myOpenTasks(userId: string) {
  return { all: [{ field: 'assigneeIds', op: 'is' as const, value: userId }, { field: 'done', op: 'is' as const, value: false }] };
}
