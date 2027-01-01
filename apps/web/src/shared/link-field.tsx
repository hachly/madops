// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, Input, type ComboboxOption } from '@mados/ui';
import { CalendarCheck, ClipboardList, CreditCard, FileText, Link2, Package, Tag, Video, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useToast } from '../shell/toasts.tsx';
import { errorOf } from '../api/tools.ts';
import { checkoutLink } from './checkout-link.ts';

export type LinkTarget = ToolOutput<'sites.link-targets.list'>['targets'][number];

const ICONS: Record<LinkTarget['kind'], LucideIcon> = { page: FileText, form: ClipboardList, webinar: Video, calendar: CalendarCheck, offer: Tag, product: Package, 'payment-link': CreditCard };
const OTHER = 'another-address';
const EXAMPLE = /^https?:\/\/([^/]+\.)?example\.(com|net|org)([/?#]|$)/i;
const WHOLE = /^([a-z][a-z0-9+.-]*:|[/#]|\{\{)/i;
const DOMAIN = /^[^\s/]+\.[a-z]{2,}([/?#]\S*)?$/i;

export function LinkField({ id, value, onChange, label, pages = [], placeholder, disabled = false, testId }: { id?: string; value: string; onChange: (url: string) => void; label: string; pages?: readonly { id: string; name: string; path: string }[]; placeholder?: string; disabled?: boolean; testId?: string }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [other, setOther] = useState(false);
  const [query, setQuery] = useState('');
  const [making, setMaking] = useState(false);
  const read = useToolQuery('sites.link-targets.list', {});
  const here = pages.map((p): LinkTarget => ({ kind: 'page', id: p.id, name: p.name, of: null, url: p.path }));
  const targets = [...here, ...(read.data?.targets ?? []).filter((x) => !pages.some((p) => p.id === x.id))];
  const keyOf = (x: LinkTarget) => `${x.kind}:${x.id}`;
  const unset = value.trim() === '' || EXAMPLE.test(value);
  const chosen = unset ? undefined : targets.find((x) => x.url === value);
  const typed = query.trim();
  const words = (x: LinkTarget) => x.name || t('shared.link.unnamed');
  const kindOf = (x: LinkTarget) => t(`shared.link.kind.${x.kind}` as MessageKey);
  const found = targets.filter((x) => `${words(x)} ${x.of ?? ''} ${kindOf(x)}`.toLocaleLowerCase().includes(typed.toLocaleLowerCase()));
  const address = WHOLE.test(typed) ? typed : DOMAIN.test(typed) ? `https://${typed}` : null;
  const options: ComboboxOption[] = [
    ...found.map((x) => ({ id: keyOf(x), label: words(x), hint: [x.of, kindOf(x)].filter(Boolean).join(' · '), icon: ICONS[x.kind] })),
    { id: OTHER, label: address ?? t('shared.link.other'), icon: Link2 },
  ];
  const choose = async (key: string | null) => {
    if (key === OTHER) {
      setOther(true);
      if (address) onChange(address);
      else if (!other && (chosen || unset)) onChange('');
      return;
    }
    const target = targets.find((x) => keyOf(x) === key);
    if (!target) return;
    setOther(false);
    if (target.url !== null) return onChange(target.url);
    setMaking(true);
    try {
      const url = await checkoutLink(api, target.offerId ?? '', target.id);
      if (url) onChange(url);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setMaking(false);
    }
  };
  const asInput = read.error !== null || other || (!unset && !chosen && read.data !== undefined);
  return (
    <div className="flex min-w-0 flex-1 flex-col gap-1">
      {read.error === null ? (
        <Combobox
          {...(id && !asInput ? { id } : {})}
          options={options}
          value={asInput ? OTHER : chosen ? keyOf(chosen) : null}
          onQueryChange={setQuery}
          loading={read.loading && targets.length === 0}
          disabled={disabled || making}
          onValueChange={(key) => void choose(key)}
          text={{ label, placeholder: t('shared.link.pick'), search: t('shared.link.search'), empty: t('shared.link.none') }}
          {...(testId ? { testId: `${testId}-pick` } : {})}
        />
      ) : null}
      {asInput ? (
        <Input {...(id ? { id } : {})} type="url" aria-label={label} autoFocus={other} value={unset && !other ? '' : value} placeholder={placeholder ?? 'https://'} disabled={disabled} onChange={(e) => { setOther(true); onChange(e.target.value); }} onBlur={() => (DOMAIN.test(value.trim()) ? onChange(`https://${value.trim()}`) : undefined)} onKeyDown={(e) => e.stopPropagation()} {...(testId ? { 'data-testid': testId } : {})} />
      ) : null}
    </div>
  );
}
