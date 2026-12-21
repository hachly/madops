// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, Dialog, DialogContent, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Send } from 'lucide-react';
import { useCallback, useRef, useState, type ReactNode } from 'react';
import { AppLink } from '../../account/parts.tsx';
import { useApi } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { contactName } from '../common.tsx';

export interface Address {
  value: string;
  primary: boolean;
}

export type SendChannel = 'email' | 'sms';

export const primaryOf = (addresses: readonly Address[]): string | null => addresses.find((a) => a.primary)?.value ?? addresses[0]?.value ?? null;

const shown = (channel: SendChannel, address: string): string => (channel === 'sms' ? displayPhone(address) : address);

export function AddressPick({ channel, addresses, value, onPick, label, testId }: { channel: SendChannel; addresses: readonly Address[]; value: string | null; onPick: (value: string) => void; label: string; testId: string }) {
  return (
    <Select value={value ?? primaryOf(addresses) ?? ''} onValueChange={onPick}>
      <SelectTrigger aria-label={label} data-testid={testId}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {addresses.map((a) => (
          <SelectItem key={a.value} value={a.value}>
            {shown(channel, a.value)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export function SendTo({ contactId, channel, name, addresses, value, onPick }: { contactId: string; channel: SendChannel; name: string | null; addresses: readonly Address[] | undefined; value: string | null; onPick: (value: string) => void }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const testId = `send-to-${channel}`;
  const by = t(channel === 'email' ? 'money.invoice.sendByEmail' : 'money.invoice.sendByText');
  const only = addresses?.length === 1 ? addresses[0] : undefined;
  const line =
    addresses === undefined ? null : addresses.length === 0 ? (
      <span className="text-small text-text-muted" data-testid={testId}>
        {t(channel === 'email' ? 'money.invoice.noEmail' : 'money.invoice.noPhone')}
        {subAccountId ? (
          <>
            {' · '}
            <AppLink href={`/s/${subAccountId}/contacts/${contactId}`} className="text-text-accent hover:underline">
              {t('money.invoice.addOnContact')}
            </AppLink>
          </>
        ) : null}
      </span>
    ) : only ? (
      <span className="truncate text-small text-text-secondary" data-testid={testId}>
        {t('money.invoice.sendTo', { address: shown(channel, only.value) })}
      </span>
    ) : (
      <AddressPick channel={channel} addresses={addresses} value={value} onPick={onPick} label={name === null ? by : t('money.invoice.sendTo', { address: name })} testId={testId} />
    );
  if (name === null) return line;
  return (
    <div className="flex min-w-0 flex-col gap-1" data-testid="send-to-recipient">
      <span className="truncate text-small-medium text-text">{name}</span>
      {line}
    </div>
  );
}

export interface EmailPick {
  contactId: string;
  email: string;
}

interface Asked {
  title: string;
  contactIds: readonly string[];
  made?: Readonly<Record<string, string | null>>;
  send: (to: EmailPick[]) => void;
}

type Listed = ToolOutput<'contacts.list'>['contacts'][number];

const sameEmail = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

export function useEmailPick(): { pick: (asked: Asked) => Promise<void>; picker: ReactNode } {
  const api = useApi();
  const { t } = useApp();
  const [open, setOpen] = useState<(Asked & { rows: ReadonlyMap<string, Listed> }) | null>(null);
  const [picked, setPicked] = useState<Readonly<Record<string, string>>>({});
  const asking = useRef(false);
  const pick = useCallback(
    async (asked: Asked) => {
      if (asking.current) return;
      asking.current = true;
      try {
        const ids = [...new Set(asked.contactIds)];
        if (ids.length === 0) return asked.send([]);
        const found = await api.call('contacts.list', { ids, limit: ids.length, count: false }).catch(() => null);
        const rows = new Map((found?.contacts ?? []).map((c) => [c.id, c]));
        if (![...rows.values()].some((c) => (c.emails?.length ?? 0) > 1)) return asked.send([]);
        setPicked({});
        setOpen({ ...asked, contactIds: ids, rows });
      } finally {
        asking.current = false;
      }
    },
    [api],
  );
  if (open === null) return { pick, picker: null };
  const several = open.contactIds.length > 1;
  const madeFor = (contactId: string): string | null => {
    const made = open.made?.[contactId];
    return (made && open.rows.get(contactId)?.emails?.find((a) => sameEmail(a.value, made))?.value) || null;
  };
  const send = () => {
    const to = open.contactIds.flatMap((contactId) => {
      const email = picked[contactId];
      return email ? [{ contactId, email }] : [];
    });
    setOpen(null);
    open.send(to);
  };
  const picker = (
    <Dialog open onOpenChange={(next) => (next ? null : setOpen(null))}>
      <DialogContent title={open.title} closeLabel={t('shell.close')} data-testid="send-pick-dialog">
        <div className="flex flex-col gap-3">
          {open.contactIds.map((contactId) => {
            const row = open.rows.get(contactId);
            return (
              <SendTo
                key={contactId}
                contactId={contactId}
                channel="email"
                name={several ? (row ? contactName(row) || t('shared.record.unnamed') : t('money.contactHidden')) : null}
                addresses={row?.emails}
                value={picked[contactId] ?? madeFor(contactId)}
                onPick={(value) => setPicked((now) => ({ ...now, [contactId]: value }))}
              />
            );
          })}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={() => setOpen(null)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" onClick={send} data-testid="send-pick-submit">
              <Icon icon={Send} size="sm" />
              {t('money.invoice.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
  return { pick, picker };
}
