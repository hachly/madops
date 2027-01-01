// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Mono, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useState } from 'react';
import { modelName } from '../ai/models.ts';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useCountryName } from '../shared/country-picker.tsx';
import { Loaded } from './parts.tsx';
import { useUnitPrice } from './selling-parts.tsx';

type Kind = ToolInput<'rebilling.prices.list'>['item'];

export function useItemWords(): (wanted: string) => string {
  const { t } = useApp();
  const countryName = useCountryName();
  return (wanted) => {
    const item = wanted.replace(/^ai\.(?:voice\..+|partner\..+\.minute)$/, 'ai.voice').replace(/^(voice\.conference)\..+$/, '$1');
    const own = t(`wallet.item.${item}` as MessageKey);
    if (own) return own;
    const words = /^ai\.(?:m|partner)\.(.+?)(?:\.(in|out|cached))?$/.exec(item);
    if (words?.[1]) return t(`wallet.item.model${words[2] ? `.${words[2]}` : ''}` as MessageKey, { model: modelName(words[1]) });
    const abroad = /^((?:sms|mms|voice)\.(?:out|in)|number\.[a-z-]+\.month)\.([a-z]{2})(?:\..+)?$/.exec(item);
    if (abroad?.[2]) return t('wallet.item.abroad', { item: t(`wallet.item.${abroad[1]}` as MessageKey), country: countryName(abroad[2].toUpperCase()) });
    const kind = /^(sms|mms)\.|^lookup$/.test(item) ? 'texts' : item.startsWith('voice.') ? 'calls' : item === 'ai' || item.startsWith('ai.') ? 'ai' : item.startsWith('email.') ? 'email' : item.startsWith('number.') ? 'numbers' : item.startsWith('a2p.') ? 'registrations' : 'other';
    return t(`wallet.item.kind.${kind}` as MessageKey);
  };
}

const VARIES_ABROAD: readonly Kind[] = ['texts', 'calls', 'numbers'];
const BY_CHARACTERS: readonly string[] = ['ai.speech', 'ai.embed'];

export function KindPrices({ item, markupBps }: { item: Kind; markupBps: number | null }) {
  const { t, format } = useApp();
  const [open, setOpen] = useState(false);
  const kind = t(`agency.rebilling.items.${item}`);
  return (
    <>
      <Button size="sm" variant="ghost" aria-label={t('agency.rebilling.prices.of', { item: kind })} onClick={() => setOpen(true)} data-testid={`rebill-prices-${item}`}>
        {t('agency.rebilling.prices')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent
          title={kind}
          {...(VARIES_ABROAD.includes(item) ? { description: t('agency.rebilling.prices.abroad') } : {})}
          closeLabel={t('shell.close')}
          data-testid="rebill-prices"
        >
          <Prices item={item} markupBps={markupBps} times={markupBps === null ? '' : format.number(markupBps / 10_000)} />
        </DialogContent>
      </Dialog>
    </>
  );
}

function Prices({ item, markupBps, times }: { item: Kind; markupBps: number | null; times: string }) {
  const { t, format } = useApp();
  const words = useItemWords();
  const unit = useUnitPrice();
  const prices = useToolQuery('rebilling.prices.list', { item, ...(markupBps === null ? {} : { markupBps }) });
  const amount = (value: Parameters<typeof unit>[0], { item: of, per }: { item: string; per: number }) =>
    per === 1 ? unit(value) : t(BY_CHARACTERS.includes(of) ? 'agency.rebilling.prices.perCharacters' : 'agency.rebilling.prices.per', { price: unit(value), count: format.number(per) });
  return (
    <Loaded query={prices} rows={5}>
      {(data) => {
        const named = Map.groupBy(data.prices, (p) => words(p.item));
        const each = [...named].sort(([a], [b]) => a.localeCompare(b)).map(([name, all]) => {
          const sorted = all.sort((a, b) => a.ourPrice.amountMicros / a.per - b.ourPrice.amountMicros / b.per);
          const span = (said: (string | null)[]) => (said[0] === said.at(-1) ? said[0] : `${said[0]} – ${said.at(-1)}`);
          return { name, ours: span(sorted.map((p) => amount(p.ourPrice, p))), theirs: span(sorted.map((p) => (p.price ? amount(p.price, p) : null))) };
        });
        return (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('agency.rebilling.item')}</TableHead>
                <TableHead className="text-end">{t('agency.rebilling.youPay')}</TableHead>
                {markupBps === null ? null : <TableHead className="text-end">{t('agency.rebilling.prices.clientPays', { times })}</TableHead>}
              </TableRow>
            </TableHeader>
            <TableBody>
              {each.map((r) => (
                <TableRow key={r.name}>
                  <TableCell className="whitespace-normal text-text">{r.name}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{r.ours}</Mono>
                  </TableCell>
                  {markupBps === null ? null : (
                    <TableCell className="text-end">
                      <Mono className="text-text">{r.theirs ?? '—'}</Mono>
                    </TableCell>
                  )}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        );
      }}
    </Loaded>
  );
}
