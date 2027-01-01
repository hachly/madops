// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useState } from 'react';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { Choice, num, NumberField, str, TextField } from './fields.tsx';

const WAYS = ['none', 'days', 'date'] as const;
type Way = (typeof WAYS)[number];

const WORDS: Readonly<Record<Way, MessageKey>> = { none: 'automation.panel.when.none', days: 'automation.panel.when.days', date: 'automation.panel.when.date' };

export function DayField({ label, hint, input, date, days, optional = false, onChange, readOnly }: { label: string; hint?: string; input: Record<string, unknown>; date: string; days: string; optional?: boolean; onChange: (input: Record<string, unknown>, soon: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const [typing, setTyping] = useState(false);
  const { [date]: heldDate, [days]: heldDays, ...rest } = input;
  const way: Way = heldDate !== undefined || typing ? 'date' : heldDays !== undefined || !optional ? 'days' : 'none';
  const pick = (next: Way) => {
    setTyping(next === 'date');
    onChange(next === 'none' ? rest : next === 'days' ? { ...rest, [days]: num(heldDays) ?? 0 } : { ...rest, [date]: str(heldDate) }, false);
  };
  return (
    <>
      <Choice label={label} value={way} options={optional ? WAYS : WAYS.slice(1)} disabled={readOnly} words={(one) => t(WORDS[one])} onChange={pick} {...(hint ? { hint } : {})} />
      {way === 'days' ? <NumberField label={t('automation.panel.when.howMany')} value={num(heldDays)} min={0} readOnly={readOnly} onChange={(next) => onChange({ ...rest, [days]: Math.min(3650, Math.max(0, Math.trunc(next ?? 0))) }, true)} /> : null}
      {way === 'date' ? <TextField label={t('automation.panel.when.which')} value={str(heldDate)} placeholder="2027-01-31" readOnly={readOnly} onChange={(next, soon) => onChange({ ...rest, [date]: next }, soon)} /> : null}
    </>
  );
}
