// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { Choice, num, NumberField, obj, str, type FormProps } from './fields.tsx';

const UNITS = ['minutes', 'hours', 'days'] as const;
type Unit = (typeof UNITS)[number];

export function DripForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const every = obj(step['every']);
  const unit: Unit = (UNITS as readonly string[]).includes(str(every['unit'])) ? (str(every['unit']) as Unit) : 'hours';
  const amount = num(every['amount']) ?? 1;
  return (
    <>
      <NumberField label={t('automation.panel.drip.batchSize')} min={1} value={num(step['batchSize'])} readOnly={readOnly} onChange={(n) => set({ batchSize: Math.max(1, Math.trunc(n ?? 1)) })} />
      <div className="grid grid-cols-2 gap-2">
        <NumberField label={t('automation.panel.drip.every')} min={1} value={amount} readOnly={readOnly} onChange={(n) => set({ every: { amount: Math.max(1, Math.trunc(n ?? 1)), unit } })} />
        <Choice label={t('automation.panel.unit')} value={unit} options={UNITS} disabled={readOnly} words={(u) => t(`automation.unit.${u}` as MessageKey)} onChange={(u) => set({ every: { amount, unit: u } }, false)} />
      </div>
    </>
  );
}
