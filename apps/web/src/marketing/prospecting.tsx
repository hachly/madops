// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, BulkBar, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Building2, Plus, Search, Star, Upload, UserPlus, X } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { errorOf, ReadState, useAct } from '../money/common.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { ImportDialog } from '../crm/import-dialog.tsx';
import { IfMay } from '../shared/may.tsx';
import { AddToCrmDialog } from './add-to-crm.tsx';
import { usePagedList } from '../shared/pages.tsx';

export interface Prospect {
  id: string;
  name: string;
  category: string | null;
  address: string | null;
  city: string | null;
  phone: string | null;
  email: string | null;
  website: string | null;
  rating: number | null;
  reviewCount: number | null;
  source: { kind: 'manual' | 'provider'; provider: string | null; ref: string | null };
  ownerId: string | null;
  tags: string[];
  version: number;
  createdAt: string;
}

interface Hit {
  ref: string;
  name: string;
  category: string | null;
  address: string | null;
  city: string | null;
  phone: string | null;
  email: string | null;
  website: string | null;
  rating: number | null;
  reviewCount: number;
  prospectId: string | null;
}

const importFields = ['name', 'category', 'address', 'city', 'phone', 'email', 'website'] as const;

export const PROSPECT_READS = ['prospects.list', 'prospects.get', 'prospects.audits.list', 'prospects.audits.get'] as const;

export interface ProspectingProps {
  category: string | undefined;
  city: string | undefined;
  set: (change: { category?: string | undefined; city?: string | undefined }) => void;
}

