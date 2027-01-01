// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

export function recordInPath(pathname: string): string | undefined {
  const parts = pathname.split('/').slice(3);
  return [...parts].reverse().find((part) => UUID.test(part));
}

const PAGES: Readonly<Record<string, string>> = { contacts: 'contacts', companies: 'companies', opportunities: 'opportunities', tasks: 'tasks', workflows: 'automation/workflows' };

export function recordPage(pathname: string, made: { tool: string; objectId?: string | null }): string | null {
  const page = PAGES[made.tool.slice(0, made.tool.lastIndexOf('.'))];
  const subAccount = pathname.split('/')[2];
  return page && made.objectId && subAccount ? `/s/${subAccount}/${page}/${made.objectId}` : null;
}
