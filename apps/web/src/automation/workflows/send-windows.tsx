// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, FieldRow, Icon, Input, Label, Notice, Skeleton, Switch } from '@mados/ui';
import { Plus } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';

export interface SendWindow {
  purpose: string;
  window: { opens: string; closes: string } | null;
  capPerDay: number | null;
  lockedByAccount: boolean;
}

const READS = ['workflows.send-windows.get'] as const;
const INFORMATIONAL = 'informational:';

export function purposeName(purpose: string, t: ReturnType<typeof useApp>['t']): string {
  if (purpose === 'marketing') return t('automation.sendWindows.marketing');
  const name = purpose.startsWith(INFORMATIONAL) ? purpose.slice(INFORMATIONAL.length).replace(/-/g, ' ') : purpose;
  return t('automation.sendWindows.informational', { name });
}

export function typeName(type: string, t: ReturnType<typeof useApp>['t']): string {
  return type === 'marketing' ? t('automation.type.marketing') : purposeName(type, t);
}

export function SendWindowsSection() {
  const { t } = useApp();
  const api = useApi();
  const query = useToolQuery('workflows.send-windows.get', {});
  const [added, setAdded] = useState<string[]>([]);
  const [name, setName] = useState('');
  const listed = query.data?.windows ?? [];
  const extra = added.filter((p) => !listed.some((w) => w.purpose === p)).map((purpose): SendWindow => ({ purpose, window: null, capPerDay: null, lockedByAccount: false }));
  const slug = name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '');
  const add = () => {
    if (!slug) return;
    setAdded((now) => [...now, `${INFORMATIONAL}${slug}`]);
    setName('');
  };
  return (
    <div className="flex flex-col gap-4" data-testid="send-windows">
      <SectionHeader title={t('settings.section.send-windows')} />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {!query.data && !query.error ? <Skeleton className="h-32 w-full" /> : null}
      {[...listed, ...extra].map((w) => (
        <WindowCard key={`${w.purpose} ${JSON.stringify(w)}`} window={w} accountScope={api.accountScope} />
      ))}
      {query.data ? (
        <form
          className="flex flex-wrap items-end gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            add();
          }}
        >
          <div className="flex min-w-0 flex-1 flex-col gap-1 sm:max-w-xs">
            <Label htmlFor="send-window-purpose">{t('automation.sendWindows.addLabel')}</Label>
            <Input id="send-window-purpose" placeholder={t('automation.sendWindows.addPlaceholder')} value={name} onChange={(e) => setName(e.target.value)} data-testid="send-window-new-purpose" />
          </div>
          <Button type="submit" size="sm" disabled={!slug} data-testid="send-window-add">
            <Icon icon={Plus} size="sm" />
            {t('automation.sendWindows.add')}
          </Button>
        </form>
      ) : null}
    </div>
  );
}

function WindowCard({ window: w, accountScope }: { window: SendWindow; accountScope: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [on, setOn] = useState(w.window !== null);
  const [opens, setOpens] = useState(w.window?.opens ?? '09:00');
  const [closes, setCloses] = useState(w.window?.closes ?? '20:00');
  const [cap, setCap] = useState(w.capPerDay === null ? '' : String(w.capPerDay));
  const [lock, setLock] = useState(w.lockedByAccount);
  const [error, setError] = useState<ToolCallError | null>(null);
  const locked = w.lockedByAccount && !accountScope;
  const capNumber = cap.trim() === '' ? null : Number(cap);
  const capValid = capNumber === null || (Number.isInteger(capNumber) && capNumber > 0);
  const changed =
    on !== (w.window !== null) || (on && (opens !== w.window?.opens || closes !== w.window.closes)) || capNumber !== w.capPerDay || (accountScope && lock !== w.lockedByAccount);
  const id = w.purpose.replace(/[^a-z0-9]+/gi, '-');
  const save = () => {
    setError(null);
    void change({
      tool: 'workflows.send-windows.update',
      input: { purpose: w.purpose, window: on ? { opens, closes } : null, capPerDay: capNumber, ...(accountScope ? { lock } : {}) },
      done: () => t('automation.sendWindows.saved', { purpose: purposeName(w.purpose, t) }),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <Card data-testid="send-window" data-purpose={w.purpose}>
      <div className="flex flex-col gap-3 p-4">
        <h3 className="text-body-medium text-text">{purposeName(w.purpose, t)}</h3>
        {error && !fieldError('window.opens') && !fieldError('window.closes') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
        <div className="flex items-center gap-2">
          <Switch id={`window-on-${id}`} checked={on} disabled={locked} onCheckedChange={setOn} data-testid="send-window-on" />
          <Label htmlFor={`window-on-${id}`}>{t('automation.sendWindows.only')}</Label>
        </div>
        {on ? (
          <div className="flex flex-wrap items-start gap-x-3 gap-y-1">
            <div className="flex flex-col gap-1">
              <Label htmlFor={`window-opens-${id}`}>{t('automation.sendWindows.opens')}</Label>
              <Input id={`window-opens-${id}`} type="time" className="w-32 font-mono" value={opens} disabled={locked} onChange={(e) => setOpens(e.target.value)} data-testid="send-window-opens" />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor={`window-closes-${id}`}>{t('automation.sendWindows.closes')}</Label>
              <Input id={`window-closes-${id}`} type="time" className="w-32 font-mono" value={closes} disabled={locked} onChange={(e) => setCloses(e.target.value)} data-testid="send-window-closes" />
            </div>
            {fieldError('window.closes') ?? fieldError('window.opens') ? (
              <p className="basis-full text-small text-danger" role="alert">
                {fieldError('window.closes') ?? fieldError('window.opens')}
              </p>
            ) : null}
          </div>
        ) : null}
        <FieldRow label={t('automation.sendWindows.cap')} htmlFor={`window-cap-${id}`} error={capValid ? fieldError('capPerDay') : t('automation.sendWindows.capInvalid')}>
          <Input
            id={`window-cap-${id}`}
            inputMode="numeric"
            className="w-32 font-mono"
            placeholder={t('automation.sendWindows.noCap')}
            value={cap}
            disabled={locked}
            onChange={(e) => setCap(e.target.value)}
            data-testid="send-window-cap"
          />
        </FieldRow>
        {accountScope ? (
          <div className="flex items-start gap-2">
            <Switch id={`window-lock-${id}`} checked={lock} onCheckedChange={setLock} data-testid="send-window-lock" />
            <Label htmlFor={`window-lock-${id}`}>{t('automation.sendWindows.lock')}</Label>
          </div>
        ) : null}
        {locked ? null : (
          <div>
            <Button size="sm" variant="primary" disabled={!changed || !capValid} onClick={save} data-testid="send-window-save">
              {t('automation.sendWindows.save')}
            </Button>
          </div>
        )}
      </div>
    </Card>
  );
}
