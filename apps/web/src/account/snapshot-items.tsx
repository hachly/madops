// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, cn, Icon, Notice } from '@mados/ui';
import { ChevronDown } from 'lucide-react';
import { useState } from 'react';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

export type ItemKind = NonNullable<ToolInput<'snapshots.apply'>['skip']>[number]['kind'];

export interface PickKind {
  kind: ItemKind;
  items: { id: string; name: string; needs?: readonly string[]; isNew?: boolean }[];
}

export const kindWord = (kind: ItemKind): MessageKey =>
  kind === 'campaign-template' ? 'shared.kind.campaign-template' : kind === 'course' ? 'portal.item.kind.course' : `snapshots.kind.${kind}`;

export function useHolds() {
  const { t, format } = useApp();
  return (s: { latestVersion: number; versions: readonly { version: number; counts: Record<string, number> }[] }) =>
    Object.entries((s.versions.find((v) => v.version === s.latestVersion) ?? s.versions[s.versions.length - 1])?.counts ?? {})
      .filter(([, n]) => n > 0)
      .map(([kind, n]) => t('agency.clients.startHolds', { what: t(kindWord(kind as ItemKind)), count: format.number(n) }))
      .join(', ');
}

export function SnapshotWarnings({ warnings, testId }: { warnings: readonly string[]; testId: string }) {
  const { t } = useApp();
  if (warnings.length === 0) return null;
  const list = (
    <ul className="flex flex-col gap-1">
      {warnings.map((w) => (
        <li key={w}>{w}</li>
      ))}
    </ul>
  );
  return <Notice tone="warning" title={t('snapshots.update.warnings', { count: warnings.length })} description={list} data-testid={testId} />;
}

export function sourceWord(source: { kind: 'own' | 'shared' | 'purchased' | 'starter' } | 'starter'): MessageKey | null {
  if (source === 'starter') return 'snapshots.pick.source.starter';
  return source.kind === 'shared' ? 'snapshots.pick.source.shared' : source.kind === 'purchased' ? 'snapshots.pick.source.purchased' : null;
}

export function skipOf(kinds: readonly PickKind[], off: ReadonlySet<string>): NonNullable<ToolInput<'snapshots.apply'>['skip']> {
  const out: NonNullable<ToolInput<'snapshots.apply'>['skip']> = [];
  for (const k of kinds) {
    const left = k.items.filter((i) => off.has(i.id));
    if (left.length === 0) continue;
    if (left.length === k.items.length) out.push({ kind: k.kind, all: true });
    else for (const i of left) out.push({ kind: k.kind, sourceId: i.id });
  }
  return out;
}

export const skipLeavesNothing = (kinds: readonly PickKind[], off: ReadonlySet<string>) => off.size > 0 && kinds.every((k) => k.items.every((i) => off.has(i.id)));

export function itemsOf(kinds: readonly PickKind[], off: ReadonlySet<string>): ToolInput<'snapshots.create'>['items'] {
  const out: ToolInput<'snapshots.create'>['items'] = [];
  for (const k of kinds) {
    const on = k.items.filter((i) => !off.has(i.id));
    if (on.length === 0) continue;
    if (on.length === k.items.length) out.push({ kind: k.kind, all: true });
    else for (const i of on) out.push({ kind: k.kind, id: i.id });
  }
  return out;
}

export function ItemsPicker({ kinds, off, onChange, testId }: { kinds: readonly PickKind[]; off: ReadonlySet<string>; onChange: (off: Set<string>) => void; testId?: string }) {
  const { t } = useApp();
  const [open, setOpen] = useState<string[]>([]);
  const names = new Map(kinds.flatMap((k) => k.items.map((i) => [i.id, i.name] as const)));
  const set = (ids: readonly string[], leave: boolean) => {
    const next = new Set(off);
    for (const id of ids) {
      if (leave) next.add(id);
      else next.delete(id);
    }
    onChange(next);
  };
  return (
    <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid={testId}>
      {kinds.map((k) => {
        const ids = k.items.map((i) => i.id);
        const chosen = ids.filter((id) => !off.has(id)).length;
        const unfolded = open.includes(k.kind);
        const fresh = k.items.filter((i) => i.isNew).length;
        const word = t(kindWord(k.kind));
        return (
          <li key={k.kind} data-kind={k.kind}>
            <div className="flex items-center gap-2 px-2 py-1.5">
              <Button
                variant="ghost"
                size="icon-sm"
                disabled={ids.length === 0}
                aria-expanded={unfolded}
                aria-label={unfolded ? t('snapshots.pick.close', { kind: word }) : t('snapshots.pick.open', { kind: word })}
                onClick={() => setOpen((all) => (all.includes(k.kind) ? all.filter((x) => x !== k.kind) : [...all, k.kind]))}
              >
                <Icon icon={ChevronDown} size="sm" className={cn('transition-transform', !unfolded && '-rotate-90 rtl:rotate-90')} />
              </Button>
              <span className="flex min-w-0 flex-1 items-center gap-2 text-body-medium text-text">
                <span className="truncate">{word}</span>
                {fresh > 0 ? <Badge tone="accent">{t('snapshots.pick.new', { count: fresh })}</Badge> : null}
              </span>
              <span className="font-mono text-mono-small text-text-muted" data-testid="pick-count">
                {t('snapshots.pick.count', { chosen: String(chosen), total: String(ids.length) })}
              </span>
              <Button size="sm" variant="ghost" disabled={ids.length === 0 || chosen === ids.length} onClick={() => set(ids, false)}>
                {t('snapshots.pick.selectAll')}
              </Button>
              <Button size="sm" variant="ghost" disabled={chosen === 0} onClick={() => set(ids, true)}>
                {t('snapshots.pick.skip')}
              </Button>
            </div>
            {unfolded ? (
              <ul className="flex flex-col border-t border-border">
                {k.items.map((i) => {
                  const users = off.has(i.id) ? kinds.flatMap((x) => x.items).filter((u) => !off.has(u.id) && (u.needs ?? []).includes(i.id)) : [];
                  return (
                    <li key={i.id} className="flex flex-col gap-0.5 py-1.5 ps-12 pe-3">
                      <label className="flex items-center gap-2 text-body text-text">
                        <Checkbox checked={!off.has(i.id)} onCheckedChange={(on) => set([i.id], on !== true)} />
                        <span className="min-w-0 truncate">{i.name}</span>
                        {i.isNew ? <Badge tone="accent">{t('snapshots.pick.isNew')}</Badge> : null}
                      </label>
                      {users.length > 0 ? <span className="ps-6 text-small text-warning">{t('snapshots.pick.usedBy', { list: users.map((u) => names.get(u.id) ?? '').join(', ') })}</span> : null}
                    </li>
                  );
                })}
              </ul>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}
