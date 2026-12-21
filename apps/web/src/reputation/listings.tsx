// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea, cn } from '@mados/ui';
import { CircleCheck, Plus, Store, Trash2, Users } from 'lucide-react';
import { useEffect, useState, type CSSProperties } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadState, useAct } from '../money/common.tsx';
import { PageTitle, TabButton, TabPage, Teaching } from './parts.tsx';
import type { ReviewSource } from './types.ts';

const DAYS = ['monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday', 'sunday'] as const;
type Day = (typeof DAYS)[number];
type Profile = ToolOutput<'business-profile.get'>;
type Span = NonNullable<Profile['details']['hours'][Day]>[number];

const READS = ['business-profile.get'];

export function BusinessProfileEditor({ sourceId }: { sourceId: string }) {
  const { t } = useApp();
  const act = useAct();
  const profile = useToolQuery('business-profile.get', { sourceId });
  const [form, setForm] = useState<{ name: string; categories: string; description: string; phone: string; website: string; hours: Partial<Record<Day, Span[]>> } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const p = profile.data;
  const saved = p ? JSON.stringify(p.details) : null;
  useEffect(() => {
    if (saved === null) return;
    const details = JSON.parse(saved) as Profile['details'];
    setForm({ name: details.name, categories: details.categories.join(', '), description: details.description, phone: details.phone ?? '', website: details.website ?? '', hours: details.hours });
  }, [saved]);
  const save = () => {
    if (!form || !p) return;
    setError(null);
    const changedDays = DAYS.filter((day) => JSON.stringify(form.hours[day] ?? []) !== JSON.stringify(p.details.hours[day] ?? []));
    void act({
      tool: 'business-profile.update',
      input: {
        sourceId: p.sourceId,
        name: form.name.trim(),
        categories: form.categories.split(',').map((c) => c.trim()).filter(Boolean),
        description: form.description,
        phone: form.phone.trim() || null,
        website: form.website.trim() || null,
        ...(changedDays.length > 0 && { hours: Object.fromEntries(changedDays.map((day) => [day, form.hours[day]])) }),
      },
      done: (r: Profile) => (r.pendingReview ? t('reputation.listings.pending') : t('reputation.listings.saved')),
      refresh: READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
  };
  const setDay = (day: Day, spans: Span[]) => form && setForm({ ...form, hours: { ...form.hours, [day]: spans } });
  return (
    <ReadState query={profile} empty={() => false} icon={Store} emptyTitle="" testId="listing-editor">
      {(d) =>
        form ? (
          <div className="grid gap-4 lg:grid-cols-3" data-testid="listing-editor">
            <Card title={t('reputation.listings.details', { site: d.siteLabel })} className="lg:col-span-2">
              <div className="grid gap-3 p-3 sm:grid-cols-2">
                <div className="flex flex-col gap-1 sm:col-span-2">
                  <Label htmlFor="bp-name">{t('reputation.listings.name')}</Label>
                  <Input id="bp-name" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} data-testid="listing-name" />
                </div>
                <div className="flex flex-col gap-1 sm:col-span-2">
                  <Label htmlFor="bp-categories">{t('reputation.listings.categories')}</Label>
                  <Input id="bp-categories" value={form.categories} onChange={(e) => setForm({ ...form, categories: e.target.value })} />
                </div>
                <div className="flex flex-col gap-1">
                  <Label htmlFor="bp-phone">{t('reputation.listings.phone')}</Label>
                  <Input id="bp-phone" type="tel" value={form.phone} onChange={(e) => setForm({ ...form, phone: e.target.value })} />
                </div>
                <div className="flex flex-col gap-1">
                  <Label htmlFor="bp-website">{t('reputation.listings.website')}</Label>
                  <Input id="bp-website" type="url" value={form.website} onChange={(e) => setForm({ ...form, website: e.target.value })} />
                </div>
                <div className="flex flex-col gap-1 sm:col-span-2">
                  <Label htmlFor="bp-description">{t('reputation.listings.description')}</Label>
                  <Textarea id="bp-description" rows={3} value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} />
                </div>
                <fieldset className="flex flex-col gap-1 sm:col-span-2">
                  <legend className="pb-1 text-small-medium text-text-muted">{t('reputation.listings.hours')}</legend>
                  {DAYS.map((day) => {
                    const spans = form.hours[day] ?? [];
                    const dayLabel = t(`reputation.listings.day.${day}` as MessageKey);
                    const edit = (index: number, patch: Partial<Span>) => setDay(day, spans.map((span, i) => i === index ? { ...span, ...patch } : span));
                    return (
                      <div key={day} role="group" aria-label={dayLabel} className="flex flex-wrap items-start gap-2 border-b border-border py-2 text-body">
                        <span className="w-24 pt-1">{dayLabel}</span>
                        <div className="flex flex-1 flex-col gap-1">
                          {spans.length === 0 && <span className="text-small text-text-muted">{t('reputation.listings.closed')}</span>}
                          {spans.map((span, i) => (
                            <div key={i} className="flex flex-wrap items-center gap-2">
                              <Input className="w-20" aria-label={t('reputation.listings.opens')} placeholder="09:00" value={span.opens} onChange={(e) => edit(i, { opens: e.target.value })} />
                              <span aria-hidden="true">–</span>
                              <Input className="w-20" aria-label={t('reputation.listings.closes')} placeholder="17:00" value={span.closes} onChange={(e) => edit(i, { closes: e.target.value })} />
                              <Select value={span.closeDay ?? ''} onValueChange={(closeDay) => edit(i, { closeDay: closeDay as Day })}>
                                <SelectTrigger aria-label={t('reputation.listings.closeDay')} className="w-32">
                                  <SelectValue placeholder={t('reputation.listings.closeDay')} />
                                </SelectTrigger>
                                <SelectContent>
                                  {DAYS.map((d) => <SelectItem key={d} value={d}>{t(`reputation.listings.day.${d}` as MessageKey)}</SelectItem>)}
                                </SelectContent>
                              </Select>
                              <Button size="icon-sm" variant="ghost" aria-label={t('reputation.listings.removePeriod')} onClick={() => setDay(day, spans.filter((_, at) => at !== i))}>
                                <Icon icon={Trash2} size="sm" />
                              </Button>
                            </div>
                          ))}
                        </div>
                        <Button size="sm" variant="ghost" onClick={() => setDay(day, [...spans, { opens: '09:00', closes: '17:00' }])}>
                          <Icon icon={Plus} size="sm" />
                          {t('reputation.listings.addPeriod')}
                        </Button>
                      </div>
                    );
                  })}
                </fieldset>
                {error ? <Notice tone="danger" title={error} className="sm:col-span-2" /> : null}
                <div className="flex justify-end sm:col-span-2">
                  <Button variant="primary" onClick={save} data-testid="listing-save">
                    {t('reputation.settings.save')}
                  </Button>
                </div>
              </div>
            </Card>
            <div className="flex flex-col gap-4">
              <Card title={t('reputation.listings.completeness')}>
                <div className="flex flex-col gap-2 p-3">
                  <p className="text-figure text-text tabular-nums" data-testid="listing-score">
                    {d.completeness}%
                  </p>
                  {d.pendingReview ? <Badge tone="warning">{t('reputation.listings.pending')}</Badge> : null}
                  <span className="h-2 overflow-hidden rounded-full bg-chip" role="img" aria-label={t('reputation.listings.scoreOf', { score: d.completeness })}>
                    <span className={cn('block h-full w-(--bar) rounded-full', d.completeness >= 80 ? 'bg-success' : 'bg-accent')} style={{ '--bar': `${String(d.completeness)}%` } as CSSProperties} />
                  </span>
                  {d.suggestions.length ? (
                    <ul className="flex flex-col gap-2 pt-1" data-testid="listing-suggestions">
                      {d.suggestions.map((s) => (
                        <li key={s} className="text-body text-text-secondary">
                          {s}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="flex items-center gap-2 text-body text-success">
                      <Icon icon={CircleCheck} size="sm" />
                      {t('reputation.listings.complete')}
                    </p>
                  )}
                </div>
              </Card>
            </div>
          </div>
        ) : null
      }
    </ReadState>
  );
}

export function CompetitorList() {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('reputation.competitors.list', {});
  const [name, setName] = useState('');
  const [city, setCity] = useState('');
  const [error, setError] = useState<string | null>(null);
  const rating = (r: number | null) => (r === null ? '—' : format.number(Math.round(r * 10) / 10));
  const add = async () => {
    setError(null);
    const out = await act({
      tool: 'reputation.competitors.update',
      input: { add: [{ name: name.trim(), city: city.trim() }] },
      done: () => t('reputation.competitors.added'),
      refresh: ['reputation.competitors.list'],
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (out) {
      setName('');
      setCity('');
    }
  };
  return (
    <div className="flex flex-col gap-3" data-testid="competitors">
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim() && city.trim()) void add();
        }}
      >
        <div className="flex flex-col gap-1">
          <Label htmlFor="comp-name">{t('reputation.competitors.name')}</Label>
          <Input id="comp-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="competitor-name" />
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="comp-city">{t('reputation.competitors.city')}</Label>
          <Input id="comp-city" value={city} onChange={(e) => setCity(e.target.value)} data-testid="competitor-city" />
        </div>
        <Button type="submit" variant="primary" disabled={!name.trim() || !city.trim() || (list.data?.competitors.length ?? 0) >= 5} data-testid="competitor-add">
          <Icon icon={Plus} size="sm" />
          {t('reputation.competitors.add')}
        </Button>
        <p className="w-full text-small text-text-muted">{t('reputation.competitors.cost')}</p>
      </form>
      {error ? <Notice tone="danger" title={error} /> : null}
      <ReadState query={list} empty={() => false} icon={Users} emptyTitle="">
        {(d) => (
          <Table data-testid="competitors-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('reputation.competitors.business')}</TableHead>
                <TableHead className="text-end">{t('reputation.rating')}</TableHead>
                <TableHead className="text-end">{t('reputation.competitors.reviews')}</TableHead>
                <TableHead>{t('reputation.competitors.read')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('marketing.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              <TableRow>
                <TableCell className="font-medium">{t('reputation.competitors.you')}</TableCell>
                <TableCell className="text-end">
                  <Mono>{rating(d.own.rating)}</Mono>
                </TableCell>
                <TableCell className="text-end">
                  <Mono>{format.number(d.own.reviewCount)}</Mono>
                </TableCell>
                <TableCell />
                <TableCell />
              </TableRow>
              {d.competitors.map((c) => (
                <TableRow key={c.id} data-testid={`competitor-${c.name}`}>
                  <TableCell>
                    {c.foundName || c.name} <span className="text-text-muted">· {c.city}</span>
                    {c.note ? <p className="text-small whitespace-normal text-warning">{c.note}</p> : null}
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{rating(c.rating)}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(c.reviewCount)}</Mono>
                  </TableCell>
                  <TableCell>{c.readAt ? format.date(new Date(c.readAt)) : '—'}</TableCell>
                  <TableCell className="text-end">
                    <Button size="icon-sm" variant="ghost" aria-label={t('reputation.competitors.remove', { name: c.name })} onClick={() => void act({ tool: 'reputation.competitors.update', input: { remove: [c.id] }, done: () => t('reputation.competitors.removed'), refresh: ['reputation.competitors.list'] })}>
                      <Icon icon={Trash2} size="sm" />
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
    </div>
  );
}

export function useListings(): { listings: ReviewSource[] | undefined } {
  const sites = useToolQuery('review-sources.sites', {});
  const sources = useToolQuery('review-sources.list', {});
  if (!sites.data || !sources.data) return { listings: undefined };
  const holding = new Set(sites.data.sites.filter((s) => s.profile).map((s) => s.name));
  return { listings: sources.data.sources.filter((s) => holding.has(s.site) && s.status !== 'disconnected') };
}

export function ListingsTab() {
  const { t } = useApp();
  const { listings } = useListings();
  const [open, setOpen] = useState<string | null>(null);
  const chosen = open ?? (listings?.length === 1 ? (listings[0]?.id ?? null) : null);
  return (
    <TabPage testId="reputation-listings">
      <PageTitle title={t('reputation.tab.listings')} />
      {listings === undefined ? (
        <Skeleton className="h-32 w-full rounded-lg" />
      ) : listings.length === 0 ? (
        <Card data-flat>
          <Teaching
            icon={Store}
            title={t('reputation.listings.emptyTitle')}
            action={
              <TabButton variant="primary" tab="settings" search={{ section: 'integrations' }} testId="listings-connect">
                {t('reputation.listings.connect')}
              </TabButton>
            }
            testId="listings-empty"
          />
        </Card>
      ) : (
        <>
          <ul className="grid gap-4 md:grid-cols-2 xl:grid-cols-3" data-testid="listings">
            {listings.map((l) => (
              <ListingCard key={l.id} listing={l} open={chosen === l.id} onOpen={() => setOpen(l.id)} />
            ))}
          </ul>
          {chosen ? <BusinessProfileEditor key={chosen} sourceId={chosen} /> : null}
        </>
      )}
    </TabPage>
  );
}

function ListingCard({ listing, open, onOpen }: { listing: ReviewSource; open: boolean; onOpen: () => void }) {
  const { t } = useApp();
  const profile = useToolQuery('business-profile.get', { sourceId: listing.id });
  return (
    <li className={cn('flex min-w-0 flex-col gap-3 rounded-lg border bg-surface p-4', open ? 'border-accent' : 'border-border')} data-testid={`listing-${listing.site}`}>
      <div className="flex min-w-0 flex-col">
        <span className="truncate text-body-medium text-text">{listing.siteLabel}</span>
        <span className="truncate text-small text-text-muted">{listing.name}</span>
      </div>
      {profile.data ? (
        <div className="flex items-center gap-2">
          <span className="text-title-sm text-text tabular-nums">{t('reputation.listings.score', { score: profile.data.completeness })}</span>
          {profile.data.pendingReview ? <Badge tone="warning">{t('reputation.listings.pending')}</Badge> : null}
          {listing.status === 'needs-reconnect' ? <Badge tone="warning">{t('reputation.integrations.needsReconnect')}</Badge> : null}
        </div>
      ) : profile.error ? (
        <p className="text-small text-text-muted">{profile.error.message}</p>
      ) : (
        <Skeleton className="h-6 w-20" />
      )}
      <Button className="self-start" variant={open ? 'primary' : 'secondary'} onClick={onOpen} data-testid={`listing-open-${listing.site}`}>
        {t('reputation.listings.edit')}
      </Button>
    </li>
  );
}
