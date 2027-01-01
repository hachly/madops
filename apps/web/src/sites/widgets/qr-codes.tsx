// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Sheet, SheetContent, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Download, MoreHorizontal, QrCode } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { base64ToBlob, errorOf, saveBlob, useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { StatusBadge } from '../common.tsx';
import type { LinkItem } from '../types.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { usePagedList } from '../../shared/pages.tsx';
import { LinkField } from '../../shared/link-field.tsx';

interface Link extends LinkItem {
  destination: { url?: string } & Record<string, unknown>;
  style: { foreground: string; background: string; logo: boolean };
  expiresAt: string | null;
  fallbackUrl: string | null;
}

const LINK_READS = ['links.list', 'links.get', 'links.stats'];

const HEX = /^#[0-9a-f]{6}$/i;

export function QrCodes({ creating, onCloseCreate }: { creating: boolean; onCloseCreate: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const [opened, setOpened] = useState<string | null>(null);
  const list = usePagedList('links.list', { kind: 'qr', limit: 200 });
  return (
    <>
      {list.error && !list.data ? <ReadNotice title={t('sites.list.readError')} error={list.error} /> : null}
      {list.loading ? <Skeleton className="h-row w-full" /> : null}
      {list.data && list.data.links.length === 0 ? <EmptyState icon={QrCode} title={t('sites.qr.empty')} /> : null}
      {list.data && list.data.links.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('sites.types.qr-code')}>
            <TableHeader>
              <tr>
                <TableHead>{t('sites.list.name')}</TableHead>
                <TableHead className="w-px whitespace-nowrap">{t('sites.list.status')}</TableHead>
                <TableHead className="hidden md:table-cell">{t('sites.qr.leadsTo')}</TableHead>
                <TableHead className="hidden sm:table-cell">{t('sites.qr.created')}</TableHead>
                <TableHead>
                  <span className="sr-only">{t('sites.list.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {list.data.links.map((link) => (
                <TableRow key={link.id} data-testid="qr-row">
                  <TableCell className="max-w-0 md:max-w-none">
                    <button type="button" className="block w-full truncate text-start text-body-medium text-text hover:underline" onClick={() => setOpened(link.id)} data-testid="qr-open">
                      {link.name}
                    </button>
                  </TableCell>
                  <TableCell className="w-px whitespace-nowrap">
                    <StatusBadge status={link.status === 'active' ? 'active' : 'off'} />
                  </TableCell>
                  <TableCell className="hidden max-w-0 md:table-cell">
                    <Mono className="block truncate text-mono-meta text-text-secondary">{link.target}</Mono>
                  </TableCell>
                  <TableCell className="hidden sm:table-cell">
                    <Mono className="text-mono-meta">{format.date(new Date(link.createdAt))}</Mono>
                  </TableCell>
                  <TableCell className="w-10">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('sites.list.projectActions', { name: link.name })} data-testid="qr-actions">
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => setOpened(link.id)}>{t('sites.list.open')}</MenuItem>
                        <MenuSeparator />
                        <MenuItem className="text-danger" onSelect={() => void act({ tool: 'links.update', input: { id: link.id, delete: true }, done: () => t('sites.qr.deleted', { name: link.name }), refresh: LINK_READS })} data-testid="qr-delete">
                          {t('sites.list.delete')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      {list.pager}
      <NewQrDialog open={creating} onClose={onCloseCreate} onMade={(id) => setOpened(id)} />
      <Sheet open={opened !== null} onOpenChange={(next) => (next ? null : setOpened(null))}>
        <SheetContent title={t('sites.type.qr-code')} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="qr-sheet">
          {opened ? <QrDetail key={opened} id={opened} /> : null}
        </SheetContent>
      </Sheet>
    </>
  );
}

function NewQrDialog({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState('');
  const [url, setUrl] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setName('');
      setUrl('');
      setError(null);
    }
  }
  const submit = async () => {
    const made = await act({
      tool: 'links.create',
      input: { kind: 'qr', name: name.trim(), destination: { url: url.trim() } },
      done: () => t('sites.qr.made', { name: name.trim() }),
      refresh: LINK_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (made?.link) {
      onClose();
      onMade(made.link.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.qr.new')} closeLabel={t('shell.close')} data-testid="qr-create-dialog">
        <form
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim() && url.trim()) void submit();
          }}
        >
          {error ? <Notice tone="danger" title={t('sites.create.refused')} description={error.message} /> : null}
          <FieldRow label={t('sites.create.name')} htmlFor="qr-name">
            <Input id="qr-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="qr-name" />
          </FieldRow>
          <FieldRow label={t('sites.qr.leadsTo')} htmlFor="qr-url">
            <LinkField id="qr-url" label={t('sites.qr.leadsTo')} value={url} onChange={setUrl} placeholder={t('sites.create.importPlaceholder')} testId="qr-url" />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={t('sites.create.submit')} disabled={!name.trim() || !url.trim()} testId="qr-create-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

function QrDetail({ id }: { id: string }) {
  const { t } = useApp();
  const link = useToolQuery('links.get', { id });
  if (link.error) return <ReadNotice title={t('sites.list.readError')} error={link.error} />;
  if (!link.data) return <Skeleton className="h-row w-full" />;
  return <QrForm key={link.data.id} link={link.data} />;
}

function QrForm({ link }: { link: Link }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const [name, setName] = useState(link.name);
  const leadsTo = link.destination.url ?? link.target;
  const [url, setUrl] = useState(leadsTo);
  const [foreground, setForeground] = useState(link.style.foreground);
  const [background, setBackground] = useState(link.style.background);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [range] = useState(() => {
    const to = Date.now();
    return { from: new Date(to - 30 * 86_400_000).toISOString(), to: new Date(to).toISOString() };
  });
  const stats = useToolQuery('links.stats', { id: link.id, ...range });
  const preview = useToolQuery('links.qr.render', { id: link.id, format: 'svg' });
  const download = async (kind: 'png' | 'svg' | 'pdf') => {
    try {
      const out = await api.call('links.qr.render', { id: link.id, format: kind });
      saveBlob(base64ToBlob(out.contentBase64, out.contentType), `${link.name}.${kind}`);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const save = async () => {
    const done = await act({
      tool: 'links.update',
      input: { id: link.id, name: name.trim(), ...(url.trim() !== leadsTo ? { destination: { url: url.trim() } } : {}), style: { foreground, background } },
      done: () => t('sites.qr.saved'),
      refresh: [...LINK_READS, 'links.qr.render'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done) setError(null);
  };
  return (
    <div className="flex flex-col gap-4" data-testid="qr-form">
      {preview.data ? <img src={`data:${preview.data.contentType};base64,${preview.data.contentBase64}`} alt={t('sites.qr.codeFor', { name: link.name })} className="size-48 self-center rounded-md border border-border bg-surface" data-testid="qr-image" /> : <Skeleton className="size-48 self-center" />}
      <div className="flex flex-wrap justify-center gap-2">
        {(['png', 'svg', 'pdf'] as const).map((kind) => (
          <Button key={kind} size="sm" onClick={() => void download(kind)} data-testid={`qr-download-${kind}`}>
            <Icon icon={Download} size="sm" />
            {kind.toUpperCase()}
          </Button>
        ))}
      </div>
      <div className="grid grid-cols-3 gap-2">
        <Stat label={t('sites.qr.scans')} value={stats.data ? format.number(stats.data.scans) : '—'} loading={!stats.data && !stats.error} />
        <Stat label={t('sites.qr.clicks')} value={stats.data ? format.number(stats.data.clicks) : '—'} loading={!stats.data && !stats.error} />
        <Stat label={t('sites.qr.people')} value={stats.data ? format.number(stats.data.scanners) : '—'} loading={!stats.data && !stats.error} />
      </div>
      <p className="text-small text-text-muted">{t('sites.qr.last30')}</p>
      <Card title={t('sites.qr.settings')}>
        <form
          className="flex flex-col gap-1 p-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
          <FieldRow label={t('sites.create.name')} htmlFor="qr-edit-name">
            <Input id="qr-edit-name" value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sites.qr.leadsTo')} htmlFor="qr-edit-url">
            <LinkField id="qr-edit-url" label={t('sites.qr.leadsTo')} value={url} onChange={setUrl} placeholder={link.target} testId="qr-edit-url" />
          </FieldRow>
          <FieldRow label={t('sites.qr.foreground')} htmlFor="qr-fg">
            <div className="flex items-center gap-2">
              {HEX.test(foreground) ? <input type="color" aria-label={t('sites.qr.foreground')} value={foreground} onChange={(e) => setForeground(e.target.value)} className="size-control shrink-0 cursor-pointer rounded-md border border-border bg-surface" /> : null}
              <Input id="qr-fg" className="font-mono" value={foreground} onChange={(e) => setForeground(e.target.value)} />
            </div>
          </FieldRow>
          <FieldRow label={t('sites.qr.background')} htmlFor="qr-bg">
            <div className="flex items-center gap-2">
              {HEX.test(background) ? <input type="color" aria-label={t('sites.qr.background')} value={background} onChange={(e) => setBackground(e.target.value)} className="size-control shrink-0 cursor-pointer rounded-md border border-border bg-surface" /> : null}
              <Input id="qr-bg" className="font-mono" value={background} onChange={(e) => setBackground(e.target.value)} />
            </div>
          </FieldRow>
          <div className="flex justify-end pt-2">
            <Button variant="primary" type="submit" data-testid="qr-save">
              {t('records.save')}
            </Button>
          </div>
        </form>
      </Card>
      <p className="break-all text-small text-text-muted">
        {t('sites.qr.shortLink')} <Mono className="text-mono-meta">{link.shortUrl}</Mono>
      </p>
    </div>
  );
}
