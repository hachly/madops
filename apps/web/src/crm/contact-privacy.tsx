// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Dialog, DialogContent, Icon, Label, MenuItem, Notice, Switch } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { Download, Eraser } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { channelText } from '../conversations/types.ts';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';
import { useToast } from '../shell/toasts.tsx';

const messageOf = (caught: unknown) => (caught instanceof Error ? caught.message : String(caught));

export const DND_CHANNELS = ['sms', 'email', 'calls', 'whatsapp', 'social'] as const;
type DndChannel = (typeof DND_CHANNELS)[number];

const channelWord = (channel: string): MessageKey => `crm.dnd.channel.${channel}` as MessageKey;

const HOW: Partial<Record<string, MessageKey>> = {
  complaint: 'crm.consent.how.complaint',
  'unsubscribe-link': 'crm.consent.how.unsubscribeLink',
  preferences: 'crm.consent.how.preferences',
  keyword: 'crm.consent.how.keyword',
  carrier: 'crm.consent.how.carrier',
  import: 'crm.consent.how.import',
};

function OptedOut({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const ledger = useToolQuery('consent.list', { contactId, limit: 1 });
  const seen = new Set<string>();
  const withdrawn = (ledger.data?.states ?? []).filter((s) => {
    const key = `${s.channel}|${s.purpose}`;
    if (s.status !== 'withdrawn' || seen.has(key)) return false;
    seen.add(key);
    return true;
  });
  if (!withdrawn.length) return null;
  const purposeOf = (purpose: string) =>
    purpose === 'marketing' ? t('crm.consent.purpose.marketing') : t('crm.consent.purpose.informational', { name: purpose.replace(/^informational:/, '').replace(/-/g, ' ') });
  return (
    <div className="flex flex-col gap-1 border-t border-border pt-2" data-testid="contact-opted-out">
      <p className="text-body-medium text-text">{t('crm.consent.optedOut')}</p>
      <ul className="flex flex-col gap-1">
        {withdrawn.map((s) => (
          <li key={`${s.channel}|${s.purpose}`} className="text-small text-text-secondary" data-testid="contact-opt-out" data-channel={s.channel}>
            {t('crm.consent.line', { channel: t(channelText(s.channel)), purpose: purposeOf(s.purpose), how: t(HOW[s.source] ?? 'crm.consent.how.other'), date: format.date(new Date(s.since)) })}
          </li>
        ))}
      </ul>
    </div>
  );
}

export function DndCard({ row, name, onChanged }: { row: RecordRow; name: string; onChanged: () => void }) {
  const { t, format } = useApp();
  const change = useChange();
  const { may, probe } = useMay(['contacts.dnd.set', 'consent.list'], { failedIsNone: true });
  const canSet = mayShow(may, 'contacts.dnd.set');
  const [optOuts, setOptOuts] = useState<string[]>([]);
  const [answered, setAnswered] = useState<{ dnd: string[]; version: unknown } | null>(null);
  const [busy, setBusy] = useState(false);
  const fromRow = Array.isArray(row['dnd']) ? (row['dnd'] as string[]) : [];
  const on = new Set(answered !== null && answered.version === row['version'] ? answered.dnd : fromRow);
  const all = DND_CHANNELS.every((c) => on.has(c));

  const set = (channels: readonly DndChannel[] | 'all', next: boolean) => {
    const named = format.list((channels === 'all' ? DND_CHANNELS : channels).map((c) => t(channelWord(c))));
    setBusy(true);
    void change({
      tool: 'contacts.dnd.set',
      input: { id: row.id, channels: channels === 'all' ? 'all' : [...channels], on: next },
      done: next ? t('crm.dnd.on', { channels: named }) : t('crm.dnd.off', { channels: named }),
      after: (answer) => {
        setOptOuts(answer?.optOuts.map((o) => o.channel) ?? []);
        setAnswered(answer ? { dnd: answer.dnd, version: row['version'] } : null);
        onChanged();
      },
    }).finally(() => setBusy(false));
  };

  return (
    <Card data-testid="dnd-card" aria-busy={busy}>
      {probe}
      <div className="flex flex-col gap-1 p-3">
        <div className="flex min-h-control items-center justify-between gap-3">
          <Label htmlFor="dnd-all" className="text-body-medium text-text">
            {t('crm.dnd.all')}
          </Label>
          {canSet ? (
            <Switch id="dnd-all" checked={all} disabled={busy} onCheckedChange={(next) => set('all', next)} data-testid="dnd-all" />
          ) : <span>{t(all ? 'records.value.yes' : 'records.value.no')}</span>}
        </div>
        {DND_CHANNELS.map((channel) => (
          <div key={channel} className="flex min-h-control items-center justify-between gap-3">
            <Label htmlFor={`dnd-${channel}`} className="text-body text-text-secondary">
              {t(channelWord(channel))}
            </Label>
            {canSet ? (
              <Switch id={`dnd-${channel}`} checked={on.has(channel)} disabled={busy} onCheckedChange={(next) => set([channel], next)} data-testid={`dnd-${channel}`} />
            ) : <span>{t(on.has(channel) ? 'records.value.yes' : 'records.value.no')}</span>}
          </div>
        ))}
        {mayShow(may, 'consent.list') ? <OptedOut contactId={row.id} /> : null}
        {optOuts.length ? (
          <Notice tone="info" data-testid="dnd-opt-outs" title={t('crm.dnd.optOutsStay', { name, channels: format.list(optOuts.map((c) => t(channelWord(c)))) })} />
        ) : null}
      </div>
    </Card>
  );
}

export function PrivacyMenuItems({ row, canExport, onErase }: { row: RecordRow; canExport: boolean; onErase: (() => void) | null }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const exportData = async () => {
    try {
      const { data } = await api.change('contacts.export-data', { id: row.id });
      const link = await api.call('records.files.link', { fileId: data.fileId });
      window.open(link.url, '_blank', 'noopener');
      toast({ message: t('crm.privacy.exported') });
    } catch (caught) {
      toast({ message: messageOf(caught), tone: 'danger' });
    }
  };
  return (
    <>
      {canExport ? (
        <MenuItem onSelect={() => void exportData()} data-testid="contact-export-data">
          <Icon icon={Download} size="sm" />
          {t('crm.privacy.export')}
        </MenuItem>
      ) : null}
      {onErase ? (
        <MenuItem className="text-danger" onSelect={onErase} data-testid="contact-erase">
          <Icon icon={Eraser} size="sm" />
          {t('crm.privacy.erase')}
        </MenuItem>
      ) : null}
    </>
  );
}

export function EraseDialog({ contact, subAccountId, onClose, onErased }: { contact: { id: string; name: string } | null; subAccountId: string; onClose: () => void; onErased?: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const erase = async () => {
    if (!contact) return;
    setBusy(true);
    setError(null);
    try {
      await api.change('contacts.erase', { id: contact.id });
      api.cache.invalidate('contacts.list', 'contacts.get');
      toast({ message: t('crm.privacy.erased', { name: contact.name }) });
      onClose();
      if (onErased) onErased();
      else void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId, module: 'contacts' } });
    } catch (caught) {
      setError(messageOf(caught));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={contact !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('crm.privacy.eraseTitle', { name: contact?.name ?? '' })} description={t('crm.privacy.eraseDescription')} closeLabel={t('shell.close')} data-testid="erase-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void erase()} data-testid="erase-confirm">
              {t('crm.privacy.eraseConfirm')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
