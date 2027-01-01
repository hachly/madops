// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { CalendarSync, CreditCard, Mail, Megaphone, MessagesSquare, Phone, Share2, Star, type LucideIcon } from 'lucide-react';
import { useNamedToolQuery } from '../api/api-context.tsx';
import type { ToolName } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader } from '../settings/access.tsx';
import { SettingsSection } from '../settings/section.tsx';
import { useMay } from '../shared/may.tsx';
import { offered, WORK_APPS } from './work-apps.ts';

interface Kind {
  id: string;
  section: string;
  tool: ToolName;
  key: string;
  icon: LucideIcon;
  about?: MessageKey;
  shows?: (row: Record<string, unknown>) => boolean;
  offered?: (read: Record<string, unknown>) => boolean;
}

const ON_CHANNELS_PAGE = new Set(['whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok']);
const onChannelsPage = (row: Record<string, unknown>) => typeof row['channel'] === 'string' && (ON_CHANNELS_PAGE.has(row['channel']) || row['channel'].startsWith('provider:'));
const notRidingAlong = (row: Record<string, unknown>) => row['provider'] !== 'google-meet';

const KINDS: readonly Kind[] = [
  { id: 'payments', section: 'payment-accounts', tool: 'payments.accounts.list', key: 'accounts', icon: CreditCard },
  { id: 'phone', section: 'phone-numbers', tool: 'phone-numbers.list', key: 'numbers', icon: Phone },
  { id: 'channels', section: 'channels', tool: 'channel-accounts.list', key: 'channelAccounts', icon: MessagesSquare, about: 'connections.channels.description', shows: onChannelsPage },
  { id: 'email', section: 'email', tool: 'mailboxes.list', key: 'mailboxes', icon: Mail, about: 'connections.email.description' },
  { id: 'calendars', section: 'calendar-sync', tool: 'calendars.connections.list', key: 'connections', icon: CalendarSync, about: 'connections.calendars.description', shows: notRidingAlong },
  { id: 'social', section: 'social-accounts', tool: 'social-accounts.list', key: 'accounts', icon: Share2 },
  { id: 'reviews', section: 'review-sites', tool: 'review-sources.list', key: 'sources', icon: Star },
  { id: 'ads', section: 'ad-accounts', tool: 'ad-accounts.list', key: 'adAccounts', icon: Megaphone },
  ...Object.values(WORK_APPS).map((app): Kind => ({ id: app.id, section: app.id, tool: `${app.id}.connections.list`, key: 'connections', icon: app.icon, offered })),
];

const TOOLS = KINDS.map((k) => k.tool);

export function ConnectionsSection() {
  const { t } = useApp();
  const { may, probe } = useMay(TOOLS);
  const shown = may === undefined ? [] : KINDS.filter((k) => may === null || may.has(k.tool));
  return (
    <SettingsSection data-testid="connections">
      {probe}
      <SectionHeader title={t('settings.section.connections')} />
      <ul className="grid grid-cols-1 gap-6 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
        {shown.map((k) => (
          <ConnectionCard key={k.id} kind={k} />
        ))}
      </ul>
    </SettingsSection>
  );
}

const LIVE = new Set(['connected', 'healthy', 'ready', 'active']);
const TO_RECONNECT = new Set(['needs-reconnect', 'revoked', 'failing', 'broken']);

const statusOf = (row: unknown): string | null => (typeof row === 'object' && row !== null && typeof (row as { status?: unknown }).status === 'string' ? (row as { status: string }).status : null);

function ConnectionCard({ kind }: { kind: Kind }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const read = useNamedToolQuery<Record<string, unknown>>(kind.tool, {});
  const list = read.data?.[kind.key];
  const rows: unknown[] | null = Array.isArray(list) ? list.filter((r) => !kind.shows || (typeof r === 'object' && r !== null && kind.shows(r as Record<string, unknown>))) : null;
  const count = rows === null ? null : rows.filter((r) => statusOf(r) === null || LIVE.has(statusOf(r) ?? '')).length;
  const toReconnect = rows === null ? 0 : rows.filter((r) => TO_RECONNECT.has(statusOf(r) ?? '')).length;
  if (read.data && kind.offered?.(read.data) === false) return null;
  return (
    <li className="flex flex-col gap-4 rounded-lg border border-border bg-surface p-6 shadow-card" data-testid={`connection-${kind.id}`} data-count={count ?? undefined}>
      <div className="flex items-center gap-3">
        <span className="flex size-10 shrink-0 items-center justify-center rounded-md bg-surface-subtle text-text-secondary">
          <Icon icon={kind.icon} className="size-icon-lg" />
        </span>
        <span className="min-w-0 flex-1 truncate text-heading text-text">{t(`connections.${kind.id}` as MessageKey)}</span>
        {toReconnect > 0 ? (
          <Badge tone="danger" data-testid={`connection-${kind.id}-to-reconnect`}>
            {t('connections.toReconnect', { count: String(toReconnect) })}
          </Badge>
        ) : count ? (
          <Badge tone="success">{t('connections.connected', { count: String(count) })}</Badge>
        ) : null}
      </div>
      {kind.about ? <p className="text-small text-text-muted">{t(kind.about)}</p> : null}
      {subAccountId ? (
        <Button asChild variant="secondary" className="mt-auto w-full">
          <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: kind.section }} data-testid={`connection-${kind.id}-open`}>
            {count === 0 && toReconnect === 0 ? t('connections.connect') : t('connections.manage')}
          </Link>
        </Button>
      ) : null}
    </li>
  );
}
