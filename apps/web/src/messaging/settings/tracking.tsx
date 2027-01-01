// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Skeleton, Switch } from '@mados/ui';
import type { ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { SettingsToggle } from '../../settings/section.tsx';
import { useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';

type Read = ToolOutput<'settings.get'>;
export type Switchable = 'opens' | 'clicks' | 'marketingOpens' | 'marketingClicks' | 'emailAddress' | 'marketingUnsubscribe' | 'bulkUnsubscribe';

const BUILT_IN: Record<Switchable, boolean> = { opens: false, clicks: false, marketingOpens: true, marketingClicks: true, emailAddress: true, marketingUnsubscribe: true, bulkUnsubscribe: false };
const BASE_OF: Partial<Record<Switchable, Switchable>> = { marketingOpens: 'opens', marketingClicks: 'clicks' };
export const TRACKING_FIELDS: readonly Switchable[] = ['marketingOpens', 'marketingClicks', 'opens', 'clicks'];

const TRACKING_READS = ['settings.get'] as const;

type Source = Read['source'];

function fieldSource(read: Read, field: string): Source {
  const held = read.sources?.[field];
  return typeof held === 'string' ? held : read.source;
}

function shownField(read: Read, field: Switchable): Switchable {
  const base = BASE_OF[field];
  return base !== undefined && fieldSource(read, field) === 'default' && fieldSource(read, base) !== 'default' ? base : field;
}

function valueOf(read: Read, field: Switchable): boolean {
  const value: unknown = read.value;
  const shown = shownField(read, field);
  const held: unknown = typeof value === 'object' && value !== null ? Reflect.get(value, shown) : undefined;
  return typeof held === 'boolean' ? held : BUILT_IN[field];
}

export function chosenHere(read: Read): boolean {
  return TRACKING_FIELDS.some((field) => fieldSource(read, field) === 'sub-account');
}

export function useTracking() {
  return useToolQuery('settings.get', { key: 'tracking' });
}

export function TrackingToggle({ read, field, label, testId }: { read: Read; field: Switchable; label: string; testId: string }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const id = `tracking-${field}`;
  const flip = (on: boolean) => {
    const input: ToolInput<'tracking.set'> = { [field]: on };
    void change({ tool: 'tracking.set', input, done: () => t(on ? 'messaging.trackingSwitch.on' : 'messaging.trackingSwitch.off', { setting: label }), refresh: TRACKING_READS });
  };
  return (
    <SettingsToggle
      htmlFor={id}
      label={label}
      control={<Switch id={id} checked={valueOf(read, field)} disabled={refused !== null || read.locked || !read.editable} onCheckedChange={flip} data-testid={testId} />}
    />
  );
}

export function TrackingLoading({ rows }: { rows: number }): ReactNode {
  return Array.from({ length: rows }, (_, i) => <Skeleton key={i} className="h-control w-full sm:col-span-2" />);
}
