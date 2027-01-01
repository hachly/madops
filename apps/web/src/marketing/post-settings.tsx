// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Card, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, cn } from '@mados/ui';
import { useApp } from '../app-context.tsx';
import type { Options } from './post-versions.ts';

export interface PostSetting {
  key: string;
  label: string;
  kind: 'choice' | 'switch' | 'text';
  choices: { value: string; label: string }[];
  maxLength: number | null;
  unset: string;
  unsetValue: boolean | null;
  help: string | null;
  media: 'image' | 'video' | null;
}

export interface SettingsAccount {
  id: string;
  name: string;
  networkLabel: string;
  settings: PostSetting[];
  media: ('image' | 'video')[];
}

const UNSET = '__unset';

export function PostSettings({
  accounts,
  options,
  problems,
  readOnly,
  onChange,
}: {
  accounts: readonly SettingsAccount[];
  options: Readonly<Record<string, Options>>;
  problems: readonly { accountId: string | null; path: string; message: string }[];
  readOnly: (accountId: string) => boolean;
  onChange: (accountId: string, next: Options) => void;
}) {
  const { t } = useApp();
  if (accounts.length === 0) return null;
  return (
    <Card title={t('marketing.post.settings')} data-testid="post-settings">
      <div className="flex flex-col gap-3 p-3">
        {accounts.map((account) => {
          const own = options[account.id] ?? {};
          const set = (key: string, value: string | boolean | null) => {
            const next: Options = Object.fromEntries(Object.entries(own).filter(([k]) => k !== key));
            if (value !== null) next[key] = value;
            onChange(account.id, next);
          };
          const problemFor = (of: SettingsAccount, key: string) => {
            const said = problems.find((p) => p.path === `versions.${of.id}.options.${key}`)?.message ?? null;
            return said !== null && said.startsWith(`${of.name}: `) ? said.slice(of.name.length + 2) : said;
          };
          const shown = account.settings.filter((s) => s.media === null || account.media.length === 0 || account.media.includes(s.media));
          return (
            <section key={account.id} className="flex flex-col gap-3 rounded-md border border-border p-3" data-testid={`post-settings-${account.name}`} aria-label={t('marketing.post.settingsFor', { account: account.name, network: account.networkLabel })}>
              <h3 className="text-body-medium text-text">{t('marketing.post.settingsFor', { account: account.name, network: account.networkLabel })}</h3>
              <div className="grid gap-3 sm:grid-cols-2">
                {shown.map((s) => (
                  <Setting key={s.key} id={`setting-${account.id}-${s.key}`} testId={`post-setting-${s.key}`} setting={s} value={own[s.key]} readOnly={readOnly(account.id)} problem={problemFor(account, s.key)} onChange={(value) => set(s.key, value)} />
                ))}
              </div>
            </section>
          );
        })}
      </div>
    </Card>
  );
}

function Setting({ id, testId, setting, value, readOnly, problem, onChange }: { id: string; testId: string; setting: PostSetting; value: string | number | boolean | null | undefined; readOnly: boolean; problem: string | null; onChange: (value: string | boolean | null) => void }) {
  const { t } = useApp();
  const unset = value === undefined || value === null;
  const notes = (
    <>
      {setting.help ? <p className="text-small text-text-muted">{setting.help}</p> : null}
      {problem ? (
        <p className="text-small text-danger" data-testid={`${testId}-problem`}>
          {problem}
        </p>
      ) : null}
    </>
  );
  if (setting.kind === 'switch') {
    const at = setting.unsetValue ?? false;
    const on = typeof value === 'boolean' ? value : at;
    return (
      <div className="flex flex-col gap-1" data-testid={testId}>
        <label className="flex items-center gap-2 text-body text-text-secondary">
          <Switch checked={on} disabled={readOnly} onCheckedChange={(next) => onChange(next === at ? null : next)} aria-describedby={`${id}-unset`} data-testid={`${testId}-input`} />
          {setting.label}
        </label>
        <p id={`${id}-unset`} className={cn('text-small text-text-muted', !unset && 'sr-only')}>
          {t('marketing.post.settingUnset', { words: setting.unset })}
        </p>
        {notes}
      </div>
    );
  }
  if (setting.kind === 'choice') {
    const raw = typeof value === 'string' || typeof value === 'number' ? String(value) : null;
    const matched = raw === null ? null : (setting.choices.find((c) => c.value.toLowerCase() === raw.trim().toLowerCase())?.value ?? raw);
    const other = matched !== null && !setting.choices.some((c) => c.value === matched);
    return (
      <div className="flex flex-col gap-1" data-testid={testId}>
        <Label htmlFor={id}>{setting.label}</Label>
        <Select value={matched ?? UNSET} disabled={readOnly} onValueChange={(next) => onChange(next === UNSET ? null : next)}>
          <SelectTrigger id={id} data-testid={`${testId}-input`}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={UNSET}>{t('marketing.post.settingUnset', { words: setting.unset })}</SelectItem>
            {other && matched !== null ? <SelectItem value={matched}>{matched}</SelectItem> : null}
            {setting.choices.map((c) => (
              <SelectItem key={c.value} value={c.value}>
                {c.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {notes}
      </div>
    );
  }
  const words = typeof value === 'string' ? value : typeof value === 'number' ? String(value) : '';
  const length = [...words].length;
  return (
    <div className="flex flex-col gap-1 sm:col-span-2" data-testid={testId}>
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={id}>{setting.label}</Label>
        {setting.maxLength !== null ? (
          <span className={cn('font-mono text-mono-small', length > setting.maxLength ? 'text-danger' : 'text-text-muted')} data-testid={`${testId}-count`}>
            {length}/{setting.maxLength}
          </span>
        ) : null}
      </div>
      <Input id={id} value={words} readOnly={readOnly} placeholder={t('marketing.post.settingUnset', { words: setting.unset })} onChange={(e) => onChange(e.target.value === '' ? null : e.target.value)} data-testid={`${testId}-input`} />
      {notes}
    </div>
  );
}
