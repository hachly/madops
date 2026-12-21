// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { MoreHorizontal, PanelsTopLeft, Plus } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadState, useAct } from '../../money/common.tsx';
import { StatusBadge } from '../common.tsx';
import type { MemberPage, Offer } from '../types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';

const READS = ['memberships.pages.list', 'memberships.offers.list', 'memberships.offers.get'] as const;

export const editorHref = (subAccountId: string, page: MemberPage) => `/s/${subAccountId}/sites/${page.projectId}/editor?page=${page.pageId}`;

export function PagesPart({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const list = useToolQuery('memberships.pages.list', {});
  const offers = useToolQuery('memberships.offers.list', {});
  const [editing, setEditing] = useState<MemberPage | 'new' | null>(null);
  const offerNames = (ids: readonly string[]) => ids.map((id) => offers.data?.offers.find((o) => o.id === id)?.name ?? '…').join(', ');
  return (
    <div className="flex flex-col gap-3" data-testid="pages-part">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.pages')}</h2>
        </div>
        <Button variant="primary" onClick={() => setEditing('new')} data-testid="page-new">
          <Icon icon={Plus} size="sm" />
          {t('portal.page.new')}
        </Button>
      </div>
      <ReadState query={list} empty={() => false} icon={PanelsTopLeft} emptyTitle="" testId="pages">
        {(d) => d.pages.length === 0 ? null : (
          <Table data-testid="pages-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.page.name')}</TableHead>
                <TableHead>{t('portal.status')}</TableHead>
                <TableHead>{t('portal.page.behind')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.pages.map((p) => (
                <TableRow key={p.id} data-testid="page-row">
                  <TableCell>
                    <a href={editorHref(subAccountId, p)} className="text-body-medium text-text hover:underline">
                      {p.name}
                    </a>
                  </TableCell>
                  <TableCell>
                    <StatusBadge status={p.status} />
                  </TableCell>
                  <TableCell className="text-body text-text-secondary">{p.offerIds.length ? offerNames(p.offerIds) : <Badge tone="warning">{t('portal.page.noOffer')}</Badge>}</TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('portal.page.actions', { name: p.name })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem asChild>
                          <a href={editorHref(subAccountId, p)}>{t('portal.page.edit')}</a>
                        </MenuItem>
                        <MenuItem onSelect={() => setEditing(p)}>{t('portal.page.publishBehind')}</MenuItem>
                        {p.status === 'published' ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.pages.unpublish', input: { id: p.id }, done: () => t('portal.page.unpublished', { name: p.name }), refresh: READS })}>{t('portal.unpublish')}</MenuItem>
                        ) : null}
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <PageDialog page={editing} offers={(offers.data?.offers ?? []).filter((o) => o.status === 'published')} onClose={() => setEditing(null)} />
    </div>
  );
}

function PageDialog({ page, offers, onClose }: { page: MemberPage | 'new' | null; offers: readonly Offer[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const existing = page !== null && page !== 'new' ? page : null;
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [offerIds, setOfferIds] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = page === null ? null : (existing?.id ?? 'new');
  if (stamp !== seen) {
    setSeen(stamp);
    setName(existing?.name ?? '');
    setOfferIds(existing?.offerIds ?? []);
    setError(null);
  }
  const save = async () => {
    const done = await act({
      tool: existing ? 'memberships.pages.publish' : 'memberships.pages.create',
      input: existing ? { id: existing.id, offerIds } : { name: name.trim(), ...(offerIds.length ? { offerIds } : {}) },
      done: (p) => t(existing ? 'portal.page.published' : 'portal.page.made', { name: p.name }),
      refresh: READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={page !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={existing ? t('portal.page.publishTitle', { name: existing.name }) : t('portal.page.new')} closeLabel={t('shell.close')} data-testid="page-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {!existing ? (
          <FieldRow label={t('portal.page.name')} htmlFor="page-name">
            <Input id="page-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="page-name" />
          </FieldRow>
        ) : null}
        <FieldRow label={t('portal.page.behind')}>
          <div className="flex flex-col gap-1">
            {offers.length === 0 ? <p className="text-small text-text-muted">{t('portal.member.noOffers')}</p> : null}
            {offers.map((o) => (
              <div key={o.id} className="flex items-center gap-2">
                <Checkbox id={`page-offer-${o.id}`} checked={offerIds.includes(o.id)} onCheckedChange={(on) => setOfferIds(on === true ? [...offerIds, o.id] : offerIds.filter((x) => x !== o.id))} />
                <Label htmlFor={`page-offer-${o.id}`}>{o.name}</Label>
              </div>
            ))}
          </div>
        </FieldRow>
        <CreateFooter onCancel={onClose} action={existing ? t('portal.publish') : t('portal.create')} disabled={!existing && !name.trim()} testId="page-save" onAction={() => void save()} />
      </DialogContent>
    </Dialog>
  );
}
