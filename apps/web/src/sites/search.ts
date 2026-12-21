// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isListType, isProjectType, type ListType, type ProjectType } from './types.ts';

export const FORM_VIEWS = ['fields', 'design', 'results', 'settings', 'checks', 'submissions', 'share'] as const;

export type FormView = (typeof FORM_VIEWS)[number];

export const PROJECT_VIEWS = ['page', 'posts', 'webinar', 'store', 'stats', 'analytics', 'domain', 'styles', 'code', 'consent', 'languages', 'blocks', 'git', 'redirects', 'seo', 'backend', 'versions'] as const;

export type ProjectView = (typeof PROJECT_VIEWS)[number];

export interface ProjectSearch {
  page?: string;
  post?: string;
  view?: ProjectView | (typeof FORM_VIEWS)[number];
  type?: ProjectType;
  submission?: string;
}

export function validateProjectSearch(search: Record<string, unknown>): ProjectSearch {
  const view = search['view'];
  return {
    ...(typeof search['page'] === 'string' && search['page'] ? { page: search['page'] } : {}),
    ...(typeof search['post'] === 'string' && search['post'] ? { post: search['post'] } : {}),
    ...(typeof view === 'string' && ([...PROJECT_VIEWS, ...FORM_VIEWS] as readonly string[]).includes(view) ? { view: view as ProjectView } : {}),
    ...(isProjectType(search['type']) ? { type: search['type'] } : {}),
    ...(typeof search['submission'] === 'string' && search['submission'] ? { submission: search['submission'] } : {}),
  };
}

export interface SitesSearch {
  run?: string;
  type?: ListType;
  status?: 'draft' | 'published';
  q?: string;
  trash?: boolean;
}

export function validateSitesSearch(search: Record<string, unknown>): SitesSearch {
  const status = search['status'];
  return {
    ...(typeof search['run'] === 'string' ? { run: search['run'] } : {}),
    ...(isListType(search['type']) ? { type: search['type'] } : {}),
    ...(status === 'draft' || status === 'published' ? { status } : {}),
    ...(typeof search['q'] === 'string' && search['q'] ? { q: search['q'] } : {}),
    ...(search['trash'] === true || search['trash'] === 'true' ? { trash: true } : {}),
  };
}

export const STUDIO_TYPES = ['website', 'funnel', 'form', 'survey', 'quiz', 'store', 'blog'] as const;
export type StudioType = (typeof STUDIO_TYPES)[number];
export const isStudioType = (value: unknown): value is StudioType => typeof value === 'string' && (STUDIO_TYPES as readonly string[]).includes(value);

export interface StudioSearch {
  type?: StudioType;
}

export function validateStudioSearch(search: Record<string, unknown>): StudioSearch {
  return isStudioType(search['type']) ? { type: search['type'] } : {};
}

export interface EditorSearch {
  legacy?: boolean;
  work?: string;
  version?: number;
  run?: string;
  page?: string;
}

export function validateEditorSearch(search: Record<string, unknown>): EditorSearch {
  const version = Number(search['version']);
  return {
    ...(typeof search['work'] === 'string' ? { work: search['work'] } : {}),
    ...(String(search['legacy']) === '1' || search['legacy'] === true ? { legacy: true } : {}),
    ...(typeof search['page'] === 'string' && search['page'] ? { page: search['page'] } : {}),
    ...(Number.isSafeInteger(version) && version > 0 ? { version } : {}),
    ...(typeof search['run'] === 'string' ? { run: search['run'] } : {}),
  };
}
