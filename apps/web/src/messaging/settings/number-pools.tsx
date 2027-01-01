// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Mono, Notice, Skeleton, Textarea } from '@mados/ui';
import { Copy, Hash, Plus, Settings2, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { AnswerPicker, AnswerText, answeringComplete, type Answering, type MenuChoice } from '../phone/target-picker.tsx';
import { PlaceField, placeInput, type PlaceChoice } from './number-place.tsx';
import { displayPhone } from '@mados/shared/phone';
import { useWholeList } from '../../shared/pages.tsx';

interface Pool {
  id: string;
  name: string;
  numberIds: string[];
  ring: Answering;
  allowedHosts: string[];
  script: string;
}

const READS = ['number-pools.list', 'phone-numbers.list'] as const;
const MAX_SIZE = 50;

const hostsIn = (text: string) => text.split(/[,\s]+/).filter(Boolean);
const sizeOf = (text: string) => Math.max(1, Math.min(MAX_SIZE, Number.parseInt(text || '0', 10) || 1));

function PoolDialog({ pool, onClose, menus }: { pool: Pool | null; onClose: () => void; menus: readonly MenuChoice[] }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(pool?.name ?? '');
  const [size, setSize] = useState(String(pool?.numberIds.length ?? 4));
  const [place, setPlace] = useState<PlaceChoice | null>(null);
  const [websites, setWebsites] = useState(pool?.allowedHosts.join(', ') ?? '');
  const [ring, setRing] = useState<Answering>(pool?.ring ?? { kind: 'voicemail' });
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const onError = (error: ToolCallError) => {
    setProblem(error.message);
    return true;
  };
  const save = async () => {
    setProblem(null);
    setBusy(true);
    const count = sizeOf(size);
    const allowedHosts = hostsIn(websites);
    const done = pool
      ? await change({
          tool: 'number-pools.update',
          input: {
            id: pool.id,
            ...(name.trim() && name.trim() !== pool.name ? { name: name.trim() } : {}),
            ...(count !== pool.numberIds.length ? { size: count } : {}),
            ...(JSON.stringify(ring) !== JSON.stringify(pool.ring) ? { ring } : {}),
            ...(allowedHosts.join() !== pool.allowedHosts.join() ? { allowedHosts } : {}),
          },
          done: (p) => t('messaging.pools.saved', { name: p.name }),
          refresh: READS,
          onError,
        })
      : await change({
          tool: 'number-pools.create',
          input: { name: name.trim(), size: count, ring, allowedHosts, ...placeInput(place) },
          done: (p) => t('messaging.pools.created', { name: p.name, count: p.numberIds.length }),
          refresh: READS,
          onError,
        });
    setBusy(false);
    if (done.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={pool ? t('messaging.pools.edit', { name: pool.name }) : t('messaging.pools.new')} {...(pool ? {} : { description: t('messaging.pools.newDescription') })} closeLabel={t('shell.close')} className="max-w-xl">
        <div className="flex flex-col gap-3" data-testid="pool-dialog">
          <FieldRow label={t('messaging.pools.name')} htmlFor="pool-name">
            <Input id="pool-name" value={name} placeholder={t('messaging.pools.namePlaceholder')} onChange={(e) => setName(e.target.value)} data-testid="pool-name" />
          </FieldRow>
          <FieldRow label={t('messaging.pools.size')} htmlFor="pool-size">
            <Input id="pool-size" type="number" min={1} max={MAX_SIZE} className="w-24 font-mono" value={size} onChange={(e) => setSize(e.target.value)} data-testid="pool-size" />
          </FieldRow>
          {pool ? null : <PlaceField id="pool-area" country="US" type="local" value={place} onChange={setPlace} testId="pool-area" />}
          {pool ? <p className="text-caption text-text-muted">{t('messaging.pools.resizeHint')}</p> : null}
          <FieldRow label={t('messaging.pools.ring')}>
            <AnswerPicker id="pool-ring" label={t('messaging.pools.ring')} value={ring} menus={menus} onChange={setRing} />
          </FieldRow>
          <FieldRow label={t('messaging.pools.websites')} htmlFor="pool-websites">
            <Input id="pool-websites" value={websites} placeholder={t('messaging.pools.websitesPlaceholder')} onChange={(e) => setWebsites(e.target.value)} data-testid="pool-websites" />
            <p className="pt-1 text-caption text-text-muted">{t('messaging.pools.websitesHint')}</p>
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.pools.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || !name.trim() || !answeringComplete(ring)} onClick={() => void save()} data-testid="pool-save">
              {pool ? t('records.save') : t('messaging.pools.buy', { count: sizeOf(size) })}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function DeletePoolDialog({ pool, onClose }: { pool: Pool; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const remove = async () => {
    const done = await change({ tool: 'number-pools.delete', input: { id: pool.id }, done: () => t('messaging.pools.deleted', { name: pool.name }), refresh: READS });
    if (done.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.pools.deleteTitle', { name: pool.name })} description={t('messaging.pools.deleteHint')} closeLabel={t('shell.close')}>
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="danger" onClick={() => void remove()} data-testid="pool-delete-confirm">
            {t('messaging.pools.delete')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function ScriptBox({ pool }: { pool: Pool }) {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const toast = useToast();
  const [websites, setWebsites] = useState('');
  const { script } = pool;
  const allowedHosts = hostsIn(websites);
  const add = () => change({ tool: 'number-pools.update', input: { id: pool.id, allowedHosts }, done: (p) => t('messaging.pools.saved', { name: p.name }), refresh: READS });
  const copy = () =>
    void navigator.clipboard.writeText(script).then(
      () => toast({ message: t('messaging.pools.copied') }),
      () => toast({ message: t('messaging.pools.copyFailed'), tone: 'danger' }),
    );
  return (
    <div className="flex flex-col gap-1">
      {pool.allowedHosts.length ? (
        <span className="text-caption text-text-muted">{t('messaging.pools.scriptHint')}</span>
      ) : (
        <FieldRow label={t('messaging.pools.websitesFirst')} htmlFor={`pool-add-${pool.id}`}>
          <div className="flex items-center gap-2">
            <Input id={`pool-add-${pool.id}`} className="max-w-sm" value={websites} placeholder={t('messaging.pools.websitesPlaceholder')} disabled={refused !== null} onChange={(e) => setWebsites(e.target.value)} data-testid="pool-add-website" />
            <Button variant="secondary" disabled={refused !== null || allowedHosts.length === 0} onClick={() => void add()} data-testid="pool-add-website-save">
              {t('records.save')}
            </Button>
          </div>
        </FieldRow>
      )}
      <div className="flex items-start gap-2">
        <Textarea readOnly value={script} className="min-h-12 flex-1 font-mono text-mono-meta" aria-label={t('messaging.pools.script')} data-testid="pool-script" />
        <Button size="icon-sm" variant="ghost" aria-label={t('messaging.pools.copy')} onClick={copy}>
          <Icon icon={Copy} size="sm" />
        </Button>
      </div>
    </div>
  );
}

export function NumberPoolsSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const list = useWholeList('number-pools.list', 'pools', {});
  const numbers = useToolQuery('phone-numbers.list', {});
  const menusRead = useWholeList('ivr.list', 'menus', {});
  const [editing, setEditing] = useState<Pool | 'new' | null>(null);
  const [deleting, setDeleting] = useState<Pool | null>(null);
  const pools = list.data?.pools ?? [];
  const menus = menusRead.data?.menus ?? [];
  const numberOf = (id: string) => numbers.data?.numbers.find((n) => n.id === id);

  return (
    <SettingsSection width="form" data-testid="settings-number-pools">
      <SectionHeader
        title={t('settings.section.number-pools')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setEditing('new')} data-testid="pool-new">
            <Icon icon={Plus} size="sm" />
            {t('messaging.pools.new')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      <SettingsList>
      {list.loading && !list.data ? (
        <Skeleton className="m-4 h-16" />
      ) : pools.length === 0 ? (
        <EmptyState icon={Hash} title={t('messaging.pools.empty')} />
      ) : (
        <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.number-pools')}>
          {pools.map((p) => (
            <li key={p.id} className="flex flex-col gap-3 px-4 py-4" data-testid="pool-row">
              <div className="flex items-start justify-between gap-2">
                <span className="flex min-w-0 flex-col gap-0.5">
                  <span className="flex flex-wrap items-center gap-2">
                    <span className="truncate text-body-medium text-text">{p.name}</span>
                    <Badge tone="neutral">{t('messaging.pools.count', { count: p.numberIds.length })}</Badge>
                  </span>
                  <span className="text-small text-text-muted">
                    <AnswerText value={p.ring} menus={menus} />
                  </span>
                </span>
                <span className="flex shrink-0 items-center gap-1">
                  <Button size="icon-sm" variant="ghost" disabled={readOnly} aria-label={t('messaging.pools.edit', { name: p.name })} onClick={() => setEditing(p)} data-testid="pool-edit">
                    <Icon icon={Settings2} size="sm" />
                  </Button>
                  <Button size="icon-sm" variant="ghost" disabled={readOnly} aria-label={t('messaging.pools.deleteNamed', { name: p.name })} onClick={() => setDeleting(p)} data-testid="pool-delete">
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </span>
              </div>
              <ul className="flex flex-wrap gap-1" aria-label={t('messaging.pools.numbers')}>
                {p.numberIds.map((id) => (
                  <li key={id}>
                    <Mono className="rounded-sm border border-border px-1.5 py-0.5 text-mono-meta text-text-secondary">{numberOf(id)?.number ? displayPhone(numberOf(id)?.number ?? '') : t('messaging.pools.numberGone')}</Mono>
                  </li>
                ))}
              </ul>
              <ScriptBox pool={p} />
            </li>
          ))}
        </ul>
      )}
      </SettingsList>
      {editing ? <PoolDialog key={editing === 'new' ? 'new' : editing.id} pool={editing === 'new' ? null : editing} menus={menus} onClose={() => setEditing(null)} /> : null}
      {deleting ? <DeletePoolDialog pool={deleting} onClose={() => setDeleting(null)} /> : null}
    </SettingsSection>
  );
}
