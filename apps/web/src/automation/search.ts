// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface WorkflowsSearch {
  folder?: string;
  q?: string;
  trash?: boolean;
}

export function validateWorkflowsSearch(search: Record<string, unknown>): WorkflowsSearch {
  return {
    ...(typeof search['folder'] === 'string' ? { folder: search['folder'] } : {}),
    ...(typeof search['q'] === 'string' && search['q'] ? { q: search['q'] } : {}),
    ...(search['trash'] === true || search['trash'] === 'true' ? { trash: true } : {}),
  };
}

export interface WorkflowSearch {
  tab?: 'builder' | 'settings' | 'history' | 'logs';
  step?: string;
  outcome?: 'started' | 'done' | 'skipped' | 'waiting' | 'branched' | 'stopped' | 'failed' | 'switched-off' | 'ended' | 'paused' | 'resumed' | 'appointment' | 'date' | 'new-version';
  behind?: true;
  run?: string | undefined;
}

const WORKFLOW_TABS = ['builder', 'settings', 'history', 'logs'] as const;
const LOG_OUTCOMES = ['started', 'done', 'skipped', 'waiting', 'branched', 'stopped', 'failed', 'switched-off', 'ended', 'paused', 'resumed', 'appointment', 'date', 'new-version'] as const;

export function validateWorkflowSearch(search: Record<string, unknown>): WorkflowSearch {
  const tab = WORKFLOW_TABS.find((x) => x === search['tab']);
  const outcome = LOG_OUTCOMES.find((x) => x === search['outcome']);
  return {
    ...(tab ? { tab } : {}),
    ...(typeof search['step'] === 'string' && search['step'] ? { step: search['step'] } : {}),
    ...(outcome ? { outcome } : {}),
    ...(search['behind'] === true || search['behind'] === 'true' ? { behind: true } : {}),
    ...(typeof search['run'] === 'string' && search['run'] ? { run: search['run'] } : {}),
  };
}

export interface CalendarsSearch {
  class?: string;
  at?: string;
}

export function validateCalendarsSearch(search: Record<string, unknown>): CalendarsSearch {
  const { class: calendarId, at } = search;
  return typeof calendarId === 'string' && typeof at === 'string' && Number.isFinite(Date.parse(at)) ? { class: calendarId, at } : {};
}

export interface AppointmentListSearch {
  booking?: string;
  at?: string;
  date?: string;
}

const LOCAL_DATE = /^\d{4}-\d{2}-\d{2}$/;

export function validateAppointmentListSearch(search: Record<string, unknown>): AppointmentListSearch {
  const booking = typeof search['booking'] === 'string' && search['booking'] ? search['booking'] : null;
  if (!booking) return {};
  return { booking, ...validateAppointmentSearch(search) };
}

export interface AppointmentSearch {
  at?: string;
  date?: string;
}

export function validateAppointmentSearch(search: Record<string, unknown>): AppointmentSearch {
  return {
    ...(typeof search['at'] === 'string' && search['at'] ? { at: search['at'] } : {}),
    ...(typeof search['date'] === 'string' && LOCAL_DATE.test(search['date']) ? { date: search['date'] } : {}),
  };
}
