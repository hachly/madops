// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type * as z from 'zod';
import { APP_ROUTES } from './app-routes.generated.ts';

const issuesOf = (error: z.ZodError, at: string) => error.issues.map((issue) => `${[at, ...issue.path].filter((p) => p !== '').join('.')}: ${issue.message}`).join('; ');

export interface FixTool {
  actionClass: string;
  input: z.ZodType;
}

export function fixProblem(fix: unknown, toolOf: (name: string) => FixTool | undefined): string | null {
  if (fix === null || typeof fix !== 'object') return null;
  const { tool, input, url } = fix as { tool?: unknown; input?: unknown; url?: unknown };
  if (typeof url === 'string' && url.startsWith('/') && !isAppPage(url)) return `fix.url ${url} is no page of the web app (fixPage builds one)`;
  if (typeof tool !== 'string') return null;
  const found = toolOf(tool);
  if (found === undefined) return `fix.tool names ${tool}, which is no tool`;
  if (found.actionClass === 'read') return `fix.tool names ${tool}, a read whose answer the button would throw away: open its page instead (fix.url)`;
  if (typeof url === 'string') return null;
  let parsed: ReturnType<z.ZodType['safeParse']>;
  try {
    parsed = found.input.safeParse(input);
  } catch {
    return null;
  }
  return parsed.success ? null : `fix.input is not valid for ${tool} (${issuesOf(parsed.error, 'input')}): a fix the person must complete opens its page or dialog instead (fix.url)`;
}

export function fixPage(subAccountId: string | null, path: string): string {
  return subAccountId === null ? `/agency/${path}` : `/s/${subAccountId}/${path}`;
}

const PAGES = APP_ROUTES.map((route) => new RegExp(`^${route.replace(/[.+*?^{}()|[\]\\]/g, '\\$&').replace(/\$[A-Za-z]+/g, '[^/]+')}/?$`));

export function isAppPage(address: string): boolean {
  const path = address.split(/[?#]/)[0] ?? '';
  return PAGES.some((page) => page.test(path));
}

export function appLink(host: string, path: string): string {
  if (!isAppPage(path) && process.env['NODE_ENV'] !== 'production') throw new Error(`${path} is no page of the web app: build it with fixPage`);
  return `${host.includes('://') ? host : `https://${host}`}${path}`;
}
