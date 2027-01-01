// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Fragment, type ReactNode } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import { useMoney } from '../common.tsx';
import { useTaxRows } from './invoice-terms.tsx';

export type Priced = NonNullable<ToolOutput<'payments.documents.open'>['priced']>;
export type PricedLine = Priced['lines'][number];
type Money = PricedLine['total'];
type Choice = { id: string; optional: boolean; pickOne: boolean };

export const CHOICE = 'lines';

export function pick(lines: readonly Choice[], was: ReadonlySet<string>, line: Choice, on: boolean): Set<string> {
  const next = new Set(was);
  if (line.pickOne) for (const l of lines) if (l.pickOne) next.delete(l.id);
  if (on) next.add(line.id);
  else next.delete(line.id);
  return next;
}

export const stillToPick = (lines: readonly Choice[], chosen: ReadonlySet<string>): boolean => lines.some((l) => l.pickOne) && !lines.some((l) => l.pickOne && chosen.has(l.id));

export function lineGroups<L extends Choice>(lines: readonly L[]): { key: 'fixed' | 'pickOne' | 'extras'; lines: L[] }[] {
  return [
    { key: 'fixed' as const, lines: lines.filter((l) => !l.optional) },
    { key: 'pickOne' as const, lines: lines.filter((l) => l.pickOne) },
    { key: 'extras' as const, lines: lines.filter((l) => l.optional && !l.pickOne) },
  ].filter((g) => g.lines.length > 0);
}

const isMoney = (v: unknown): v is Money => typeof v === 'object' && v !== null && 'amountMicros' in v;

function plus<T extends object>(a: T, b: T): T {
  const other = b as Record<string, unknown>;
  return Object.fromEntries(
    Object.entries(a).map(([key, v]) => {
      const more = other[key];
      return [key, isMoney(v) && isMoney(more) ? { ...v, amountMicros: addMicros(v.amountMicros, more.amountMicros) } : v];
    }),
  ) as T;
}

export function withChosen(priced: Priced, chosen: ReadonlySet<string>): Priced {
  const { lines, totals } = priced;
  const taxes = [...totals.taxes];
  let sums = { subtotal: totals.subtotal, total: totals.total };
  for (const line of lines) {
    if (!line.optional || !chosen.has(line.id)) continue;
    sums = plus(sums, { subtotal: line.amount, total: line.total });
    for (const tax of line.taxes) {
      const at = taxes.findIndex((row) => row.rate === tax.rate);
      const row = taxes[at];
      if (row) taxes[at] = plus(row, tax);
      else taxes.push(tax);
    }
  }
  return { lines: lines.filter((l) => !l.optional || chosen.has(l.id)).map((l) => ({ ...l, optional: false, pickOne: false })), totals: { ...totals, ...sums, taxes: taxes.sort((a, b) => a.rate - b.rate) } };
}

export function PickInput({ line, name, className, checked, disabled, onPick }: { line: Choice; name: string; className: string; checked: boolean; disabled: boolean; onPick: (on: boolean) => void }) {
  return line.pickOne ? (
    <input type="radio" name={name} className={className} checked={checked} disabled={disabled} onChange={() => onPick(true)} />
  ) : (
    <input type="checkbox" className={className} checked={checked} disabled={disabled} onChange={(e) => onPick(e.target.checked)} />
  );
}

export function PricedLines({ priced, chosen, onPick }: { priced: Priced; chosen: ReadonlySet<string>; onPick: ((line: PricedLine, on: boolean) => void) | null }) {
  const { t } = useApp();
  const money = useMoney();
  const name = (l: PricedLine): ReactNode => (
    <span className="min-w-0">
      <bdi>{l.name}</bdi>
      {l.quantity === 1 ? null : (
        <span className="block text-text-secondary tabular-nums md:hidden">
          {l.quantity} × {money(l.unitPrice)}
        </span>
      )}
      {l.repeats ? <bdi className="block text-text-secondary">{l.repeats}</bdi> : null}
    </span>
  );
  return (
    <div className="my-3 scroll-mt-40 scroll-mb-24 overflow-x-auto" data-field-id={onPick ? CHOICE : undefined} data-testid="document-lines">
      <table className="w-full border-collapse text-small [&_:is(td,th)+:is(td,th)]:ps-4">
        <thead>
          <tr className="border-b border-border text-text-secondary">
            <th className="py-2 text-start font-medium">{t('money.docEditor.item')}</th>
            <th className="hidden py-2 ps-4 text-end font-medium md:table-cell">{t('money.docEditor.qty')}</th>
            <th className="hidden py-2 ps-4 text-end font-medium md:table-cell">{t('money.signing.price')}</th>
            <th className="py-2 ps-4 text-end font-medium">{t('money.signing.amount')}</th>
          </tr>
        </thead>
        <tbody>
          {lineGroups(priced.lines).map((group) => (
            <Fragment key={group.key}>
              {group.key === 'fixed' ? null : (
                <tr>
                  <th colSpan={4} className="pt-4 pb-1 text-start font-medium text-text">
                    {t(group.key === 'pickOne' ? 'money.estimatePage.pickOne' : 'money.estimatePage.extras')}
                  </th>
                </tr>
              )}
              {group.lines.map((l) => (
                <tr key={l.id} className="border-b border-border align-top">
                  <td className="py-2">
                    {l.optional && onPick ? (
                      <label className="flex min-h-11 cursor-pointer items-center gap-3 md:min-h-0">
                        <PickInput line={l} name="document-pick" className="size-5 shrink-0 accent-accent" checked={chosen.has(l.id)} disabled={false} onPick={(on) => onPick(l, on)} />
                        {name(l)}
                      </label>
                    ) : (
                      name(l)
                    )}
                  </td>
                  <td className="hidden py-2 ps-4 text-end tabular-nums md:table-cell">{l.quantity}</td>
                  <td className="hidden py-2 ps-4 text-end tabular-nums md:table-cell">{money(l.unitPrice)}</td>
                  <td className="py-2 ps-4 text-end tabular-nums max-md:align-middle">{money(l.amount)}</td>
                </tr>
              ))}
            </Fragment>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function PricedTotals({ totals }: { totals: Priced['totals'] }) {
  const { t } = useApp();
  const money = useMoney();
  const taxRows = useTaxRows();
  return (
    <dl className="my-2 ms-auto grid w-64 grid-cols-2 gap-1 text-small" data-testid="document-totals">
      <dt className="text-text-secondary">{t('money.docEditor.subtotal')}</dt>
      <dd className="text-end tabular-nums">{money(totals.subtotal)}</dd>
      {taxRows(totals.taxes, totals.subtotal.amountMicros - totals.discountTotal.amountMicros === totals.total.amountMicros).map((row) => (
        <Fragment key={row.label}>
          <dt className="text-text-secondary">{row.label}</dt>
          <dd className="text-end tabular-nums">{money(row.amount)}</dd>
        </Fragment>
      ))}
      <dt className="font-medium">{t('money.docEditor.total')}</dt>
      <dd className="text-end font-medium tabular-nums">{money(totals.total)}</dd>
    </dl>
  );
}
