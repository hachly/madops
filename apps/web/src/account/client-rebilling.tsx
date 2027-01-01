// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input, Mono, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { SettingsCard } from '../settings/section.tsx';
import type { ClientDetails } from './client-parts.ts';
import { Loaded } from './parts.tsx';
import { useRebillChange, useUnitPrice } from './selling-parts.tsx';
import { KindPrices } from './usage-items.tsx';

type Line = ToolOutput<'rebilling.get'>['lines'][number];

const timesOf = (bps: number) => String(bps / 10_000);
export const bpsOf = (typed: string) => {
  const times = Number(typed.trim().replace(',', '.'));
  return typed.trim() !== '' && Number.isFinite(times) ? Math.round(times * 10_000) : null;
};

const startMarkupBps = (item: Line['item']) => (item === 'registrations' ? 10_000 : 20_000);

export function ClientRebilling({ client }: { client: ClientDetails }) {
  const { t, format } = useApp();
  const { change, asking } = useRebillChange();
  const unitPrice = useUnitPrice();
  const list = useToolQuery('rebilling.get', { subAccountId: client.id });
  const [typed, setTyped] = useState<Partial<Record<Line['item'], string | undefined>>>({});
  const [refused, setRefused] = useState<Partial<Record<Line['item'], string | undefined>>>({});
  const locked = client.deletedAt !== null;
  const itemName = (item: Line['item']) => t(`agency.rebilling.items.${item}`);

  const send = (line: Line, currency: string | null, next: { rebill: false } | { rebill: true; markupBps: number }) => {
    setRefused((all) => ({ ...all, [line.item]: undefined }));
    return change({
      tool: 'rebilling.set',
      input: { target: { subAccountId: client.id }, item: line.item, ...next, ...(next.rebill ? { currency: currency ?? client.currency } : {}) },
      done: () => (next.rebill ? t('agency.rebilling.on', { item: itemName(line.item), markup: format.number(next.markupBps / 10_000) }) : t('agency.rebilling.off', { item: itemName(line.item) })),
      refresh: ['rebilling.get', 'wallet.get'],
      manage: false,
      apply: () => setTyped((all) => ({ ...all, [line.item]: undefined })),
      onError: (error) => {
        const message = error.fieldMessage('markupBps');
        if (message === null) return false;
        setRefused((all) => ({ ...all, [line.item]: message }));
        return true;
      },
    });
  };

  return (
    <div className="flex max-w-240 flex-col gap-4">
      <SettingsCard data-testid="client-rebilling">
        <Loaded query={list} rows={5}>
          {(data) => (
            <div className="overflow-x-auto [&_td:first-child]:ps-6 [&_td:last-child]:pe-6 [&_th:first-child]:ps-6 [&_th:last-child]:pe-6">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('agency.rebilling.item')}</TableHead>
                    <TableHead className="max-md:hidden">{t('agency.rebilling.youPay')}</TableHead>
                    <TableHead>{t('agency.rebilling.markup')}</TableHead>
                    <TableHead>{t('agency.rebilling.clientPays')}</TableHead>
                    <TableHead>{t('agency.rebilling.rebill')}</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.lines.map((line) => {
                    const saved = line.markupBps === null ? '' : timesOf(line.markupBps);
                    const value = typed[line.item] ?? saved;
                    const bps = bpsOf(value);
                    const problem = refused[line.item];
                    const commit = () => {
                      if (line.rebilled && bps !== null && bps !== line.markupBps) void send(line, data.currency, { rebill: true, markupBps: bps });
                    };
                    return (
                      <TableRow key={line.item} data-rebill-item={line.item}>
                        <TableCell className="whitespace-normal text-body-medium text-text md:whitespace-nowrap">
                          {itemName(line.item)} <KindPrices item={line.item} markupBps={line.markupBps} />
                        </TableCell>
                        <TableCell className="whitespace-nowrap max-md:hidden">
                          <Mono>{t(`agency.rebilling.per.${line.item}`, { price: unitPrice(line.ourPrice) })}</Mono>
                        </TableCell>
                        <TableCell>
                          <div className="flex flex-col gap-1">
                            <Input
                              className="w-20"
                              inputMode="decimal"
                              disabled={locked}
                              aria-label={t('agency.rebilling.markupFor', { item: itemName(line.item) })}
                              aria-invalid={problem !== undefined || (value.trim() !== '' && bps === null)}
                              placeholder={line.markupBps !== null ? undefined : t('agency.client.rebilling.markupPlaceholder')}
                              value={value}
                              onChange={(e) => setTyped((all) => ({ ...all, [line.item]: e.target.value }))}
                              onBlur={commit}
                              onKeyDown={(e) => {
                                if (e.key === 'Enter') commit();
                              }}
                            />
                            {problem ? (
                              <span role="alert" className="max-w-56 text-small text-danger">
                                {problem}
                              </span>
                            ) : null}
                          </div>
                        </TableCell>
                        <TableCell>
                          <Mono>{line.price ? t(`agency.rebilling.per.${line.item}`, { price: unitPrice(line.price) }) : '—'}</Mono>
                        </TableCell>
                        <TableCell>
                          <Switch
                            checked={line.rebilled}
                            disabled={locked}
                            aria-label={t('agency.rebilling.rebillItem', { item: itemName(line.item) })}
                            onCheckedChange={(rebill) => void send(line, data.currency, rebill ? { rebill: true, markupBps: bps ?? line.markupBps ?? startMarkupBps(line.item) } : { rebill: false })}
                          />
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            </div>
          )}
        </Loaded>
      </SettingsCard>
      {asking}
    </div>
  );
}
