// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, Skeleton, Tabs, TabsContent, TabsList, TabsTrigger, Textarea } from '@mados/ui';
import { Copy, Download, ExternalLink, QrCode } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { base64ToBlob, errorOf, saveBlob } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { useSettingsChange } from '../../settings/access.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { CustomLinkField, bookingLink, customSlugInput } from './custom-link.tsx';
import { REFRESH, pageUrl } from './parts.tsx';
import type { CalendarRow, OneTimeLink } from './types.ts';

export type ShareTab = 'link' | 'one-time' | 'embed' | 'qr';

export function useCopy(): (text: string) => void {
  const { t } = useApp();
  const toast = useToast();
  return (text) =>
    void navigator.clipboard.writeText(text).then(
      () => toast({ message: t('calendars.extras.copied') }),
      () => toast({ message: text }),
    );
}

export function embedCode(url: string, title: string): string {
  const safe = title.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;');
  return `<iframe src="${url}?embed=1" title="${safe}" style="width:100%;min-height:640px;border:0"></iframe>`;
}

export function ShareDialog({ cal, tab, onTab, onClose }: { cal: CalendarRow | null; tab: ShareTab; onTab: (tab: ShareTab) => void; onClose: () => void }) {
  const { t } = useApp();
  return (
    <Dialog open={cal !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('calendars.share.title', { name: cal?.name ?? '' })} closeLabel={t('shell.close')} data-testid="calendar-share-dialog">
        {cal ? (
          <Tabs value={tab} onValueChange={(v) => onTab(v as ShareTab)}>
            <TabsList aria-label={t('calendars.share.tabs')}>
              <TabsTrigger value="link" data-testid="share-tab-link">
                {t('calendars.share.link')}
              </TabsTrigger>
              <TabsTrigger value="one-time" data-testid="share-tab-one-time">
                {t('calendars.share.oneTime')}
              </TabsTrigger>
              <TabsTrigger value="embed" data-testid="share-tab-embed">
                {t('calendars.share.embed')}
              </TabsTrigger>
              <TabsTrigger value="qr" data-testid="share-tab-qr">
                {t('calendars.share.qr')}
              </TabsTrigger>
            </TabsList>
            <TabsContent value="link" className="pt-4">
              <SchedulingLink cal={cal} />
            </TabsContent>
            <TabsContent value="one-time" className="pt-4">
              <OneTimeLinkForm key={cal.id} cal={cal} />
            </TabsContent>
            <TabsContent value="embed" className="pt-4">
              <Embed cal={cal} />
            </TabsContent>
            <TabsContent value="qr" className="pt-4">
              <QrCodePanel cal={cal} />
            </TabsContent>
          </Tabs>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

function AddressRow({ id, url, testId }: { id: string; url: string; testId: string }) {
  const { t } = useApp();
  const copy = useCopy();
  return (
    <div className="flex gap-2">
      <Input id={id} readOnly value={url} className="font-mono text-mono-small" data-testid={testId} />
      <Button size="icon" variant="secondary" aria-label={t('calendars.settings.copyLink')} onClick={() => copy(url)}>
        <Icon icon={Copy} size="sm" />
      </Button>
      <Button asChild size="icon" variant="secondary" aria-label={t('calendars.settings.openPage')}>
        <a href={url} target="_blank" rel="noreferrer">
          <Icon icon={ExternalLink} size="sm" />
        </a>
      </Button>
    </div>
  );
}

function SchedulingLink({ cal }: { cal: CalendarRow }) {
  const { t } = useApp();
  const readable = cal.customSlug ? bookingLink(cal) : null;
  return (
    <div className="flex flex-col gap-3">
      {readable ? (
        <FieldRow label={t('calendars.share.schedulingLink')} htmlFor="share-custom-url">
          <AddressRow id="share-custom-url" url={pageUrl(readable)} testId="share-custom-link-url" />
        </FieldRow>
      ) : null}
      <FieldRow label={t(readable ? 'calendars.editor.basics.permanentLink' : 'calendars.share.schedulingLink')} htmlFor="share-link">
        <AddressRow id="share-link" url={pageUrl(cal.link)} testId="share-link-url" />
      </FieldRow>
      <CustomLinkForm key={`${cal.id}:${cal.customSlug ?? ''}`} cal={cal} />
    </div>
  );
}

function CustomLinkForm({ cal }: { cal: CalendarRow }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [typed, setTyped] = useState(cal.customSlug ?? '');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const saved = cal.customSlug ?? null;
  const wanted = customSlugInput(typed);
  const save = async () => {
    setError(null);
    setBusy(true);
    await change({
      tool: 'calendars.update',
      input: { id: cal.id, customSlug: wanted },
      manage: true,
      done: () => t('calendars.settings.saved', { name: cal.name }),
      refresh: [...REFRESH, 'calendars.pages.get'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
  };
  return (
    <form
      className="flex flex-col gap-3 border-t border-border pt-3"
      data-testid="share-custom-link"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <CustomLinkField id="share-custom-link" value={typed} onChange={setTyped} error={error ? (error.fieldMessage('customSlug') ?? error.message) : null} />
      <Button type="submit" size="sm" variant="secondary" className="self-end" disabled={busy || wanted === saved} data-testid="share-custom-link-save">
        {t('calendars.customLink.save')}
      </Button>
    </form>
  );
}

export function OneTimeLinkForm({ cal }: { cal: CalendarRow }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const copy = useCopy();
  const [contactId, setContactId] = useState<string | null>(null);
  const [until, setUntil] = useState('');
  const [made, setMade] = useState<OneTimeLink | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setError(null);
    setBusy(true);
    const result = await change({
      tool: 'calendars.links.create',
      input: { calendarId: cal.id, ...(contactId ? { contactId } : {}), ...(until ? { expiresAt: new Date(`${until}T23:59:59`).toISOString() } : {}) },
      manage: false,
      done: () => t('calendars.extras.linkMade'),
      refresh: REFRESH,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) {
      setMade(result.value);
      copy(pageUrl(result.value.url));
    }
  };
  if (made) {
    return (
      <div className="flex flex-col gap-3" data-testid="one-time-link-ready">
        <div className="flex items-center gap-2 border-y border-border py-3">
          <Mono className="min-w-0 flex-1 truncate" data-testid="one-time-link-url">
            {pageUrl(made.url)}
          </Mono>
          <Button size="sm" onClick={() => copy(pageUrl(made.url))}>
            <Icon icon={Copy} size="sm" />
            {t('calendars.extras.copy')}
          </Button>
        </div>
        <Button variant="secondary" className="self-start" onClick={() => setMade(null)} data-testid="one-time-link-again">
          {t('calendars.share.another')}
        </Button>
      </div>
    );
  }
  return (
    <form
      className="flex flex-col gap-3"
      data-testid="one-time-link"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
      <FieldRow label={t('calendars.extras.forContact')} htmlFor="one-time-contact">
        <RecordPicker id="one-time-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('calendars.extras.forContact')} clearable />
      </FieldRow>
      <FieldRow label={t('calendars.extras.until')} htmlFor="one-time-until">
        <Input id="one-time-until" type="date" value={until} onChange={(e) => setUntil(e.target.value)} />
      </FieldRow>
      <Button variant="primary" type="submit" className="self-end" disabled={busy} data-testid="one-time-link-submit">
        {t('calendars.extras.makeLink')}
      </Button>
    </form>
  );
}

function Embed({ cal }: { cal: CalendarRow }) {
  const { t } = useApp();
  const copy = useCopy();
  const code = embedCode(pageUrl(cal.link), cal.name);
  return (
    <div className="flex flex-col gap-3">
      <FieldRow label={t('calendars.share.embedCode')} htmlFor="share-embed">
        <Textarea id="share-embed" readOnly value={code} className="font-code text-mono-small" rows={4} data-testid="share-embed-code" />
      </FieldRow>
      <Button variant="secondary" className="self-start" onClick={() => copy(code)} data-testid="share-embed-copy">
        <Icon icon={Copy} size="sm" />
        {t('calendars.share.copyCode')}
      </Button>
    </div>
  );
}

function QrCodePanel({ cal }: { cal: CalendarRow }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const url = pageUrl(cal.link);
  const links = useToolQuery('links.list', { kind: 'qr', limit: 200 });
  const found = links.data?.links.find((l) => l.target === url || ('url' in l.destination && l.destination.url === url)) ?? null;
  const [madeId, setMadeId] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const id = found?.id ?? madeId;
  const preview = useToolQuery('links.qr.render', id === null ? null : { id, format: 'svg' });
  const make = async () => {
    setError(null);
    const result = await change({
      tool: 'links.create',
      input: { kind: 'qr', name: cal.name, destination: { url } },
      manage: false,
      done: () => t('calendars.share.qrMade'),
      refresh: ['links.list'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (result.ok && result.value.link) setMadeId(result.value.link.id);
  };
  const download = async (format: 'png' | 'svg') => {
    if (id === null) return;
    try {
      const out = await api.call('links.qr.render', { id, format });
      saveBlob(base64ToBlob(out.contentBase64, out.contentType), `${cal.name}.${format}`);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  if (links.error) return <Notice tone="danger" title={t('calendars.share.qrError')} description={links.error.message} />;
  if (!links.data) return <Skeleton className="size-48 self-center" />;
  if (id === null) {
    return (
      <div className="flex flex-col items-start gap-3">
        {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
        <Button variant="primary" onClick={() => void make()} data-testid="share-qr-make">
          <Icon icon={QrCode} size="sm" />
          {t('calendars.share.qrMake')}
        </Button>
      </div>
    );
  }
  return (
    <div className="flex flex-col items-center gap-3">
      {preview.data ? (
        <img src={`data:${preview.data.contentType};base64,${preview.data.contentBase64}`} alt={t('calendars.share.qrFor', { name: cal.name })} className="size-48 rounded-md border border-border bg-surface" data-testid="share-qr-image" />
      ) : (
        <Skeleton className="size-48" />
      )}
      <div className="flex gap-2">
        {(['png', 'svg'] as const).map((format) => (
          <Button key={format} size="sm" variant="secondary" onClick={() => void download(format)} data-testid={`share-qr-${format}`}>
            <Icon icon={Download} size="sm" />
            {t(format === 'png' ? 'calendars.share.downloadPng' : 'calendars.share.downloadSvg')}
          </Button>
        ))}
      </div>
    </div>
  );
}
