// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, cn, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { ChevronDown, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';
import { menuGroups, moduleIcons, moduleText, type ModuleId } from '../menu.ts';
import { useSettingsChange } from '../settings/access.tsx';
import { menuName } from '../shell/features.ts';
import { FormDialog } from './parts.tsx';
import { useRightsWords } from './scope-picker.tsx';

export const ACTIONS = ['view', 'create', 'edit', 'delete', 'export', 'send', 'publish', 'refund', 'manage-settings'] as const;
export type Action = (typeof ACTIONS)[number];
export type Rights = Record<string, Action[]>;

export interface Role {
  id: string;
  name: string;
  builtIn: 'owner' | 'admin' | 'user' | null;
  rights: Rights;
  onlyAssigned: boolean;
  hiddenFields: string[];
}

export type RoleEditing = { role: Role } | { seed: Role | null };

const MODULE_HOME: Readonly<Record<string, ModuleId>> = {
  conversations: 'conversations',
  email: 'conversations',
  phone: 'conversations',
  tickets: 'conversations',
  'help-centre': 'conversations',
  calendars: 'calendars',
  contacts: 'contacts',
  notes: 'contacts',
  'custom-objects': 'contacts',
  companies: 'companies',
  opportunities: 'opportunities',
  tasks: 'tasks',
  projects: 'tasks',
  payments: 'payments',
  orders: 'payments',
  billing: 'payments',
  wallet: 'payments',
  'client-plans': 'payments',
  reselling: 'payments',
  rebilling: 'payments',
  ai: 'ai-agents',
  marketing: 'marketing',
  affiliates: 'marketing',
  workflows: 'automation',
  sites: 'sites',
  builder: 'sites',
  media: 'sites',
  memberships: 'memberships',
  reputation: 'reputation',
  reporting: 'reporting',
};

type GroupId = (typeof menuGroups)[number]['id'] | 'settings';

interface RightsCard {
  id: ModuleId;
  icon: LucideIcon;
  modules: string[];
}

function cardsOf(modules: readonly string[]): { group: GroupId; cards: RightsCard[] }[] {
  const placed = new Set<string>();
  const groups: { group: GroupId; cards: RightsCard[] }[] = menuGroups.map((g) => ({
    group: g.id,
    cards: g.modules.flatMap((id): RightsCard[] => {
      const own = modules.filter((m) => MODULE_HOME[m] === id);
      for (const m of own) placed.add(m);
      return own.length === 0 ? [] : [{ id, icon: moduleIcons[id], modules: own }];
    }),
  }));
  const rest = modules.filter((m) => !placed.has(m));
  if (rest.length > 0) groups.push({ group: 'settings', cards: [{ id: 'settings', icon: moduleIcons.settings, modules: rest }] });
  return groups.filter((g) => g.cards.length > 0);
}

const actionsOf = (module: string): readonly Action[] => (module === 'orders' ? ['view', 'edit'] : ACTIONS);
const copyOf = (rights: Rights): Rights => Object.fromEntries(Object.entries(rights).map(([m, a]) => [m, [...a]]));

