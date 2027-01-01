// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, Menu, MenuContent, MenuItem, MenuTrigger } from '@mados/ui';
import { ChevronDown, type LucideIcon } from 'lucide-react';
import { createContext, useCallback, useContext, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';

export interface BulkAction {
  id: string;
  icon: LucideIcon;
  label: string;
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
}

interface Bar {
  inMenu: ReadonlySet<string>;
  put: (action: BulkAction) => void;
  drop: (id: string) => void;
}

const BarContext = createContext<Bar | null>(null);

export function BulkButton({ id, icon, label, onSelect, danger = false, disabled = false }: BulkAction) {
  const bar = useContext(BarContext);
  const put = bar?.put;
  const drop = bar?.drop;
  const select = useRef(onSelect);
  useLayoutEffect(() => {
    select.current = onSelect;
  });
  useLayoutEffect(() => put?.({ id, icon, label, danger, disabled, onSelect: () => select.current() }), [put, id, icon, label, danger, disabled]);
  useLayoutEffect(() => () => drop?.(id), [drop, id]);
  if (bar?.inMenu.has(id)) return null;
  return (
    <Button variant="ghost" size="sm" className={cn('shrink-0', danger && 'text-danger hover:text-danger')} disabled={disabled} onClick={onSelect} data-testid={id} data-bulk-action={id}>
      <Icon icon={icon} size="sm" />
      {label}
    </Button>
  );
}

const GAP = 4;

export function BulkBar({ lead, more, label, children }: { lead: ReactNode; more: readonly BulkAction[]; label: string; children: ReactNode }) {
  const { t } = useApp();
  const row = useRef<HTMLDivElement>(null);
  const widths = useRef(new Map<string, number>());
  const [actions, setActions] = useState<ReadonlyMap<string, BulkAction>>(new Map());
  const [room, setRoom] = useState(0);
  const [inMenu, setInMenu] = useState<ReadonlySet<string>>(new Set());

  const put = useCallback((action: BulkAction) => setActions((was) => new Map(was).set(action.id, action)), []);
  const drop = useCallback((id: string) => setActions((was) => new Map([...was].filter(([key]) => key !== id))), []);
  const bar = useMemo(() => ({ inMenu, put, drop }), [inMenu, put, drop]);

  useLayoutEffect(() => {
    const el = row.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setRoom(el.clientWidth));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    const el = row.current;
    if (!el) return;
    for (const button of el.querySelectorAll<HTMLElement>('[data-bulk-action]')) widths.current.set(button.dataset['bulkAction'] ?? '', button.offsetWidth);
    const part = (name: string) => el.querySelector<HTMLElement>(`[data-bulk-part="${name}"]`)?.offsetWidth ?? 0;
    let left = el.clientWidth - part('lead') - GAP;
    const order = [...actions.values()].filter((a) => widths.current.has(a.id));
    const all = order.reduce((sum, a) => sum + (widths.current.get(a.id) ?? 0) + GAP, 0);
    const over = new Set<string>();
    if (more.length > 0 || all > left) {
      left -= part('more') || 80;
      for (const action of order) {
        left -= (widths.current.get(action.id) ?? 0) + GAP;
        if (left < 0) over.add(action.id);
      }
    }
    setInMenu((was) => (was.size === over.size && [...over].every((id) => was.has(id)) ? was : over));
  }, [actions, room, more.length, lead]);

  const moved = [...actions.values()].filter((a) => inMenu.has(a.id));
  const menu = [...moved.filter((a) => !a.danger), ...more, ...moved.filter((a) => a.danger)];
  return (
    <div ref={row} className="flex w-full min-w-0 items-center gap-1 whitespace-nowrap md:w-auto md:flex-1" role="toolbar" aria-label={label} data-testid="bulk-bar">
      <div className="shrink-0" data-bulk-part="lead">
        {lead}
      </div>
      <div className="flex min-w-0 items-center gap-1 overflow-hidden empty:hidden">
        <BarContext.Provider value={bar}>{children}</BarContext.Provider>
      </div>
      {menu.length ? (
        <Menu>
          <MenuTrigger asChild>
            <Button variant="ghost" size="sm" className="shrink-0" data-testid="bulk-more" data-bulk-part="more">
              {t('records.bulk.more')}
              <Icon icon={ChevronDown} size="sm" strong />
            </Button>
          </MenuTrigger>
          <MenuContent align="start">
            {menu.map((a) => (
              <MenuItem key={a.id} disabled={a.disabled ?? false} className={cn(a.danger && 'text-danger')} onSelect={a.onSelect} data-testid={a.id}>
                <Icon icon={a.icon} size="sm" />
                {a.label}
              </MenuItem>
            ))}
          </MenuContent>
        </Menu>
      ) : null}
    </div>
  );
}
