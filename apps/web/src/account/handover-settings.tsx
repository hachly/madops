// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, EmptyState, FieldRow, FieldRowsStacked, Input, Notice, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { ArrowLeftRight } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed, useBoot } from '../api/boot.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ReadError, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard } from '../settings/section.tsx';
import { AccountScope, useStaff } from '../shell/scope.tsx';
import { useToast } from '../shell/toasts.tsx';
import { AppLink, errorOf, Loaded, SkeletonRows } from './parts.tsx';
import { useWholeList } from '../shared/pages.tsx';

export interface HandoverRow {
  id: string;
  subAccountId: string;
  fromAccountId: string;
  toAccountId: string | null;
  toEmail: string | null;
  kind: 'offer' | 'request';
  status: 'open' | 'moving' | 'accepted' | 'cancelled';
  preview: { moves: string[]; stays: string[] };
  createdAt: string;
  expiresAt: string | null;
  names?: { subAccount: string | null; fromAccount: string | null; toAccount: string | null };
}

const lapsed = (h: HandoverRow) => h.status === 'open' && h.expiresAt !== null && Date.parse(h.expiresAt) <= Date.now();

export const openOffer = (handovers: readonly HandoverRow[] | undefined, subAccountId: string) => handovers?.find((h) => h.subAccountId === subAccountId && h.status === 'open' && !lapsed(h)) ?? null;

export const HANDOVER_REFRESH = ['handovers.offered', 'handovers.list', 'clients.list', 'handovers.get', 'session.get'] as const;