export function RoleDialog({ editing, roles, modules, onClose, onDuplicate }: { editing: RoleEditing; roles: Role[]; modules: string[]; onClose: () => void; onDuplicate: (role: Role) => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const existing = 'role' in editing ? editing.role : null;
  const seed = 'seed' in editing ? editing.seed : null;
  const readOnly = existing !== null && existing.builtIn !== null;
  const roleName = (r: Role) => (r.builtIn ? t(`team.role.${r.builtIn}`) : r.name);
  const [name, setName] = useState(existing ? roleName(existing) : seed ? t('roles.editor.copyName', { name: roleName(seed) }) : '');
  const [rights, setRights] = useState<Rights>(copyOf(existing?.rights ?? seed?.rights ?? {}));
  const [onlyAssigned, setOnlyAssigned] = useState(existing?.onlyAssigned ?? seed?.onlyAssigned ?? false);
  const [hiddenFields, setHiddenFields] = useState(existing?.hiddenFields ?? seed?.hiddenFields ?? []);
  const [copiedFrom, setCopiedFrom] = useState('');
  const [q, setQ] = useState('');
  const [open, setOpen] = useState<string[]>([]);
  const known = modules.flatMap((m) => (m === 'payments' ? [m, 'orders'] : [m]));
  const all = [...known, ...Object.keys(rights).filter((m) => !known.includes(m))];
  const nameOf = useRightsWords().module;
  const cardName = (card: RightsCard) => t(card.id === 'settings' ? moduleText(card.id).name : menuName(card.id));
  const match = q.trim().toLowerCase();
  const groups = cardsOf(all);
  const shownOf = (card: RightsCard) => (match === '' || cardName(card).toLowerCase().includes(match) ? card.modules : card.modules.filter((m) => nameOf(m).toLowerCase().includes(match) || m.includes(match)));
  const anyShown = groups.some((g) => g.cards.some((c) => shownOf(c).length > 0));
  const onOf = (m: string) => (m === 'orders' ? actionsOf(m).filter((a) => rights['payments']?.includes(a) || rights[m]?.includes(a)) : (rights[m] ?? []));
  const setModules = (list: readonly string[], on: boolean) => setRights((now) => ({ ...now, ...Object.fromEntries(list.map((m) => [m, on ? [...actionsOf(m)] : []])) }));
  const toggle = (module: string, action: Action, on: boolean) =>
    setRights((now) => {
      const next = new Set(now[module] ?? []);
      if (on) next.add(action);
      else next.delete(action);
      return { ...now, [module]: ACTIONS.filter((a) => next.has(a)) };
    });
  const copyFrom = (id: string) => {
    const from = roles.find((r) => r.id === id);
    if (!from) return;
    setCopiedFrom(id);
    setRights(copyOf(from.rights));
    setOnlyAssigned(from.onlyAssigned);
    setHiddenFields((now) => [...new Set([...now, ...from.hiddenFields])]);
  };
  const actionOf = useRightsWords().action;
  const saysOf = (card: RightsCard, shown: readonly string[]) =>
    shown
      .filter((m) => onOf(m).length > 0)
      .map((m) => {
        const says = onOf(m).length === actionsOf(m).length ? t('team.roles.everything') : onOf(m).map(actionOf).join(', ');
        return nameOf(m) === cardName(card) ? says : t('roles.editor.moduleSays', { module: nameOf(m), rights: says });
      })
      .join(' · ');
  const nothingOn = existing === null && Object.values(rights).every((a) => a.length === 0);
  const jump = (group: GroupId) => document.getElementById(`role-group-${group}`)?.scrollIntoView({ block: 'start', behavior: 'smooth' });
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="role-dialog"
      wide
      keepOpen={readOnly}
      title={existing ? (readOnly ? roleName(existing) : t('team.roles.edit', { name: existing.name })) : t('team.roles.create')}
      submit={readOnly ? t('roles.editor.duplicate') : existing ? t('wallet.save') : t('team.roles.createSubmit')}
      disabled={!readOnly && (!name.trim() || nothingOn)}
      fields={['name']}
      onSubmit={async () => {
        if (readOnly && existing) {
          onDuplicate(existing);
          return null;
        }
        const clean = Object.fromEntries(Object.entries(rights).filter(([, a]) => a.length > 0));
        const done = () => t('team.roles.saved', { name: name.trim() });
        const onError = () => true;
        const result = existing
          ? await change({ tool: 'roles.update', input: { id: existing.id, name: name.trim(), rights: clean, onlyAssigned, hiddenFields }, done, refresh: ['roles.list'], manage: false, onError })
          : await change({ tool: 'roles.create', input: { name: name.trim(), rights: clean, onlyAssigned, hiddenFields }, done, refresh: ['roles.list'], manage: false, onError });
        return result.ok ? null : result.error;
      }}
    >
      {(error) => (
        <>
          {readOnly ? <Notice tone="info" title={t('roles.editor.builtInNote')} data-testid="role-built-in" /> : null}
          <FieldRow label={t('team.roles.name')} htmlFor="role-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="role-name" autoFocus={!readOnly} disabled={readOnly} value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          {readOnly ? null : (
            <FieldRow label={t('roles.editor.copyFrom')} htmlFor="role-copy-from">
              <Select value={copiedFrom} onValueChange={copyFrom}>
                <SelectTrigger id="role-copy-from" data-testid="role-copy-from">
                  <SelectValue placeholder={t('roles.editor.copyFromPlaceholder')} />
                </SelectTrigger>
                <SelectContent>
                  {roles
                    .filter((r) => r.id !== existing?.id)
                    .map((r) => (
                      <SelectItem key={r.id} value={r.id}>
                        {roleName(r)}
                      </SelectItem>
                    ))}
                </SelectContent>
              </Select>
            </FieldRow>
          )}
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={onlyAssigned} disabled={readOnly} onCheckedChange={setOnlyAssigned} aria-label={t('team.roles.onlyAssigned')} />
            {t('team.roles.onlyAssigned')}
          </label>
          <div className="flex flex-wrap items-center gap-2">
            <Input type="search" className="basis-full sm:min-w-0 sm:flex-1 sm:basis-0" aria-label={t('team.roles.search')} placeholder={t('team.roles.search')} value={q} onChange={(e) => setQ(e.target.value)} data-testid="role-search" />
            <nav aria-label={t('roles.editor.jump')} className="flex flex-wrap gap-1">
              {groups.map((g) => (
                <Button key={g.group} size="sm" variant="ghost" onClick={() => jump(g.group)} data-testid={`role-jump-${g.group}`}>
                  {t(`roles.editor.group.${g.group}`)}
                </Button>
              ))}
            </nav>
          </div>
          <div className={cn('flex flex-col gap-4 overflow-y-auto', nothingOn ? 'max-h-88' : 'max-h-96')} data-testid="role-rights">
            {anyShown ? null : <p className="py-6 text-center text-body text-text-muted">{t('roles.editor.noMatch', { q: q.trim() })}</p>}
            {groups.map((g) => {
              const cards = g.cards.filter((c) => shownOf(c).length > 0);
              return cards.length === 0 ? null : (
                <section key={g.group} id={`role-group-${g.group}`} className="flex flex-col gap-2" aria-labelledby={`role-group-${g.group}-title`}>
                  <h3 id={`role-group-${g.group}-title`} className="text-small font-medium text-text-muted">
                    {t(`roles.editor.group.${g.group}`)}
                  </h3>
                  {cards.map((card) => {
                    const shown = shownOf(card);
                    const on = shown.reduce((n, m) => n + onOf(m).length, 0);
                    const total = shown.reduce((n, m) => n + actionsOf(m).length, 0);
                    const unfolded = match !== '' || open.includes(card.id);
                    const label = cardName(card);
                    return (
                      <div key={card.id} className="rounded-lg border border-border bg-surface" data-testid={`role-card-${card.id}`}>
                        <div className="flex items-center gap-3 px-3 py-2">
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-expanded={unfolded}
                            aria-label={unfolded ? t('roles.editor.fold', { group: label }) : t('roles.editor.unfold', { group: label })}
                            onClick={() => setOpen((now) => (now.includes(card.id) ? now.filter((id) => id !== card.id) : [...now, card.id]))}
                            data-testid={`role-card-${card.id}-fold`}
                          >
                            <Icon icon={ChevronDown} size="sm" className={cn('transition-transform', !unfolded && '-rotate-90 rtl:rotate-90')} />
                          </Button>
                          <Icon icon={card.icon} size="sm" className="text-text-muted" />
                          <div className="min-w-0 flex-1">
                            <p className="truncate text-body-medium text-text">{label}</p>
                            {on > 0 && on < total ? (
                              <p className="line-clamp-2 text-small text-text-secondary" data-testid={`role-card-${card.id}-says`}>
                                {saysOf(card, shown)}
                              </p>
                            ) : null}
                          </div>
                          <Badge tone={on === 0 ? 'neutral' : 'accent'} data-testid={`role-card-${card.id}-count`}>
                            {t('roles.editor.count', { on: String(on), total: String(total) })}
                          </Badge>
                          <Checkbox
                            checked={on === total ? true : on > 0 ? 'indeterminate' : false}
                            disabled={readOnly}
                            onCheckedChange={(next) => setModules(shown, next === true)}
                            aria-label={t('roles.editor.cardAll', { group: label })}
                            data-testid={`role-card-${card.id}-all`}
                          />
                        </div>
                        {unfolded ? (
                          <ul className="flex flex-col divide-y divide-border border-t border-border">
                            {shown.map((m) => {
                              const mine = onOf(m);
                              return (
                                <li key={m} className="flex flex-col gap-2 px-3 py-2.5" data-module={m}>
                                  <div className="flex items-center gap-2">
                                    <Checkbox
                                      checked={mine.length === actionsOf(m).length ? true : mine.length > 0 ? 'indeterminate' : false}
                                      disabled={readOnly}
                                      onCheckedChange={(next) => setModules([m], next === true)}
                                      aria-label={t('team.roles.allFor', { module: nameOf(m) })}
                                      data-testid={`role-all-${m}`}
                                    />
                                    <span className="min-w-0 flex-1 truncate text-body text-text">{nameOf(m)}</span>
                                    <span className="font-mono text-mono-small text-text-muted">{t('team.roles.rightsOn', { on: String(mine.length), total: String(actionsOf(m).length) })}</span>
                                  </div>
                                  <div className="flex flex-wrap gap-x-4 gap-y-1.5 ps-6">
                                    {actionsOf(m).map((a) => (
                                      <label key={a} className="flex items-center gap-1.5 text-small text-text-secondary">
                                        <Checkbox
                                          checked={mine.includes(a)}
                                          disabled={readOnly || (m === 'orders' && rights['payments']?.includes(a) === true)}
                                          onCheckedChange={(next) => toggle(m, a, next === true)}
                                          aria-label={t('team.roles.right', { module: nameOf(m), action: t(`team.action.${a}`) })}
                                        />
                                        {t(`team.action.${a}`)}
                                      </label>
                                    ))}
                                  </div>
                                </li>
                              );
                            })}
                          </ul>
                        ) : null}
                      </div>
                    );
                  })}
                </section>
              );
            })}
          </div>
          {nothingOn ? <p className="text-small text-text-muted">{t('roles.editor.nothingOn')}</p> : null}
        </>
      )}
    </FormDialog>
  );
}
