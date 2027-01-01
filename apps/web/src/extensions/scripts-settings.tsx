// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Label, Mono, Notice, Skeleton, Switch, Textarea } from '@mados/ui';
import { Code2, Eye, EyeOff, Plus, RotateCcw, Upload } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadError, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { previewDraft, previewedDrafts } from './host.tsx';

interface Version {
  version: number;
  status: 'draft' | 'waiting-approval' | 'running' | 'replaced' | 'rolled-back';
  hosts: string[];
  scopes: string[];
  slots: { slot: string; label: string }[];
  sizeBytes: number;
}
interface Script {
  id: string;
  name: string;
  running: number | null;
  versions: Version[];
  switches: { on: boolean };
  runsHere: boolean;
  blockedHosts: string[];
  asks?: { version: number; key: string; hosts: string[]; scopes: string[] }[];
}

const REFRESH = ['scripts.list', 'scripts.source.get', 'needs-attention.list'] as const;
const SLOT_KINDS = ['menu-link', 'button', 'banner', 'widget'] as const;
const STATUS_TONE: Record<Version['status'], 'success' | 'warning' | 'neutral' | 'accent'> = {
  running: 'success',
  'waiting-approval': 'warning',
  draft: 'accent',
  replaced: 'neutral',
  'rolled-back': 'neutral',
};

const words = (text: string) =>
  text
    .split(/[\s,]+/)
    .map((w) => w.trim())
    .filter(Boolean);

