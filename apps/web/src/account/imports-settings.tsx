// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, FileDrop, Input, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { FileInput } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import type { ToolCallError } from '../api/tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection } from '../settings/section.tsx';
import { CrmImportsCard } from './import-sources.tsx';
import { errorOf, Loaded } from './parts.tsx';

interface KindCount {
  made: number;
  updated: number;
  skipped: number;
}

interface HistoryImport {
  id: string;
  status: 'running' | 'finished' | 'removed' | 'stopped';
  source: string | null;
  fileName: string;
  format: 'json' | 'csv' | 'api';
  total: number;
  written: number;
  skipped: number;
  byKind: { message: number; call: number; booking: number; payment: number; optOut: number };
  problems: { row: number; kind: string; reason: string; name?: string | null }[];
  startedAt: string;
  finishedAt: string | null;
  removableUntil: string | null;
  removedAt: string | null;
  origin?: 'file' | 'api';
  phase?: string | null;
  records?: Record<'company' | 'contact' | 'opportunity' | 'appointment' | 'note' | 'task', KindCount> | null;
  notes?: string[];
  waiting?: { reason: string; until: string } | null;
}

const KINDS = ['message', 'call', 'booking', 'payment', 'optOut'] as const;
const RECORD_KINDS = ['company', 'contact', 'opportunity', 'appointment', 'note', 'task'] as const;
const STATUS_TONE = { running: 'accent', finished: 'success', removed: 'neutral', stopped: 'danger' } as const;

function base64Of(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result.replace(/^data:[^,]*,/, '') : '');
    reader.onerror = () => reject(reader.error ?? new Error('read'));
    reader.readAsDataURL(file);
  });
}

export function ImportsSection() {
  const { t } = useApp();
  const api = useApi();
  const [file, setFile] = useState<File | null>(null);
  const [source, setSource] = useState('');
  const [limit, setLimit] = useState(20);
  const history = useToolQuery('imports.list', { limit });
  const refresh = history.refresh;
  const running = history.data?.imports.some((i) => i.status === 'running') ?? false;
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(), 2000);
    return () => window.clearInterval(timer);
  }, [running, refresh]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const { allowed } = useAllowed(['contacts.imports.list']);
  const csv = useToolQuery('contacts.imports.list', allowed?.has('contacts.imports.list') === true ? { limit: 10 } : null);
  const csvImports = csv.data?.imports ?? [];

  const start = async () => {
    if (!file) return;
    setBusy(true);
    setError(null);
    try {
      const contentBase64 = await base64Of(file);
      await api.change('imports.start', { file: { name: file.name, contentBase64 }, ...(source.trim() ? { source: source.trim() } : {}) });
      api.cache.invalidate('imports.list');
      setFile(null);
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };

  return (
    <SettingsSection width="form" data-testid="settings-imports">
      <SectionHeader title={t('settings.section.imports')} description={t('imports.description')} />
      <CrmImportsCard />
      <SettingsCard
        title={t('imports.new')}
        footer={
          <Button variant="primary" size="lg" disabled={!file || busy} onClick={() => void start()} data-testid="import-start">
            {t('imports.start')}
          </Button>
        }
      >
        <SettingsCardBody>
          <div className="sm:col-span-2">
            <FileDrop accept=".json,.csv,application/json,text/csv" onFiles={(files) => setFile(files[0] ?? null)} disabled={busy} text={{ choose: t('imports.choose'), hint: t('imports.hint') }}>
              {file ? <p className="text-small text-text">{file.name}</p> : null}
            </FileDrop>
          </div>
          <SettingsField label={t('imports.source')} htmlFor="import-source" error={error?.fieldMessage('source') ?? null}>
            <Input id="import-source" value={source} onChange={(e) => setSource(e.target.value)} placeholder={t('imports.sourcePlaceholder')} />
          </SettingsField>
          {error && !error.fieldMessage('source') ? <Notice tone="danger" className="sm:col-span-2" title={t('account.refused')} description={error.message} data-testid="import-refused" /> : null}
        </SettingsCardBody>
      </SettingsCard>
      {csvImports.length > 0 ? <ContactImportsCard imports={csvImports} /> : null}
      <Loaded query={history} rows={2}>
        {(data) =>
          data.imports.length === 0 ? (
            csvImports.length > 0 ? null : (
              <EmptyState icon={FileInput} title={t('imports.none')} />
            )
          ) : (
            <ul className="flex flex-col gap-3" data-testid="imports">
              {data.imports.map((i) => (
                <li key={i.id}>
                  <ImportCard i={i} />
                </li>
              ))}
              {data.cursor !== null && limit < 50 ? (
                <li>
                  <Button size="sm" variant="ghost" onClick={() => setLimit(50)} data-testid="imports-more">
                    {t('imports.more')}
                  </Button>
                </li>
              ) : null}
            </ul>
          )
        }
      </Loaded>
    </SettingsSection>
  );
}

type ContactImport = ToolOutput<'contacts.imports.list'>['imports'][number];

