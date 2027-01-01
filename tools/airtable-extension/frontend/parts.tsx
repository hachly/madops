// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { ReactNode } from 'react';
import type { SubAccount } from './api.ts';

export function Mark({ size = 28 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-hidden="true">
      <rect width="64" height="64" rx="14" className="mark-back" />
      <path className="mark-front" d="M16 46V24h6v3c1.6-2.3 3.9-3.6 6.8-3.6 3 0 5.2 1.3 6.4 3.8 1.7-2.5 4.2-3.8 7.3-3.8 4.7 0 7.5 3 7.5 8.2V46h-6.2V33c0-2.8-1.2-4.2-3.5-4.2-2.6 0-4.1 1.7-4.1 4.7V46H35V33c0-2.8-1.2-4.2-3.5-4.2-2.6 0-4.1 1.7-4.1 4.7V46z" />
    </svg>
  );
}

const PATHS = {
  lock: 'M7 11V8a5 5 0 0 1 10 0v3M6 11h12v9H6z',
  arrow: 'M5 12h14M13 6l6 6-6 6',
  check: 'M5 12.5l4.5 4.5L19 7.5',
  alert: 'M12 8v5M12 16.5v.01M12 3l9.5 17h-19z',
  info: 'M12 11v6M12 7.5v.01M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z',
};

export function Icon({ name }: { name: keyof typeof PATHS }) {
  return (
    <svg className="icon" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}

export function Note({ tone, children }: { tone: 'info' | 'warning' | 'danger'; children: ReactNode }) {
  return (
    <div className={`note ${tone}`} role={tone === 'danger' ? 'alert' : undefined}>
      <Icon name={tone === 'info' ? 'info' : 'alert'} />
      <div>{children}</div>
    </div>
  );
}

export function Labelled({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="labelled">
      <label className="labelled">
        <span className="label">{label}</span>
        {children}
      </label>
      {hint ? <span className="hint">{hint}</span> : null}
    </div>
  );
}

export const calledBy = ({ id, name, brand }: SubAccount): string => name ?? `${brand ? `${brand}, ` : ''}Sub-account ${id}`;

export const count = (n: number, one: string, many = `${one}s`): string => `${n.toLocaleString()} ${n === 1 ? one : many}`;
