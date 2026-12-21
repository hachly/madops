// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { MoreHorizontal, Plus, Tag } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadState, useAct, useMoney } from '../../money/common.tsx';
import { NameDialog, StatusBadge } from '../common.tsx';
import { OFFER_READS, type Offer, type Plan } from '../types.ts';
import { DeleteOfferDialog } from './delete-offer.tsx';

const ALL = 'all';
const STATUSES = ['draft', 'published'] as const;

export function usePlanPrice(): (plan: Plan) => string {
  const { t } = useApp();
  const money = useMoney();
  return (plan) => {
    const price = plan.recurring
      ? plan.recurring.every === 1
        ? t(`portal.plan.every.${plan.recurring.interval}` as MessageKey, { price: money(plan.amount) })
        : t(`portal.plan.everyN.${plan.recurring.interval}` as MessageKey, { price: money(plan.amount), n: plan.recurring.every })
      : t('portal.plan.once', { price: money(plan.amount) });
    return plan.trialDays > 0 ? t('portal.plan.withTrial', { price, days: plan.trialDays }) : price;
  };
}

export function OffersPart({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const price = usePlanPrice();
  const [status, setStatus] = useState<(typeof STATUSES)[number] | typeof ALL>(ALL);
  const [making, setMaking] = useState(false);
  const [deleting, setDeleting] = useState<Offer | null>(null);
  const list = useToolQuery('memberships.offers.list', status === ALL ? {} : { status });
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/memberships/offers/$offerId', params: { subAccountId, offerId: id } });
  const publish = (o: Offer, published: boolean) =>
    void act({ tool: 'memberships.offers.publish', input: { id: o.id, published }, done: (x) => t(published ? 'portal.offer.published' : 'portal.offer.unpublished', { name: x.name }), refresh: OFFER_READS });

  const create = async ({ name, description }: { name: string; description: string }): Promise<ToolCallError | null> => {
    let refused: ToolCallError | null = null;
    const made = await act({
      tool: 'memberships.offers.create',
      input: { name, ...(description ? { description } : {}) },
      done: (o) => t('portal.offer.made', { name: o.name }),
      refresh: OFFER_READS,
      onError: (e) => {
        refused = e;
        return true;
      },
    });
    if (made) {
      setMaking(false);
      open(made.id);
    }
    return refused;
  };

  return (
    <div className="flex flex-col gap-3" data-testid="offers-part">
      <DeleteOfferDialog offer={deleting} onClose={() => setDeleting(null)} />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.offers')}</h2>
        </div>
        <Button variant="primary" onClick={() => setMaking(true)} data-testid="offer-new">
          <Icon icon={Plus} size="sm" />
          {t('portal.offer.new')}
        </Button>
      </div>
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('portal.filters')}>
        <Select value={status} onValueChange={(v) => setStatus(STATUSES.find((s) => s === v) ?? ALL)}>
          <SelectTrigger className="w-44" aria-label={t('portal.filter.status')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('portal.filter.anyStatus')}</SelectItem>
            <SelectItem value="draft">{t('portal.status.draft')}</SelectItem>
            <SelectItem value="published">{t('portal.status.published')}</SelectItem>
          </SelectContent>
        </Select>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.offers.length === 0}
        icon={Tag}
        emptyTitle={t('portal.offers.empty')}
        emptyAction={
          <Button variant="primary" onClick={() => setMaking(true)}>
            {t('portal.offer.new')}
          </Button>
        }
        testId="offers"
      >
        {(d) => (
          <Table data-testid="offers-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.offer.name')}</TableHead>
                <TableHead>{t('portal.status')}</TableHead>
                <TableHead>{t('portal.offer.price')}</TableHead>
                <TableHead className="text-end">{t('portal.offer.items')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.offers.map((o) => {
                const onSale = o.plans.filter((p) => p.status === 'on-sale');
                return (
                  <TableRow key={o.id} data-testid="offer-row">
                    <TableCell>
                      <Link to="/s/$subAccountId/memberships/offers/$offerId" params={{ subAccountId, offerId: o.id }} className="text-body-medium text-text hover:underline">
                        {o.name}
                      </Link>
                      {o.hidden ? (
                        <Badge className="ms-2" tone="neutral">
                          {t('portal.offer.hiddenBadge')}
                        </Badge>
                      ) : null}
                    </TableCell>
                    <TableCell>
                      <StatusBadge status={o.status} />
                    </TableCell>
                    <TableCell className="text-body text-text-secondary">
                      {onSale.length === 0 ? t('portal.offer.free') : onSale.length === 1 && onSale[0] ? price(onSale[0]) : t('portal.offer.plans', { count: onSale.length })}
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{o.items.length}</Mono>
                    </TableCell>
                    <TableCell className="text-end">
                      <Menu>
                        <MenuTrigger asChild>
                          <Button size="icon-sm" variant="ghost" aria-label={t('portal.offer.actions', { name: o.name })}>
                            <Icon icon={MoreHorizontal} size="sm" />
                          </Button>
                        </MenuTrigger>
                        <MenuContent>
                          <MenuItem onSelect={() => open(o.id)}>{t('portal.edit')}</MenuItem>
                          {o.status === 'draft' ? <MenuItem onSelect={() => publish(o, true)}>{t('portal.publish')}</MenuItem> : <MenuItem onSelect={() => publish(o, false)}>{t('portal.unpublish')}</MenuItem>}
                          <MenuItem onSelect={() => setDeleting(o)} data-testid="offer-row-delete">
                            {t('portal.delete')}
                          </MenuItem>
                        </MenuContent>
                      </Menu>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <NameDialog
        open={making}
        title={t('portal.offer.new')}
        nameLabel={t('portal.offer.name')}
        description={t('portal.course.descriptionLabel')}
        submitLabel={t('portal.create')}
        onClose={() => setMaking(false)}
        onSubmit={create}
        testId="offer-new-dialog"
      />
    </div>
  );
}