function ScriptDialog({ script, onClose }: { script: Script | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const current = script === 'new' ? null : script;
  const [name, setName] = useState('');
  const [source, setSource] = useState('');
  const [hosts, setHosts] = useState('');
  const [scopes, setScopes] = useState('');
  const [slots, setSlots] = useState<string[]>([]);
  const [draft, setDraft] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (script === null) return;
    setError(null);
    setDraft(false);
    const running = current?.versions.find((v) => v.version === current.running) ?? current?.versions.at(-1) ?? null;
    setName(current?.name ?? '');
    setHosts(running?.hosts.join(', ') ?? '');
    setScopes(running?.scopes.join(', ') ?? '');
    setSlots(running?.slots.map((s) => s.slot) ?? []);
    setSource('');
    if (current && running) {
      void api
        .call('scripts.source.get', current.running === running.version ? { id: current.id } : { id: current.id, version: running.version })
        .then((s) => setSource(s.source))
        .catch(() => undefined);
    }
  }, [script, current, api]);

  const save = async () => {
    setBusy(true);
    setError(null);
    const body = { source, hosts: words(hosts), scopes: words(scopes), slots: slots.map((slot) => ({ slot, label: name.trim() || current?.name || slot })) };
    const result = await change({
      tool: current ? 'scripts.publish' : 'scripts.create',
      input: current ? { id: current.id, ...body, ...(draft ? { draft: true } : {}) } : { name: name.trim(), ...body },
      manage: true,
      done: (saved) =>
        saved.versions.at(-1)?.status === 'waiting-approval'
          ? t('scripts.settings.waits', { name: saved.name })
          : current
            ? t(draft ? 'scripts.settings.drafted' : 'scripts.settings.published', { name: current.name })
            : t('scripts.settings.added', { name: name.trim() }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose();
  };

  return (
    <Dialog open={script !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent
        title={current ? t('scripts.settings.newVersion', { name: current.name }) : t('scripts.settings.new')}
        closeLabel={t('shell.close')}
        className="sm:max-w-2xl"
        data-testid="script-dialog"
      >
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error?.beyond('source', 'hosts', 'scopes') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.beyond('source', 'hosts', 'scopes')} /> : null}
          {current ? null : (
            <FieldRow label={t('scripts.settings.name')} htmlFor="script-name">
              <Input id="script-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="script-name" />
            </FieldRow>
          )}
          <FieldRow label={t('scripts.settings.source')} htmlFor="script-source" error={error?.fieldMessage('source') ?? null}>
            <Textarea id="script-source" className="min-h-48 font-mono text-mono-small" spellCheck={false} value={source} onChange={(e) => setSource(e.target.value)} data-testid="script-source" />
          </FieldRow>
          <FieldRow label={t('scripts.settings.hosts')} htmlFor="script-hosts" error={error?.fieldMessage('hosts') ?? null}>
            <Input id="script-hosts" value={hosts} placeholder={t('scripts.settings.hostsPlaceholder')} onChange={(e) => setHosts(e.target.value)} data-testid="script-hosts" />
          </FieldRow>
          <FieldRow label={t('scripts.settings.scopes')} htmlFor="script-scopes" error={error?.fieldMessage('scopes') ?? null}>
            <Input id="script-scopes" value={scopes} placeholder={t('scripts.settings.scopesPlaceholder')} onChange={(e) => setScopes(e.target.value)} data-testid="script-scopes" />
          </FieldRow>
          <FieldRow label={t('scripts.settings.slots')}>
            <div className="flex flex-wrap gap-x-4 gap-y-1 py-1">
              {SLOT_KINDS.map((slot) => (
                <label key={slot} htmlFor={`script-slot-${slot}`} className="flex items-center gap-2 text-body text-text">
                  <Checkbox
                    id={`script-slot-${slot}`}
                    checked={slots.includes(slot)}
                    onCheckedChange={(on) => setSlots((all) => (on === true ? [...all, slot] : all.filter((s) => s !== slot)))}
                  />
                  {t(`scripts.slot.${slot}` as MessageKey)}
                </label>
              ))}
            </div>
          </FieldRow>
          {current ? (
            <div className="flex min-h-control items-center justify-between gap-3 py-1">
              <Label htmlFor="script-draft">{t('scripts.settings.asDraft')}</Label>
              <Switch id="script-draft" checked={draft} onCheckedChange={setDraft} data-testid="script-draft" />
            </div>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !source.trim() || (!current && !name.trim())} data-testid="script-save">
              {current ? (draft ? t('scripts.settings.saveDraft') : t('scripts.settings.publish')) : t('scripts.settings.add')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function AccountScriptsSection() {
  const { t, format } = useApp();
  const api = useApi();
  const query = useToolQuery('scripts.list', {});
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState<Script | 'new' | null>(null);
  const [approving, setApproving] = useState(false);
  const [previews, setPreviews] = useState(previewedDrafts);
  useEffect(() => {
    const changed = () => setPreviews(previewedDrafts());
    window.addEventListener('mados-scripts-preview', changed);
    return () => window.removeEventListener('mados-scripts-preview', changed);
  }, []);
  const scripts = query.data?.scripts ?? [];

  const setOn = (script: Script | null, on: boolean) =>
    void change({
      tool: 'scripts.switches.set',
      input: script ? { id: script.id, on } : { on },
      manage: true,
      done: () => (script ? (on ? t('scripts.settings.turnedOn', { name: script.name }) : t('scripts.settings.turnedOff', { name: script.name })) : on ? t('scripts.settings.allOn') : t('scripts.settings.allOff')),
      refresh: REFRESH,
    });
  const run = async (script: Script, version: number, ask?: string) => {
    setApproving(ask !== undefined);
    await change({
      tool: 'scripts.rollback',
      input: { id: script.id, version, ...(ask === undefined ? {} : { ask }) },
      manage: true,
      done: (now) =>
        now.running === version
          ? t(ask === undefined ? 'scripts.settings.rolledBack' : 'scripts.settings.approved', { name: script.name, version: format.number(version) })
          : t('scripts.settings.waits', { name: script.name }),
      refresh: REFRESH,
      onError: () => {
        api.cache.invalidate(...REFRESH);
        return false;
      },
    });
    setApproving(false);
  };

  return (
    <div className="flex flex-col gap-4" data-testid="settings-account-scripts">
      <SectionHeader
        title={t('settings.section.account-scripts')}
        actions={
          <Button variant="primary" onClick={() => setEditing('new')} data-testid="new-script">
            <Icon icon={Plus} size="sm" />
            {t('scripts.settings.new')}
          </Button>
        }
      />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {query.data ? (
        <div className="flex min-h-control items-center justify-between gap-3 rounded-md border border-border bg-surface px-3 py-2">
          <Label htmlFor="scripts-all">{t('scripts.settings.allSwitch')}</Label>
          <Switch id="scripts-all" checked={query.data.allOn} onCheckedChange={(on) => setOn(null, on)} data-testid="scripts-all" />
        </div>
      ) : null}
      {query.loading ? (
        <Skeleton className="h-24 w-full rounded-md" />
      ) : scripts.length === 0 ? (
        <EmptyState icon={Code2} title={t('scripts.settings.none')} className="rounded-md border border-border" />
      ) : (
        scripts.map((script) => (
          <Card
            key={script.id}
            title={script.name}
            data-testid="script-row"
            data-name={script.name}
            actions={
              <>
                <Button size="sm" variant="ghost" onClick={() => setEditing(script)} data-testid="script-new-version">
                  <Icon icon={Upload} size="sm" />
                  <span className="max-md:sr-only">{t('scripts.settings.newVersionShort')}</span>
                </Button>
                <Switch checked={script.switches.on} onCheckedChange={(on) => setOn(script, on)} aria-label={t('scripts.settings.runs', { name: script.name })} data-testid="script-on" />
              </>
            }
          >
            {script.blockedHosts.length ? <Notice tone="warning" className="m-3" title={t('scripts.settings.blocked', { hosts: script.blockedHosts.join(', ') })} /> : null}
            <ul className="flex flex-col">
              {[...script.versions].reverse().map((v) => {
                const previewing = previews[script.id] === v.version;
                const ask = script.asks?.find((a) => a.version === v.version);
                const asked = ask ? [...ask.hosts, ...ask.scopes] : [];
                const stopped = v.status === 'running' && !(query.data?.allOn && script.switches.on);
                return (
                  <li key={v.version} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="script-version" data-version={v.version}>
                    <Mono className="text-mono-meta text-text">{t('scripts.settings.version', { version: format.number(v.version) })}</Mono>
                    <Badge tone={stopped ? 'neutral' : STATUS_TONE[v.status]}>{t(stopped ? 'scripts.status.stopped' : (`scripts.status.${v.status}` as MessageKey))}</Badge>
                    <span className="min-w-0 flex-1 truncate text-small text-text-muted">
                      {[v.hosts.length ? t('scripts.settings.hostsList', { hosts: v.hosts.join(', ') }) : null, v.scopes.length ? t('scripts.settings.scopesList', { scopes: v.scopes.join(', ') }) : null]
                        .filter(Boolean)
                        .join(' · ')}
                    </span>
                    {v.status === 'draft' ? (
                      <Button size="sm" variant={previewing ? 'secondary' : 'ghost'} aria-pressed={previewing} onClick={() => previewDraft(script.id, previewing ? null : v.version)} data-testid="script-preview">
                        <Icon icon={previewing ? EyeOff : Eye} size="sm" />
                        {previewing ? t('scripts.settings.stopPreview') : t('scripts.settings.preview')}
                      </Button>
                    ) : null}
                    {v.status === 'replaced' || v.status === 'rolled-back' ? (
                      <Button size="sm" variant="ghost" onClick={() => void run(script, v.version)} data-testid="script-rollback">
                        <Icon icon={RotateCcw} size="sm" />
                        {t('scripts.settings.rollback')}
                      </Button>
                    ) : null}
                    {ask ? (
                      <div className="flex w-full flex-wrap items-center justify-between gap-2" data-testid="script-asks">
                        <span className="min-w-0 break-words text-small text-text">{asked.length ? t('scripts.settings.asks', { list: asked.join(', ') }) : null}</span>
                        <Button size="sm" variant="primary" disabled={approving} onClick={() => void run(script, v.version, ask.key)} data-testid="script-approve">
                          {t('scripts.settings.approve')}
                        </Button>
                      </div>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          </Card>
        ))
      )}
      <ScriptDialog script={editing} onClose={() => setEditing(null)} />
    </div>
  );
}

export function SubAccountScriptsSection() {
  const { t } = useApp();
  const query = useToolQuery('scripts.list', {});
  const scripts = query.data?.scripts ?? [];
  return (
    <div className="flex flex-col gap-4" data-testid="settings-scripts">
      <SectionHeader title={t('settings.section.scripts')} />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {query.loading ? (
        <Skeleton className="h-24 w-full rounded-md" />
      ) : scripts.length === 0 ? (
        <EmptyState icon={Code2} title={t('scripts.settings.noneHere')} className="rounded-md border border-border" />
      ) : (
        <ul className="flex flex-col rounded-md border border-border">
          {scripts.map((script) => {
            const running = script.versions.find((v) => v.version === script.running);
            return (
              <li key={script.id} className="flex flex-col gap-1 border-b border-border bg-surface px-3 py-2.5 last:border-b-0" data-testid="script-here" data-name={script.name}>
                <span className="flex flex-wrap items-center gap-2">
                  <span className="text-body-medium text-text">{script.name}</span>
                  <Badge tone={script.runsHere ? 'success' : 'neutral'}>{script.runsHere ? t('scripts.settings.runsHere') : t('scripts.settings.notHere')}</Badge>
                </span>
                {running && (running.hosts.length || running.scopes.length) ? (
                  <span className="text-small text-text-secondary">
                    {[running.hosts.length ? t('scripts.settings.hostsList', { hosts: running.hosts.join(', ') }) : null, running.scopes.length ? t('scripts.settings.scopesList', { scopes: running.scopes.join(', ') }) : null].filter(Boolean).join(' · ')}
                  </span>
                ) : null}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
