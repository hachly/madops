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
  network: 'crm.consent.how.network',
  'cookie-banner': 'crm.consent.how.cookieBanner',
  'box-left-empty': 'crm.consent.how.boxLeftEmpty',
};

const SERVICE = 'informational:any-other';

const AD_TRACKING = 'informational:ad-tracking';

function OptedOut({ contactId, mayUndo, onUndone }: { contactId: string; mayUndo: boolean; onUndone: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const stopping = useToolQuery('consent.blocks.list', { contactId });
  const found = (stopping.data?.blocks ?? []).filter((b) => b.rule !== 'dnd');
  if (!found.length) return null;
  const same = (a: (typeof found)[number], b: (typeof found)[number]) => a === b || (Boolean(a.undo) && a.undo === b.undo && String(a.purposes) === String(b.purposes) && String(a.onlyAt) === String(b.onlyAt));
  const optOuts = found.filter((b, i) => found.findIndex((a) => same(a, b)) === i).map((b) => ({ ...b, channels: found.filter((a) => same(b, a)).map((a) => a.channel) }));
  const undo = async (entryId: string) => {
    setBusy(true);
    try {
      const { data } = await api.change('consent.opt-outs.undo', { contactId, entryId });
      api.cache.invalidate('consent.blocks.list');
      if (data.undone > 0) toast({ message: t('crm.consent.undone') });
      onUndone();
    } catch (caught) {
      toast({ message: messageOf(caught), tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  const purposeOf = (purpose: string) => {
    if (purpose === 'marketing') return t('crm.consent.purpose.marketing');
    if (purpose === AD_TRACKING) return t('crm.consent.purpose.adTracking');
    return purpose === SERVICE ? t('crm.consent.purpose.service') : t('crm.consent.purpose.informational', { name: purpose.replace(/^informational:/, '').replace(/-/g, ' ') });
  };
  const stops = (b: (typeof optOuts)[number]) => {
    if (b.aiOnly) return t('crm.consent.purpose.ai');
    return b.every ? t('crm.consent.purpose.every') : format.list(b.purposes.map(purposeOf));
  };
  return (
    <div className="flex flex-col gap-1 border-t border-border pt-2" data-testid="contact-opted-out">
      <p className="text-body-medium text-text">{t('crm.consent.optedOut')}</p>
      <ul className="flex flex-col gap-1">
        {optOuts.map((b, i) => {
          const words = { channel: format.list([...new Set(b.channels.map((c) => t(channelText(c))))]), purpose: stops(b), how: t(HOW[b.source ?? ''] ?? 'crm.consent.how.other'), date: b.since ? format.date(new Date(b.since)) : '' };
          const lift = b.undo;
          const address = b.onlyAt?.length === 0 ? t('crm.consent.someAddresses') : format.list(b.onlyAt ?? []);
          return (
            <li key={i} className="text-small text-text-secondary" data-testid="contact-opt-out" data-channel={b.channel}>
              {address ? t('crm.consent.lineAt', { ...words, address }) : t('crm.consent.line', words)}
              {b.file ? <span className="block break-words">{b.file}</span> : null}
              {b.undoLifts ? <span className="block">{t('crm.consent.undoLifts')}</span> : null}
              {mayUndo && lift ? (
                <Button variant="secondary" size="sm" className="mt-1 block" disabled={busy} onClick={() => void undo(lift)} data-testid="contact-undo-opt-out">
                  {t('crm.consent.undo')}
                </Button>
              ) : null}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export function DndCard({ row, name, onChanged }: { row: RecordRow; name: string; onChanged: () => void }) {
  const { t, format } = useApp();
  const change = useChange();
  const { may, probe } = useMay(['contacts.dnd.set', 'consent.blocks.list', 'consent.opt-outs.undo'], { failedIsNone: true });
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
        {mayShow(may, 'consent.blocks.list') ? <OptedOut contactId={row.id} mayUndo={mayShow(may, 'consent.opt-outs.undo')} onUndone={() => { setOptOuts([]); onChanged(); }} /> : null}
        {optOuts.length ? (
          <Notice tone="info" data-testid="dnd-opt-outs" title={t('crm.dnd.optOutsStay', { name, channels: format.list(optOuts.map((c) => t(channelWord(c)))) })} />
        ) : null}
      </div>
    </Card>
  );
}

export function PrivacyMenuItems({ onExport, onErase }: { onExport: (() => void) | null; onErase: (() => void) | null }) {
  const { t } = useApp();
  return (
    <>
      {onExport ? (
        <MenuItem onSelect={onExport} data-testid="contact-export-data">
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

export function ExportDialog({ contact, onClose }: { contact: { id: string; name: string }; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [internalNotes, setInternalNotes] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const exportData = async () => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('contacts.export-data', { id: contact.id, internalNotes });
      const link = await api.call('records.files.link', { fileId: data.fileId });
      window.open(link.url, '_blank', 'noopener');
      toast({ message: t('crm.privacy.exported') });
      onClose();
    } catch (caught) {
      setError(messageOf(caught));
      setBusy(false);
    }
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('crm.privacy.exportTitle', { name: contact.name })} description={t('crm.privacy.exportDescription')} closeLabel={t('shell.close')} data-testid="export-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex min-h-control items-center justify-between gap-3">
            <Label htmlFor="export-internal-notes" className="text-body text-text">
              {t('crm.privacy.exportInternalNotes')}
            </Label>
            <Switch id="export-internal-notes" checked={internalNotes} disabled={busy} onCheckedChange={setInternalNotes} data-testid="export-internal-notes" />
          </div>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy} onClick={() => void exportData()} data-testid="export-confirm">
              {t('crm.privacy.export')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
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
