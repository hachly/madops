// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { BarChart3, Copy, Link2, Pencil, Plus, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { DateTimeInput } from '../shared/date-input.tsx';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { ReadState, useAct } from '../money/common.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { useToast } from '../shell/toasts.tsx';
import { CopyLine, StatusBadge, useZone } from './common.tsx';
import { usePagedList } from '../shared/pages.tsx';
import { LinkField } from '../shared/link-field.tsx';

type Link = ToolOutput<'links.list'>['links'][number];

const urlOf = (link: Link) => ('url' in link.destination ? link.destination.url : '');

const READS = ['links.list', 'links.get', 'links.stats'];

export function TriggerLinks() {
  const { t, format } = useApp();
  const act = useAct();
  const toast = useToast();
  const list = usePagedList('links.list', { kind: 'trigger', limit: 200 });
  const [editing, setEditing] = useState<Link | 'new' | null>(null);
  const [stats, setStats] = useState<Link | null>(null);
  return (
    <div className="flex flex-col gap-3" data-testid="trigger-links">
      <div className="flex justify-end">
        <Button variant="primary" onClick={() => setEditing('new')} data-testid="trigger-link-new">
          <Icon icon={Plus} size="sm" />
          {t('marketing.links.new')}
        </Button>
      </div>
      <ReadState query={list} empty={(d) => d.links.filter((l) => l.status !== 'deleted').length === 0} icon={Link2} emptyTitle={t('marketing.links.empty')} testId="trigger-links">
        {(d) => (
          <Table className="table-fixed max-md:min-w-160" data-testid="trigger-links-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('marketing.links.name')}</TableHead>
                <TableHead className="max-lg:hidden">{t('marketing.links.url')}</TableHead>
                <TableHead>{t('marketing.links.short')}</TableHead>
                <TableHead className="w-24">{t('marketing.col.status')}</TableHead>
                <TableHead className="w-36 max-lg:hidden">{t('marketing.links.made')}</TableHead>
                <TableHead className="w-40">
                  <span className="sr-only">{t('marketing.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.links
                .filter((l) => l.status !== 'deleted')
                .map((l) => (
                  <TableRow key={l.id} data-testid={`trigger-link-${l.name}`}>
                    <TableCell>{l.name}</TableCell>
                    <TableCell className="text-text-muted max-lg:hidden">{urlOf(l)}</TableCell>
                    <TableCell>
                      <Mono>{l.shortUrl}</Mono>
                    </TableCell>
                    <TableCell>
                      <StatusBadge status={l.status} />
                    </TableCell>
                    <TableCell className="max-lg:hidden">{format.date(new Date(l.createdAt))}</TableCell>
                    <TableCell className="text-end">
                      <Button size="icon-sm" variant="ghost" onClick={() => void navigator.clipboard.writeText(l.shortUrl).then(() => toast({ message: t('marketing.copied') }))} aria-label={t('marketing.links.copy')} title={t('marketing.links.copy')} data-testid="trigger-link-copy">
                        <Icon icon={Copy} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" onClick={() => setStats(l)} aria-label={t('marketing.links.stats')}>
                        <Icon icon={BarChart3} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" onClick={() => setEditing(l)} aria-label={t('marketing.links.edit')}>
                        <Icon icon={Pencil} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" onClick={() => void act({ tool: 'links.update', input: { id: l.id, delete: true }, done: () => t('marketing.links.deleted'), refresh: READS })} aria-label={t('marketing.links.delete')}>
                        <Icon icon={Trash2} size="sm" />
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      {list.pager}
      <LinkDialog link={editing} onClose={() => setEditing(null)} />
      <StatsDialog link={stats} onClose={() => setStats(null)} />
    </div>
  );
}

function LinkDialog({ link, onClose }: { link: Link | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const zone = useZone();
  const [name, setName] = useState('');
  const [url, setUrl] = useState('');
  const [expiresAt, setExpiresAt] = useState<string | null>(null);
  const [fallback, setFallback] = useState('');
  const [made, setMade] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (link === null) return;
    setMade(null);
    setError(null);
    setName(link === 'new' ? '' : link.name);
    setUrl(link === 'new' ? '' : urlOf(link));
    setExpiresAt(link === 'new' ? null : link.expiresAt);
    setFallback(link === 'new' ? '' : (link.fallbackUrl ?? ''));
  }, [link]);
  const save = async () => {
    const onError = (e: { message: string }) => {
      setError(e.message);
      return true;
    };
    if (link === 'new') {
      const out = await act({
        tool: 'links.create',
        input: { kind: 'trigger', name: name.trim(), destination: { url: url.trim() }, ...(expiresAt ? { expiresAt } : {}), ...(fallback.trim() ? { fallbackUrl: fallback.trim() } : {}) },
        done: () => t('marketing.links.made'),
        refresh: READS,
        onError,
      });
      if (out?.link) setMade(out.link.shortUrl);
      return;
    }
    if (!link) return;
    const out = await act({ tool: 'links.update', input: { id: link.id, name: name.trim(), destination: { url: url.trim() }, expiresAt, fallbackUrl: fallback.trim() || null }, done: () => t('marketing.links.saved'), refresh: READS, onError });
    if (out) onClose();
  };
  return (
    <Dialog open={link !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={link === 'new' ? t('marketing.links.new') : t('marketing.links.edit')} closeLabel={t('shell.close')} data-testid="trigger-link-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim() && url.trim()) void save();
          }}
        >
          {error ? <Notice tone="danger" title={error} /> : null}
          <FieldRow label={t('marketing.links.name')} htmlFor="link-name">
            <Input id="link-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="trigger-link-name" />
          </FieldRow>
          <FieldRow label={t('marketing.links.url')} htmlFor="link-url">
            <LinkField id="link-url" label={t('marketing.links.url')} value={url} onChange={setUrl} placeholder={t('marketing.post.linkPlaceholder')} testId="trigger-link-url" />
          </FieldRow>
          <div className="grid gap-4 sm:grid-cols-2">
            <FieldRow label={t('marketing.links.expires')} htmlFor="link-expires">
              <DateTimeInput id="link-expires" zone={zone} value={expiresAt} onChange={setExpiresAt} />
            </FieldRow>
            <FieldRow label={t('marketing.links.fallback')} htmlFor="link-fallback">
              <Input id="link-fallback" type="url" value={fallback} onChange={(e) => setFallback(e.target.value)} />
            </FieldRow>
          </div>
          {made ? (
            <>
              <CopyLine value={made} testId="trigger-link-short" />
              <CreateFooter onCancel={onClose} action={t('create.done')} onAction={onClose} testId="trigger-link-done" />
            </>
          ) : (
            <CreateFooter onCancel={onClose} action={link === 'new' ? t('create.submit') : t('create.save')} disabled={!name.trim() || !url.trim()} testId="trigger-link-save" />
          )}
        </form>
      </DialogContent>
    </Dialog>
  );
}

function StatsDialog({ link, onClose }: { link: Link | null; onClose: () => void }) {
  const { t, format } = useApp();
  const [to] = useState(() => new Date().toISOString());
  const from = new Date(Date.parse(to) - 30 * 86_400_000).toISOString();
  const stats = useToolQuery('links.stats', link ? { id: link.id, from, to, by: ['day'] } : null);
  return (
    <Dialog open={link !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.links.statsOf', { name: link?.name ?? '' })} description={t('marketing.links.statsPeriod')} closeLabel={t('shell.close')}>
        <ReadState query={stats} empty={() => false} icon={BarChart3} emptyTitle="">
          {(s) => (
            <div className="flex flex-col gap-3">
              <div className="grid grid-cols-3 gap-2">
                {(
                  [
                    ['marketing.links.clicks', s.clicks],
                    ['marketing.links.scans', s.scans],
                    ['marketing.links.scanners', s.scanners],
                  ] as const
                ).map(([label, n]) => (
                  <div key={label} className="rounded-md border border-border p-2">
                    <p className="text-small text-text-muted">{t(label)}</p>
                    <p className="font-mono text-mono text-text">{format.number(n)}</p>
                  </div>
                ))}
              </div>
              {s.rows.length ? (
                <ul className="flex flex-col">
                  {s.rows.map((r) => (
                    <li key={JSON.stringify(r.key)} className="flex justify-between border-b border-border py-1 text-body last:border-b-0">
                      <Mono>{r.key['day'] ?? ''}</Mono>
                      <Mono>{format.number(r.clicks + r.scans)}</Mono>
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
          )}
        </ReadState>
      </DialogContent>
    </Dialog>
  );
}
