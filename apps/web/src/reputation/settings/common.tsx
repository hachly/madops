// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ReactNode } from 'react';

export function SectionTitle({ title, description, actions }: { title: string; description?: string; actions?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="flex min-w-0 flex-col gap-0.5">
        <h2 className="text-title-sm text-text">{title}</h2>
        {description ? <p className="text-body text-text-muted">{description}</p> : null}
      </div>
      {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
    </div>
  );
}

export function Block({ title, actions, children, testId, active }: { title: string; actions?: ReactNode; children: ReactNode; testId?: string; active?: boolean }) {
  return (
    <section className="flex flex-col gap-4 rounded-lg border border-border p-4" {...(testId ? { 'data-testid': testId } : {})} {...(active === undefined ? {} : { 'data-active': active ? 'yes' : 'no' })}>
      <SectionTitle title={title} {...(actions ? { actions } : {})} />
      {children}
    </section>
  );
}
