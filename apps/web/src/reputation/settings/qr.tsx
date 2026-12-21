// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Download, EllipsisVertical, Plus, QrCode } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { base64ToBlob, errorOf, saveBlob } from '../../money/common.tsx';
import { ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { Teaching } from '../parts.tsx';
import { SectionTitle } from './common.tsx';

type Code = ToolOutput<'review-qr.list'>['codes'][number];
const READS = ['review-qr.list', 'reputation.overview.get'];
const PAGE = 'page';
const FORMATS = ['png', 'svg', 'pdf'] as const;

export function ReviewsQr() {
  const { t } = useApp();
  const codes = useToolQuery('review-qr.list', {});
  const [editing, setEditing] = useState<Code | 'new' | null>(null);
  const create = (
    <Button variant="primary" onClick={() => setEditing('new')} data-testid="qr-create">
      <Icon icon={Plus} size="sm" />
      {t('reputation.qr.create')}
    </Button>
  );
  return (
    <div className="flex flex-col gap-6" data-testid="reputation-qr">
      <SectionTitle title={t('reputation.settings.section.qr')} actions={create} />
      <ReadOnlyNotice />
      {codes.data === undefined ? (
        <Skeleton className="h-40 w-full rounded-lg" />
      ) : codes.data.codes.length === 0 ? (
        <div>
          <Teaching
            icon={QrCode}
            title={t('reputation.qr.emptyTitle')}
            action={
              <Button variant="primary" onClick={() => setEditing('new')} data-testid="qr-empty-create">
                <Icon icon={Plus} size="sm" />
                {t('reputation.qr.new')}
              </Button>
            }
            testId="qr-empty"
          />
        </div>
      ) : (
        <>
          <ul className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3" data-testid="qr-list">
            {codes.data.codes.map((c) => (
              <QrCard key={c.id} code={c} onEdit={() => setEditing(c)} />
            ))}
          </ul>
        </>
      )}
      <QrDialog code={editing} onClose={() => setEditing(null)} />
    </div>
  );
}

function QrCard({ code, onEdit }: { code: Code; onEdit: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const preview = useToolQuery('review-qr.render', { id: code.id, format: 'svg' });
  const download = async (kind: (typeof FORMATS)[number]) => {
    try {
      const out = await api.call('review-qr.render', { id: code.id, format: kind });
      saveBlob(base64ToBlob(out.contentBase64, out.contentType), `${code.name}.${kind}`);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <li className="flex min-w-0 flex-col gap-3 rounded-lg border border-border bg-surface p-4" data-testid={`qr-${code.name}`}>
      <div className="flex items-start gap-2">
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-body-medium text-text">{code.name}</span>
          <span className="truncate text-small text-text-muted">{code.siteLabel ?? t('reputation.qr.toPage')}</span>
        </div>
        <Menu>
          <MenuTrigger asChild>
            <Button size="icon-sm" variant="ghost" aria-label={t('marketing.actions')} data-testid="qr-menu">
              <Icon icon={EllipsisVertical} size="sm" />
            </Button>
          </MenuTrigger>
          <MenuContent>
            <MenuItem onSelect={onEdit}>{t('reputation.qr.edit')}</MenuItem>
            {FORMATS.map((f) => (
              <MenuItem key={f} onSelect={() => void download(f)}>
                {t('reputation.qr.download', { format: f.toUpperCase() })}
              </MenuItem>
            ))}
            <MenuSeparator />
            <MenuItem className="text-danger" onSelect={() => void change({ tool: 'review-qr.delete', input: { id: code.id }, manage: true, done: () => t('reputation.qr.deleted'), refresh: READS })} data-testid="qr-delete">
              {t('reputation.qr.delete')}
            </MenuItem>
          </MenuContent>
        </Menu>
      </div>
      <div className="flex aspect-square w-full max-w-44 items-center justify-center self-center rounded-md border border-border bg-surface p-2">
        {preview.data ? <img src={`data:${preview.data.contentType};base64,${preview.data.contentBase64}`} alt={t('reputation.qr.alt', { name: code.name })} className="size-full" /> : <Skeleton className="size-full" />}
      </div>
      <div className="flex items-center justify-between gap-2 text-small text-text-secondary">
        <span data-testid="qr-scans">{t('reputation.qr.scans', { count: code.scans })}</span>
        <span className="text-text-muted">{format.date(new Date(code.createdAt))}</span>
      </div>
      <Button onClick={() => void download('png')} data-testid="qr-download">
        <Icon icon={Download} size="sm" />
        {t('reputation.qr.downloadPng')}
      </Button>
    </li>
  );
}

function QrDialog({ code, onClose }: { code: Code | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const sources = useToolQuery('review-sources.list', code === null ? null : {});
  const [name, setName] = useState('');
  const [site, setSite] = useState(PAGE);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (code === null) return;
    setName(code === 'new' ? '' : code.name);
    setSite(code === 'new' || code.sourceId === null ? PAGE : code.sourceId);
    setError(null);
  }, [code]);
  const onError = (e: { message: string }) => {
    setError(e.message);
    return true;
  };
  const save = async () => {
    const result =
      code === 'new'
        ? await change({ tool: 'review-qr.create', input: { name: name.trim(), ...(site !== PAGE ? { sourceId: site } : {}) }, manage: true, done: () => t('reputation.qr.created'), refresh: READS, onError })
        : code
          ? await change({ tool: 'review-qr.update', input: { id: code.id, name: name.trim(), sourceId: site === PAGE ? null : site }, manage: true, done: () => t('reputation.settings.saved'), refresh: READS, onError })
          : null;
    if (result?.ok) onClose();
  };
  return (
    <Dialog open={code !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={code === 'new' ? t('reputation.qr.create') : t('reputation.qr.edit')} closeLabel={t('shell.close')} data-testid="qr-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          <Label htmlFor="qr-name">{t('reputation.qr.name')}</Label>
          <Input id="qr-name" value={name} maxLength={100} placeholder={t('reputation.qr.nameHint')} onChange={(e) => setName(e.target.value)} data-testid="qr-name" />
          <Label htmlFor="qr-site">{t('reputation.qr.opens')}</Label>
          <Select value={site} onValueChange={setSite}>
            <SelectTrigger id="qr-site" data-testid="qr-site">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={PAGE}>{t('reputation.qr.toPage')}</SelectItem>
              {(sources.data?.sources ?? [])
                .filter((s) => s.status === 'connected')
                .map((s) => (
                  <SelectItem key={s.id} value={s.id}>
                    {s.siteLabel} · {s.name}
                  </SelectItem>
                ))}
            </SelectContent>
          </Select>
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!name.trim()} data-testid="qr-save">
              {t('reputation.settings.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
