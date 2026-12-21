// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useSession, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import type { Message } from './types.ts';

export interface EmailFromChoice {
  address: string;
  label: string;
  sends: boolean;
}

const READS = ['email-domains.list', 'mailboxes.list'] as const;

export function useEmailFrom(thread: readonly Message[] | null, enabled = true): { choices: EmailFromChoice[]; fallback: string | null; loading: boolean } {
  const { t } = useApp();
  const { session } = useSession();
  const { allowed } = useAllowed(enabled ? READS : null);
  const domains = useToolQuery('email-domains.list', allowed?.has('email-domains.list') ? {} : null);
  const boxes = useToolQuery('mailboxes.list', allowed?.has('mailboxes.list') ? {} : null);
  const mine = (boxes.data?.mailboxes ?? []).filter((m) => m.ownerId === session?.userId && m.status === 'connected');
  const senders = (domains.data?.domains ?? []).flatMap((d) => d.senders).filter((s) => s.ready);
  const shared = domains.data?.sharedFrom ?? null;
  const choices: EmailFromChoice[] = [
    ...senders.map((s) => ({ address: s.address, label: s.displayName ? `${s.displayName} <${s.address}>` : s.address, sends: true })),
    ...mine.filter((m) => !senders.some((s) => s.address.toLowerCase() === m.address.toLowerCase())).map((m) => ({ address: m.address, label: t('conversations.composer.fromMailbox', { address: m.address }), sends: true })),
    ...(senders.length === 0 && shared ? [{ address: shared, label: t('conversations.composer.fromShared', { address: shared }), sends: false }] : []),
  ];
  const byMailbox = new Map(mine.map((m) => [m.id, m.address]));
  const answered = [...(thread ?? [])]
    .filter((m) => m.channel === 'email' && m.mailboxId !== null && byMailbox.has(m.mailboxId))
    .sort((a, b) => Date.parse(b.at) - Date.parse(a.at))[0];
  const fallback =
    (answered?.mailboxId ? byMailbox.get(answered.mailboxId) : undefined) ??
    senders.find((s) => s.isMyDefault)?.address ??
    senders.find((s) => s.isSubAccountDefault)?.address ??
    senders[0]?.address ??
    (senders.length === 0 ? shared : null);
  return { choices, fallback: fallback ?? null, loading: domains.loading || boxes.loading || allowed === undefined };
}

export function EmailFromSelect({ value, choices, loading, onChange, id, label, className }: { value: string | null; choices: readonly EmailFromChoice[]; loading: boolean; onChange: (address: string) => void; id?: string; label: string; className?: string }) {
  const { t } = useApp();
  return (
    <Select value={value ?? ''} disabled={choices.length < 2} onValueChange={onChange}>
      <SelectTrigger id={id} aria-label={label} aria-busy={loading} className={className} data-testid="sender-select">
        <SelectValue placeholder={loading ? '' : t('conversations.composer.noSender')} />
      </SelectTrigger>
      <SelectContent>
        {choices.map((c) => (
          <SelectItem key={c.address} value={c.address}>
            {c.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
