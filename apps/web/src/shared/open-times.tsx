// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input } from '@mados/ui';
import { useApp } from '../app-context.tsx';

export interface OpenTime {
  opens: string;
  closes: string;
}

export function OpenTimes({ value, onChange, opens, closes, className = 'w-32', disabled = false }: { value: OpenTime; onChange: (next: OpenTime) => void; opens: string; closes: string; className?: string; disabled?: boolean }) {
  const { t } = useApp();
  const until = value.closes === '24:00' ? '00:00' : value.closes;
  return (
    <>
      <Input type="time" className={className} aria-label={opens} value={value.opens} disabled={disabled} onChange={(e) => onChange({ ...value, opens: e.target.value })} />
      <span className="text-text-muted">{'–'}</span>
      <Input type="time" className={className} aria-label={closes} value={until} disabled={disabled} onChange={(e) => onChange({ ...value, closes: e.target.value })} />
      {until > '00:00' && until <= value.opens ? <span className="text-small text-text-muted">{t('shared.openTimes.nextDay')}</span> : null}
    </>
  );
}
