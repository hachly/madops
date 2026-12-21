// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const PROJECT_TYPES = ['website', 'funnel', 'store', 'webinar', 'blog', 'form', 'survey', 'quiz'] as const;
export type ProjectType = (typeof PROJECT_TYPES)[number];

export const LIST_TYPES = ['website', 'funnel', 'store', 'webinar', 'blog', 'form', 'survey', 'quiz', 'chat-widget', 'qr-code'] as const;
export type ListType = (typeof LIST_TYPES)[number];

export const isListType = (value: unknown): value is ListType => typeof value === 'string' && (LIST_TYPES as readonly string[]).includes(value);
export const isProjectType = (value: unknown): value is ProjectType => typeof value === 'string' && (PROJECT_TYPES as readonly string[]).includes(value);

export const opensInEditor = (type: ListType): boolean => type === 'website' || type === 'funnel';

export const FORM_TYPES: readonly ProjectType[] = ['form', 'survey', 'quiz'];

export interface ListItem {
  source: "static" | "rendered";
  id: string;
  type: ListType;
  name: string;
  status: 'draft' | 'published' | 'active' | 'off';
  domain: string | null;
  url: string | null;
  formId: string | null;
  updatedAt: string;
  deletedAt: string | null;
}

export interface ProjectList {
  projects: ListItem[];
  cursor: string | null;
}

export interface PrincipalRef {
  kind: string;
  id: string;
}

export interface SiteNode {
  type: string;
  props?: Record<string, unknown>;
  children?: SiteNode[];
}

export interface Seo {
  title: string | null;
  description: string | null;
  image: string | null;
  canonical: string | null;
  noindex: boolean;
}

export interface SitePage {
  id: string;
  name: string;
  path: string;
  document: { format: number; kind: 'web'; body: unknown[] };
  seo: Seo;
  next: string | null;
  notFound: boolean;
  translated: string[];
}

export interface Project {
  source: "static" | "rendered";
  id: string;
  type: ProjectType;
  name: string;
  status: 'draft' | 'published';
  version: number;
  styles: { tokens: Record<string, string>; css: string; fonts: { family: string; url: string }[] };
  components: { name: string; path: string; editable: { name: string; type: string }[] }[];
  pages: SitePage[];
  languages: { default: string; others: string[] };
  domain: string | null;
  live: { version: number; url: string; publishedAt: string; publishedBy: PrincipalRef; sendLimit: boolean } | null;
  notes: string[];
  formId: string | null;
  deletedAt: string | null;
  purgeAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface Template {
  id: string;
  name: string;
  type: ProjectType;
  source: 'library' | 'shared-item';
}

export interface Version {
  version: number;
  at: string;
  by: PrincipalRef;
  onBehalfOf: string | null;
  summary: string;
  restoredFrom: number | null;
}

export interface EditorSession {
  id: string;
  url: string;
  token: string;
  expiresAt: string;
  mode: 'edit' | 'read-only';
  lockedBy: { kind: string; id: string; name: string } | null;
  pageId: string;
  parts: { path: string; type: string; editable: boolean; custom: boolean; controls: string[]; overrides: string[] }[];
}

export interface PageWarning {
  pageId: string;
  kind: 'no-title' | 'shared-title' | 'several-main-headings' | 'untranslated' | 'never-shown' | 'parts-removed';
  message: string;
}

export interface Redirect {
  from: string;
  to: string;
  permanent: boolean;
}

export interface LinkItem {
  id: string;
  kind: 'short' | 'qr' | 'trigger' | 'card';
  name: string;
  target: string;
  shortUrl: string;
  qrUrl: string;
  status: 'active' | 'expired' | 'deleted';
  createdAt: string;
}