export function Prospecting({ category, city, set }: ProspectingProps) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const [finding, setFinding] = useState(false);
  const [adding, setAdding] = useState(false);
  const [importing, setImporting] = useState(false);
  const [typed, setTyped] = useState({ category: category ?? '', city: city ?? '' });
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [toCrm, setToCrm] = useState(false);
  const list = usePagedList('prospects.list', { ...(category ? { category } : {}), ...(city ? { city } : {}), limit: 100 });
  const shown = list.data?.prospects ?? [];
  const selected = shown.filter((p) => picked.has(p.id));
  const allPicked = shown.length > 0 && selected.length === shown.length;
  const toggle = (id: string) => setPicked((now) => (now.has(id) ? new Set([...now].filter((x) => x !== id)) : new Set([...now, id])));
  const open = (id: string) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/marketing/prospects/$prospectId', params: { subAccountId, prospectId: id } });
  };
  return (
    <div className="flex flex-col gap-3" data-testid="prospecting">
      {selected.length > 0 ? (
        <BulkBar
          data-testid="prospects-bulk-bar"
          aria-label={t('marketing.prospects.bulk')}
          label={t('marketing.prospects.selected', { count: format.number(selected.length) })}
          actions={
            <>
              <Button variant="ghost" size="sm" onClick={() => setToCrm(true)} data-testid="prospects-bulk-crm">
                <Icon icon={UserPlus} size="sm" />
                {t('marketing.prospects.crm.add')}
              </Button>
              <Button variant="ghost" size="icon-sm" aria-label={t('marketing.prospects.clearSelection')} onClick={() => setPicked(new Set())}>
                <Icon icon={X} size="sm" />
              </Button>
            </>
          }
        />
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <form
          role="search"
          className="flex flex-wrap items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            set({ category: typed.category.trim() || undefined, city: typed.city.trim() || undefined });
          }}
        >
          <Input className="w-44 max-md:flex-1" aria-label={t('marketing.prospects.category')} placeholder={t('marketing.prospects.category')} value={typed.category} onChange={(e) => setTyped({ ...typed, category: e.target.value })} data-testid="prospects-category" />
          <Input className="w-36 max-md:flex-1" aria-label={t('marketing.prospects.city')} placeholder={t('marketing.prospects.city')} value={typed.city} onChange={(e) => setTyped({ ...typed, city: e.target.value })} data-testid="prospects-city" />
          <Button type="submit" variant="ghost" aria-label={t('marketing.prospects.filter')}>
            <Icon icon={Search} size="sm" />
            <span className="max-md:sr-only">{t('marketing.prospects.filter')}</span>
          </Button>
        </form>
        <div className="flex flex-1 flex-wrap justify-end gap-2">
          {list.data?.providerSearchAvailable ? (
            <IfMay tool="prospects.search">
              <Button onClick={() => setFinding(true)} data-testid="prospect-find">
                <Icon icon={Search} size="sm" />
                {t('marketing.prospects.find')}
              </Button>
            </IfMay>
          ) : null}
          <IfMay tool="prospects.import">
            <Button onClick={() => setImporting(true)} data-testid="prospect-import">
              <Icon icon={Upload} size="sm" />
              {t('marketing.prospects.import')}
            </Button>
          </IfMay>
          <IfMay tool="prospects.create">
            <Button variant="primary" onClick={() => setAdding(true)} data-testid="prospect-add">
              <Icon icon={Plus} size="sm" />
              {t('marketing.prospects.addByHand')}
            </Button>
          </IfMay>
        </div>
      </div>
      <ReadState query={list} empty={(d) => d.prospects.length === 0} icon={Building2} emptyTitle={t('marketing.prospects.empty')} testId="prospects">
        {(d) => (
          <Table data-testid="prospects-table">
            <TableHeader>
              <TableRow>
                <TableHead className="w-10">
                  <Checkbox
                    aria-label={t('marketing.prospects.selectShown')}
                    checked={allPicked ? true : selected.length > 0 ? 'indeterminate' : false}
                    onCheckedChange={(value) => setPicked(new Set(value === true ? d.prospects.map((p) => p.id) : []))}
                    data-testid="prospects-select-all"
                  />
                </TableHead>
                <TableHead>{t('marketing.prospects.col.business')}</TableHead>
                <TableHead>{t('marketing.prospects.category')}</TableHead>
                <TableHead>{t('marketing.prospects.city')}</TableHead>
                <TableHead>{t('marketing.prospects.col.rating')}</TableHead>
                <TableHead>{t('marketing.prospects.col.source')}</TableHead>
                <TableHead>{t('marketing.prospects.col.added')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.prospects.map((p) => (
                <TableRow
                  key={p.id}
                  tabIndex={0}
                  className="cursor-pointer"
                  onClick={() => open(p.id)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') open(p.id);
                  }}
                  data-testid={`prospect-row-${p.id}`}
                >
                  <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    <Checkbox checked={picked.has(p.id)} onCheckedChange={() => toggle(p.id)} aria-label={t('marketing.prospects.selectOne', { name: p.name })} data-testid={`prospect-select-${p.id}`} />
                  </TableCell>
                  <TableCell>
                    <span className="flex flex-col">
                      <span className="font-medium">{p.name}</span>
                      {p.website ? <span className="truncate text-small text-text-muted">{p.website}</span> : null}
                    </span>
                  </TableCell>
                  <TableCell className="text-text-muted">{p.category ?? '—'}</TableCell>
                  <TableCell className="text-text-muted">{p.city ?? '—'}</TableCell>
                  <TableCell>{p.rating === null ? '—' : <Rating rating={p.rating} count={p.reviewCount} />}</TableCell>
                  <TableCell>
                    <Badge>{p.source.kind === 'provider' ? (p.source.provider ?? t('marketing.prospects.provider')) : t('marketing.prospects.byHand')}</Badge>
                  </TableCell>
                  <TableCell>
                    <Mono>{format.date(new Date(p.createdAt))}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      {list.pager}
      <ImportDialog
        open={importing}
        onClose={() => setImporting(false)}
        config={{
          kind: 'prospect', customFields: false, options: 'none', tools: { start: 'prospects.import' },
          title: t('marketing.prospects.importTitle'), fileHint: t('marketing.prospects.importHint'), maxBytes: 1024 * 1024,
          standard: importFields.map(key => ({ key, label: t(`marketing.prospects.field.${key}`) })),
          refresh: PROSPECT_READS,
        }}
      />
      <FindDialog open={finding} onClose={() => setFinding(false)} onOpen={open} defaults={typed} />
      <AddProspectDialog open={adding} onClose={() => setAdding(false)} onMade={open} />
      <AddToCrmDialog open={toCrm} prospects={selected} onClose={() => setToCrm(false)} onDone={() => setPicked(new Set())} />
    </div>
  );
}

export function Rating({ rating, count }: { rating: number; count: number | null }) {
  const { format } = useApp();
  return (
    <span className="inline-flex items-center gap-1">
      <Icon icon={Star} size="xs" className="text-warning" />
      <Mono>{format.number(rating)}</Mono>
      {count !== null ? <span className="text-small text-text-muted">({format.number(count)})</span> : null}
    </span>
  );
}

function FindDialog({ open, onClose, onOpen, defaults }: { open: boolean; onClose: () => void; onOpen: (id: string) => void; defaults: { category: string; city: string } }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const [form, setForm] = useState({ category: '', city: '' });
  const [hits, setHits] = useState<{ provider: string; results: Hit[] } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [added, setAdded] = useState<Record<string, string>>({});
  const [rowError, setRowError] = useState<Record<string, string>>({});
  const category = form.category || defaults.category;
  const city = form.city || defaults.city;
  const search = async () => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('prospects.search', { category: category.trim(), city: city.trim() });
      setHits(data);
    } catch (caught) {
      setError(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  const add = async (hit: Hit) => {
    const made = await act({
      tool: 'prospects.create',
      input: { ref: hit.ref },
      done: (p) => t('marketing.prospects.added', { name: p.name }),
      refresh: PROSPECT_READS,
      onError: (e) => {
        setRowError((r) => ({ ...r, [hit.ref]: e.message }));
        return true;
      },
    });
    if (made) setAdded((a) => ({ ...a, [hit.ref]: made.id }));
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.prospects.find')} closeLabel={t('shell.close')} className="sm:max-w-2xl" data-testid="find-dialog">
        <form
          className="flex flex-wrap items-end gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            void search();
          }}
        >
          <div className="flex min-w-40 flex-1 flex-col gap-1">
            <Label htmlFor="find-category">{t('marketing.prospects.category')}</Label>
            <Input id="find-category" value={category} onChange={(e) => setForm({ ...form, category: e.target.value })} placeholder={t('marketing.prospects.categoryHint')} data-testid="find-category" />
          </div>
          <div className="flex min-w-32 flex-1 flex-col gap-1">
            <Label htmlFor="find-city">{t('marketing.prospects.city')}</Label>
            <Input id="find-city" value={city} onChange={(e) => setForm({ ...form, city: e.target.value })} data-testid="find-city" />
          </div>
          <Button variant="primary" type="submit" disabled={busy || !category.trim() || !city.trim()} data-testid="find-run">
            <Icon icon={Search} size="sm" />
            {t('marketing.prospects.search')}
          </Button>
        </form>
        <p className="text-small text-text-muted">{t('marketing.prospects.charged')}</p>
        {error ? <Notice tone="danger" title={error} data-testid="find-error" /> : null}
        {hits ? (
          hits.results.length === 0 ? (
            <p className="text-body text-text-muted">{t('marketing.prospects.noResults')}</p>
          ) : (
            <div className="flex max-h-96 flex-col divide-y divide-border overflow-y-auto rounded-md border border-border" data-testid="find-results">
              {hits.results.map((h) => {
                const id = added[h.ref] ?? h.prospectId;
                return (
                  <div key={h.ref} className="flex flex-wrap items-center gap-2 p-2" data-testid={`find-result-${h.ref}`}>
                    <div className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate text-body-medium text-text">{h.name}</span>
                      <span className="truncate text-small text-text-muted">{[h.category, h.address ?? h.city, h.website].filter(Boolean).join(' · ')}</span>
                      {rowError[h.ref] ? <span className="text-small text-danger">{rowError[h.ref]}</span> : null}
                    </div>
                    {h.rating !== null ? <Rating rating={h.rating} count={h.reviewCount} /> : null}
                    {id ? (
                      <Button size="sm" variant="ghost" onClick={() => onOpen(id)} data-testid={`find-open-${h.ref}`}>
                        {t('marketing.prospects.open')}
                      </Button>
                    ) : (
                      <Button size="sm" onClick={() => void add(h)} data-testid={`find-add-${h.ref}`}>
                        <Icon icon={Plus} size="sm" />
                        {t('marketing.prospects.add')}
                      </Button>
                    )}
                  </div>
                );
              })}
            </div>
          )
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

function AddProspectDialog({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const empty = { name: '', category: '', address: '', city: '', phone: '', email: '', website: '' };
  const [form, setForm] = useState(empty);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setError(null);
    const input: Record<string, string> = {};
    for (const [key, value] of Object.entries(form)) if (value.trim() !== '') input[key] = value.trim();
    const made = await act({
      tool: 'prospects.create',
      input,
      done: (p) => t('marketing.prospects.added', { name: p.name }),
      refresh: PROSPECT_READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (made) {
      setForm(empty);
      onClose();
      onMade(made.id);
    }
  };
  const field = (key: keyof typeof empty, type = 'text') => (
    <FieldRow label={t(`marketing.prospects.field.${key}` as MessageKey)} htmlFor={`prospect-${key}`}>
      <Input id={`prospect-${key}`} type={type} value={form[key]} onChange={(e) => setForm({ ...form, [key]: e.target.value })} data-testid={`prospect-${key}`} />
    </FieldRow>
  );
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.prospects.addByHand')} closeLabel={t('shell.close')} data-testid="prospect-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={error} data-testid="prospect-dialog-error" /> : null}
          {field('name')}
          <div className="grid gap-4 sm:grid-cols-2">
            {field('category')}
            {field('city')}
          </div>
          {field('address')}
          <div className="grid gap-4 sm:grid-cols-2">
            {field('phone', 'tel')}
            {field('email', 'email')}
          </div>
          {field('website', 'url')}
          <CreateFooter onCancel={onClose} action={t('marketing.prospects.add')} disabled={!form.name.trim()} testId="prospect-save" />
        </form>
      </DialogContent>
    </Dialog>
  );
}
