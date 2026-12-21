// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, EmptyState, Notice, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { ArrowLeftRight } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed, useBoot } from '../api/boot.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, FormDialog, Loaded, SkeletonRows } from './parts.tsx';

export interface HandoverRow {
  id: string;
  subAccountId: string;
  fromAccountId: string;
  toAccountId: string;
  kind: 'offer' | 'request';
  status: 'open' | 'moving' | 'accepted' | 'cancelled';
  preview: { moves: string[]; stays: string[] };
  createdAt: string;
  names?: { subAccount: string | null; fromAccount: string | null; toAccount: string | null };
}

export const HANDOVER_REFRESH = ['handovers.list', 'clients.list', 'handovers.get', 'session.get'] as const;

export function HandoverPreviewLists({ preview }: { preview: HandoverRow['preview'] }) {
  const { t } = useApp();
  return (
    <div className="grid grid-cols-2 gap-3 text-body" data-testid="handover-preview">
      <div>
        <h3 className="text-body-medium text-text">{t('agency.handover.moves')}</h3>
        <ul className="list-disc ps-5 text-text-secondary">
          {preview.moves.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
      <div>
        <h3 className="text-body-medium text-text">{t('agency.handover.stays')}</h3>
        <ul className="list-disc ps-5 text-text-secondary">
          {preview.stays.map((m) => (
            <li key={m}>{m}</li>
          ))}
        </ul>
      </div>
    </div>
  );
}

function HandoverView({ handover, onClose }: { handover: HandoverRow | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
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
        live ? setRead({ id: handover.id, data: null, error: caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }) }) : null,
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
              <HandoverPreviewLists preview={preview} />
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
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const { allowed } = useAllowed(['handovers.lock.set']);
  const lock = useToolQuery('handovers.lock.get', {});
  const list = useToolQuery('handovers.list', {});
  const boot = useBoot();
  const [accepting, setAccepting] = useState<HandoverRow | null>(null);
  const [viewing, setViewing] = useState<HandoverRow | null>(null);
  const acceptingNow = useToolQuery('handovers.get', accepting ? { id: accepting.id } : null).data ?? accepting;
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
                        {incoming ? t('handovers.incoming', { from: h.names?.fromAccount ?? h.fromAccountId }) : t('handovers.outgoing', { to: h.names?.toAccount ?? h.toAccountId })}
                      </TableCell>
                      <TableCell>
                        <Badge tone={h.status === 'open' ? 'accent' : h.status === 'accepted' ? 'success' : 'neutral'}>{t(`handovers.state.${h.status}`)}</Badge>
                      </TableCell>
                      <TableCell className="text-text-muted">{format.date(new Date(h.createdAt))}</TableCell>
                      <TableCell className="text-end">
                        <Button size="sm" variant="ghost" onClick={() => setViewing(h)} data-testid={`handover-view-${h.id}`}>
                          {t('handovers.view')}
                        </Button>
                        {h.status === 'open' ? (
                          <>
                            {incoming ? (
                              <Button size="sm" variant="primary" onClick={() => setAccepting(h)} data-testid={`handover-accept-${h.id}`}>
                                {t('handovers.accept')}
                              </Button>
                            ) : null}
                            <Button
                              size="sm"
                              variant="ghost"
                              onClick={() =>
                                void change({ tool: 'handovers.cancel', input: { id: h.id }, done: () => (incoming ? t('handovers.declined') : t('agency.handover.withdrawn')), refresh: HANDOVER_REFRESH, manage: false })
                              }
                            >
                              {incoming ? t('handovers.decline') : t('agency.handover.withdraw')}
                            </Button>
                          </>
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
      <FormDialog
        open={accepting !== null}
        onClose={() => setAccepting(null)}
        testId="handover-accept"
        title={accepting?.names?.subAccount ? t('handovers.acceptNamed', { name: accepting.names.subAccount }) : t('handovers.acceptTitle')}
        description={t('handovers.acceptDescription')}
        submit={t('handovers.accept')}
        onSubmit={async () => {
          if (!accepting) return null;
          try {
            await api.change('handovers.accept', { id: accepting.id });
            api.cache.invalidate(...HANDOVER_REFRESH);
            toast({ message: t('handovers.accepted') });
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {() => (acceptingNow ? <HandoverPreviewLists preview={acceptingNow.preview} /> : null)}
      </FormDialog>
      <HandoverView handover={viewing} onClose={() => setViewing(null)} />
    </div>
  );
}