function ContactImportsCard({ imports }: { imports: readonly ContactImport[] }) {
  const { t, format } = useApp();
  const { subAccountId } = useParams({ strict: false });
  return (
    <SettingsCard
      title={t('imports.contacts.title')}
      data-testid="imports-contacts"
      aside={
        subAccountId ? (
          <Button asChild size="sm" variant="ghost">
            <Link to="/s/$subAccountId/contacts" params={{ subAccountId }} data-testid="imports-contacts-open">
              {t('imports.contacts.open')}
            </Link>
          </Button>
        ) : undefined
      }
    >
      <ul className="flex flex-col gap-2 py-4">
        {imports.map((i) => (
          <li key={i.id} className="flex flex-wrap items-center gap-2 text-body text-text-secondary" data-testid="imports-contacts-row">
            {t(i.warned > 0 ? 'imports.contacts.rowWarned' : 'imports.contacts.row', {
              file: i.fileName,
              when: format.date(new Date(i.createdAt)),
              added: format.number(i.added),
              updated: format.number(i.updated),
              rejected: format.number(i.rejected),
              warned: format.number(i.warned),
            })}
            {i.undone ? <Badge tone="neutral">{t('imports.contacts.undone')}</Badge> : null}
          </li>
        ))}
      </ul>
    </SettingsCard>
  );
}

function ImportCard({ i }: { i: HistoryImport }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  return (
    <SettingsCard
      data-testid="import"
      data-status={i.status}
      data-file={i.fileName}
      title={
        <span className="inline-flex flex-wrap items-center gap-2">
          {i.fileName}
          {i.source && i.origin !== 'api' ? <span className="text-small text-text-muted">{t('imports.from', { source: i.source })}</span> : null}
          <Badge tone={STATUS_TONE[i.status]}>{t(`imports.status.${i.status}` as MessageKey)}</Badge>
        </span>
      }
      aside={
        (i.status === 'finished' && i.removableUntil) || (i.status === 'stopped' && i.origin === 'api') ? (
          <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'imports.remove', input: { id: i.id }, refresh: ['imports.list'], done: () => t('imports.removed') })} data-testid="import-remove">
            {t('imports.remove')}
          </Button>
        ) : undefined
      }
    >
      <div className="flex flex-col gap-3 px-6 py-4">
        {i.origin === 'api' && i.records ? (
          <>
            {i.status === 'running' && i.phase ? (
              <p className="text-body text-text-secondary" data-testid="import-progress">
                {t('imports.crm.reading', { kind: t(`imports.crm.kindName.${i.phase}` as MessageKey), written: format.number(i.written) })}
              </p>
            ) : null}
            {i.waiting ? <Notice tone="warning" title={t('imports.crm.waiting', { time: format.time(new Date(i.waiting.until)) })} description={i.waiting.reason} data-testid="import-waiting" /> : null}
            {i.status === 'stopped' ? <Notice tone="danger" title={t('imports.crm.stopped')} description={t('imports.crm.stoppedHow')} data-testid="import-stopped" /> : null}
            <ul className="flex flex-wrap gap-x-4 gap-y-1 text-small text-text-secondary" data-testid="import-records">
              {RECORD_KINDS.map((k) => {
                const c = i.records?.[k];
                return c && c.made + c.updated + c.skipped > 0 ? (
                  <li key={k}>{t(`imports.crm.count.${k}` as MessageKey, { made: format.number(c.made), updated: format.number(c.updated), skipped: format.number(c.skipped) })}</li>
                ) : null;
              })}
            </ul>
            {(i.notes ?? []).map((n) => (
              <p key={n} className="text-small text-text-muted">
                {n}
              </p>
            ))}
          </>
        ) : (
          <>
            <p className="text-body text-text-secondary" data-testid="import-progress">
              {t('imports.progress', { written: format.number(i.written), skipped: format.number(i.skipped), total: format.number(i.total) })}
            </p>
            <ul className="flex flex-wrap gap-x-4 gap-y-1 text-small text-text-secondary">
              {KINDS.map((k) => (
                <li key={k}>{t(`imports.kind.${k}` as MessageKey, { count: format.number(i.byKind[k]) })}</li>
              ))}
            </ul>
          </>
        )}
        {i.removableUntil ? <p className="text-small text-text-muted">{t('imports.removableUntil', { date: format.date(new Date(i.removableUntil)) })}</p> : null}
        {i.problems.length > 0 ? (
          <Table data-testid="import-problems">
            <TableHeader>
              <TableRow>
                <TableHead>{t('imports.row')}</TableHead>
                <TableHead>{t('imports.kindColumn')}</TableHead>
                <TableHead>{t('imports.why')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {i.problems.map((p) => (
                <TableRow key={p.row}>
                  <TableCell className="font-mono">{format.number(p.row)}</TableCell>
                  <TableCell>{p.name ? `${p.kind}: ${p.name}` : p.kind}</TableCell>
                  <TableCell className="text-text-secondary">{p.reason}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : null}
      </div>
    </SettingsCard>
  );
}