export function HandoverPreviewLists({ preview, agency = false, asking = false }: { preview: HandoverRow['preview']; agency?: boolean; asking?: boolean }) {
  const { t } = useApp();
  return (
    <div className="grid gap-3 text-body sm:grid-cols-2" data-testid="handover-preview">
      <div>
        <h3 className="text-body-medium text-text">{t(agency || asking ? 'agency.handover.moves' : 'handoverLink.gets')}</h3>
        <ul className="list-disc ps-5 text-text-secondary">
          {preview.moves.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
      <div>
        <h3 className="text-body-medium text-text">{t(agency ? 'agency.handover.stays' : 'handoverLink.changes')}</h3>
        <ul className="list-disc ps-5 text-text-secondary">
          {preview.stays.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
    </div>
  );
}

export const receiverOf = (h: HandoverRow) => h.names?.toAccount ?? h.toEmail ?? h.toAccountId ?? '';

export function HandoverCard({ subAccountId, asking = false, onRefused }: { subAccountId: string; asking?: boolean; onRefused?: (subAccountId: string) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [to, setTo] = useState('');
  const [error, setError] = useState<string | null>(null);
  const open = useToolQuery('handovers.list', { subAccountId, status: 'open' });
  const last = open.data?.handovers.find((h) => h.subAccountId === subAccountId) ?? null;
  const offer = openOffer(open.data?.handovers, subAccountId);
  const start = async () => {
    setError(null);
    try {
      await api.change('handovers.start', { subAccountId, email: to.trim() });
      setTo('');
      toast({ message: t(asking ? 'handovers.ask.sent' : 'agency.handover.offered') });
      api.cache.invalidate('handovers.list', 'handovers.get');
    } catch (caught) {
      setError(errorOf(caught).message);
    }
  };
  const cancel = async () => {
    if (!offer) return;
    try {
      await api.change('handovers.cancel', { id: offer.id });
      toast({ message: t(asking ? 'handovers.ask.withdrawn' : 'agency.handover.withdrawn') });
      api.cache.invalidate('handovers.list', 'handovers.get');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const lock = useToolQuery('handovers.lock.get', asking ? {} : null);
  const refused = open.error?.code === 'forbidden';
  useEffect(() => {
    if (refused) onRefused?.(subAccountId);
  }, [refused, onRefused, subAccountId]);
  if (refused) return onRefused ? <SkeletonRows rows={2} /> : <OwnersOnly />;
  if (open.error && !open.data) return <ReadError error={open.error} onRetry={() => void open.refresh()} />;
  if (!open.data || (asking && !lock.data && !lock.error)) return <SkeletonRows rows={2} />;
  if (lock.data?.locked && !offer) return <HandoversLocked />;
  return (
    <SettingsCard className="max-w-200" data-testid="client-handover">
      <div className="flex flex-col gap-4 p-6">
        {offer ? (
          <>
            <div className="flex items-center gap-2">
              <span className="text-body-medium text-text">{t(asking ? 'handovers.ask.requested' : 'agency.handover.offer')}</span>
              <Badge tone="accent">{t(`handovers.state.${offer.status}`)}</Badge>
            </div>
            {offer.expiresAt !== null ? (
              <p className="text-body text-text-secondary" data-testid="handover-waiting">
                {t('agency.handover.waiting', { to: receiverOf(offer), date: format.date(new Date(offer.expiresAt)) })}
              </p>
            ) : null}
            {asking ? null : <p className="text-body text-text-secondary">{t('agency.handover.runsEnd')}</p>}
            <HandoverPreviewLists preview={offer.preview} agency={!asking} asking={asking} />
            <div>
              <Button variant="danger" onClick={() => void cancel()} data-testid="handover-withdraw">
                {t(asking ? 'handovers.ask.withdraw' : 'agency.handover.withdraw')}
              </Button>
            </div>
          </>
        ) : (
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (to.trim()) void start();
            }}
          >
            <p className="w-full text-body text-text-secondary">{t(asking ? 'handovers.ask.lead' : 'agency.handover.runsEnd')}</p>
            {last?.expiresAt ? (
              <p className="w-full text-body text-text-secondary" data-testid="handover-lapsed">
                {t('agency.handover.lapsed', { to: receiverOf(last), date: format.date(new Date(last.expiresAt)) })}
              </p>
            ) : null}
            <FieldRowsStacked.Provider value={true}>
              <FieldRow label={t('agency.handover.to')} htmlFor="handover-to" error={error} className="w-96 max-w-full">
                <Input id="handover-to" type="email" autoComplete="off" value={to} onChange={(e) => setTo(e.target.value)} />
              </FieldRow>
            </FieldRowsStacked.Provider>
            <Button variant="primary" type="submit" disabled={!to.trim()} data-testid="handover-start">
              {t(asking ? 'handovers.ask.start' : 'agency.handover.start')}
            </Button>
          </form>
        )}
      </div>
    </SettingsCard>
  );
}

function HandoversLocked() {
  const { t, brand } = useApp();
  return <Notice title={t('handovers.ask.locked', { brand: brand.name })} data-testid="handover-locked" />;
}

function OwnersOnly() {
  const { t } = useApp();
  const people = useWholeList('users.list', 'users', {});
  if (!people.data && !people.error) return <SkeletonRows rows={1} />;
  const owners = (people.data?.users ?? []).filter((u) => u.role !== null && 'builtIn' in u.role && u.role.builtIn === 'owner').map((u) => u.name || u.email);
  return <Notice title={owners.length ? t('handovers.ask.owners', { names: owners.join(', ') }) : t('handovers.ask.ownersNone')} data-testid="handover-owners-only" />;
}

export function ClientHandoverSection() {
  const { t } = useApp();
  const { subAccountId } = useApi();
  const { staff, probe } = useStaff();
  const [refusedIn, setRefusedIn] = useState<string | null>(null);
  const client = useToolQuery('clients.get', subAccountId ? { id: subAccountId } : null);
  return (
    <div className="flex flex-col gap-4" data-testid="settings-handover">
      <SectionHeader title={t('settings.section.handover')} />
      {probe}
      {staff === null || subAccountId === null || (!client.data && !client.error) ? (
        <SkeletonRows rows={2} />
      ) : client.data?.operatingBusiness ? (
        <EmptyState icon={ArrowLeftRight} title={t('handovers.own')} data-testid="handover-own" />
      ) : staff && refusedIn !== subAccountId ? (
        <AccountScope>
          <HandoverCard subAccountId={subAccountId} onRefused={setRefusedIn} />
        </AccountScope>
      ) : (
        <HandoverCard subAccountId={subAccountId} asking />
      )}
    </div>
  );
}

function HandoverView({ handover, onClose }: { handover: HandoverRow | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const mine = useBoot().data?.session.account.id ?? null;
  const [read, setRead] = useState<{ id: string; data: HandoverRow | null; error: ToolCallError | null } | null>(null);
  const [opened, setOpened] = useState(handover);
  if (opened !== handover) {
    setOpened(handover);
    setRead(null);
  }
  useEffect(() => {
    if (handover === null) return;
    let live = true;
    api.call('handovers.get', { id: handover.id }).then(
      (data) => (live ? setRead({ id: handover.id, data, error: null }) : null),
      (caught: unknown) =>
        live ? setRead({ id: handover.id, data: null, error: errorOf(caught) }) : null,
    );
    return () => {
      live = false;
    };
  }, [api, handover]);
  const now = read !== null && opened !== null && read.id === opened.id ? read : null;
  const status = now?.data?.status ?? null;
  const preview = now?.data?.preview ?? (now?.error ? handover?.preview : null) ?? null;
  return (
    <Dialog open={handover !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={handover?.names?.subAccount ?? t('handovers.viewTitle')} closeLabel={t('shell.close')} data-testid="handover-view">
        <div className="flex flex-col gap-3">
          {now?.error ? <Notice tone="warning" title={now.error.code === 'not_found' ? t('handovers.viewGone') : now.error.message} /> : null}
          {preview ? (
            <>
              {status ? (
                <div className="flex items-center gap-2">
                  <span className="text-body-medium text-text">{t('handovers.status')}</span>
                  <Badge tone={status === 'open' ? 'accent' : status === 'accepted' ? 'success' : 'neutral'} data-testid="handover-view-status">
                    {t(`handovers.state.${status}`)}
                  </Badge>
                </div>
              ) : null}
              <HandoverPreviewLists preview={preview} agency={handover?.fromAccountId === mine} />
            </>
          ) : (
            <SkeletonRows rows={4} />
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function HandoversSection() {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const { allowed } = useAllowed(['handovers.lock.set']);
  const lock = useToolQuery('handovers.lock.get', {});
  const list = useToolQuery('handovers.list', {});
  const boot = useBoot();
  const [viewing, setViewing] = useState<HandoverRow | null>(null);
  const mine = boot.data?.session.account.id ?? null;
  const businesses = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : [];
  const name = (id: string) => businesses.find((c) => c.id === id)?.name ?? t('handovers.aSubAccount');
  return (
    <div className="flex max-w-240 flex-col gap-4" data-testid="settings-handovers">
      <SectionHeader title={t('settings.section.handovers')} />
      <Card title={t('handovers.lockTitle')}>
        <div className="px-3 pb-3">
          <Loaded query={lock} rows={1}>
            {(data) => (
              <label className="flex items-center gap-2 text-body text-text">
                <Switch
                  checked={data.locked}
                  disabled={!allowed?.has('handovers.lock.set')}
                  aria-label={t('handovers.lock')}
                  data-testid="handovers-lock"
                  onCheckedChange={(locked) =>
                    void change({ tool: 'handovers.lock.set', input: { locked }, done: () => (locked ? t('handovers.locked') : t('handovers.unlocked')), refresh: ['handovers.lock.get'], manage: false })
                  }
                />
                {t('handovers.lock')}
              </label>
            )}
          </Loaded>
        </div>
      </Card>
      {list.error?.code === 'forbidden' ? null : <Loaded query={list}>
        {(data) =>
          data.handovers.length === 0 ? (
            <EmptyState icon={ArrowLeftRight} title={t('handovers.empty')} />
          ) : (
            <Table data-testid="handovers-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('handovers.subAccount')}</TableHead>
                  <TableHead>{t('handovers.direction')}</TableHead>
                  <TableHead>{t('handovers.status')}</TableHead>
                  <TableHead>{t('handovers.when')}</TableHead>
                  <TableHead className="text-end">
                    <span className="sr-only">{t('agency.clients.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {data.handovers.map((h) => {
                  const incoming = mine !== null && h.toAccountId === mine;
                  return (
                    <TableRow key={h.id}>
                      <TableCell className="font-medium">{h.names?.subAccount ?? name(h.subAccountId)}</TableCell>
                      <TableCell>
                        {incoming ? t('handovers.incoming', { from: h.names?.fromAccount ?? h.fromAccountId }) : t('handovers.outgoing', { to: receiverOf(h) })}
                      </TableCell>
                      <TableCell>
                        <Badge tone={lapsed(h) ? 'neutral' : h.status === 'open' ? 'accent' : h.status === 'accepted' ? 'success' : 'neutral'}>{t(lapsed(h) ? 'handovers.state.lapsed' : `handovers.state.${h.status}`)}</Badge>
                      </TableCell>
                      <TableCell className="text-text-muted">{format.date(new Date(h.createdAt))}</TableCell>
                      <TableCell className="text-end">
                        <Button size="sm" variant="ghost" onClick={() => setViewing(h)} data-testid={`handover-view-${h.id}`}>
                          {t('handovers.view')}
                        </Button>
                        {h.status === 'open' && !lapsed(h) ? (
                          incoming ? (
                            <Button asChild size="sm" variant="primary" data-testid={`handover-accept-${h.id}`}>
                              <AppLink href={`/handover?id=${h.id}`}>{t('handoverLink.see')}</AppLink>
                            </Button>
                          ) : (
                            <Button
                              size="sm"
                              variant="ghost"
                              onClick={() => void change({ tool: 'handovers.cancel', input: { id: h.id }, done: () => t('agency.handover.withdrawn'), refresh: HANDOVER_REFRESH, manage: false, undoable: false })}
                            >
                              {t('agency.handover.withdraw')}
                            </Button>
                          )
                        ) : null}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )
        }
      </Loaded>}
      <HandoverView handover={viewing} onClose={() => setViewing(null)} />
    </div>
  );
}
