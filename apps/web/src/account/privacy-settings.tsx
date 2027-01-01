// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Badge, Button, EmptyState, FieldRow, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Plus, ShieldCheck } from 'lucide-react';
import { useState } from 'react';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { contactKind } from '../records/kinds.ts';
import type { RecordRow } from '../records/types.ts';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsSection, SettingsToggle } from '../settings/section.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { usePhone } from '../shared/use-phone.ts';
import { ExportOffer } from './close-settings.tsx';
import { AppLink, errorOf, FormDialog, Loaded } from './parts.tsx';

type Keep = number | 'kept';

interface ErasureRequest {
  id: string;
  contactId: string;
  source: 'portal' | 'phone' | 'email' | 'letter' | 'other';
  status: 'open' | 'completed' | 'declined';
  deadline: string;
  createdAt: string;
  closedAt: string | null;
  reason: string | null;
}

const SOURCES = ['portal', 'phone', 'email', 'letter', 'other'] as const;

function ContactName({ id }: { id: string }) {
  const { t } = useApp();
  const contact = useNamedToolQuery<RecordRow>(contactKind.tools.get, { id });
  if (contact.error?.code === 'not_found') return <span className="text-text-muted">{t('privacy.erasure.gone')}</span>;
  return <>{contact.data ? contactKind.name(contact.data) || t('records.unnamed') : '…'}</>;
}

function Person({ id }: { id: string }) {
  const contact = useNamedToolQuery<RecordRow>(contactKind.tools.get, { id }).data;
  const email = contact?.['email'];
  const phone = contact?.['phone'];
  return (
    <div className="flex min-w-0 flex-col" data-testid="erasure-person">
      <span className="text-body-medium wrap-anywhere text-text">
        <ContactName id={id} />
      </span>
      <span className="text-small wrap-anywhere text-text-muted"><bdi>{typeof email === 'string' ? email : typeof phone === 'string' ? displayPhone(phone) : null}</bdi></span>
    </div>
  );
}

const READS = ['erasure-requests.list', 'retention.get', 'needs-attention.list'] as const;

export const AGENCY_PRIVACY_TOOLS = ['data-exports.start', 'settings.get', 'retention.get'] as const;
const BUSINESS_PRIVACY_TOOLS = ['data-exports.start', 'retention.get', 'erasure-requests.list'] as const;

export function PrivacySection() {
  const { t } = useApp();
  const api = useApi();
  const reads = api.accountScope ? AGENCY_PRIVACY_TOOLS : BUSINESS_PRIVACY_TOOLS;
  const permissions = useToolQuery('session.get', { tools: [...reads, 'retention.set'] });
  return (
    <SettingsSection width="form" data-testid="settings-privacy">
      <SectionHeader title={t('settings.section.privacy')} />
      <Loaded query={permissions}>
        {({ may }) => reads.some((tool) => may.includes(tool)) ? (
          <>
            {may.includes('data-exports.start') ? <ExportOffer card title={t('privacy.export.title')} /> : null}
            {api.accountScope && may.includes('settings.get') ? <GeminiSearch /> : null}
            {may.includes('retention.get') ? <Retention editable={may.includes('retention.set')} /> : null}
            {!api.accountScope && may.includes('erasure-requests.list') ? <Erasures /> : null}
          </>
        ) : <EmptyState icon={ShieldCheck} title={t('privacy.noAccess')} />}
      </Loaded>
    </SettingsSection>
  );
}

function GeminiSearch() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const setting = useToolQuery('settings.get', { key: 'ai.gemini-web-search' });
  const [saving, setSaving] = useState(false);

  async function update(enabled: boolean) {
    setSaving(true);
    try {
      await change({
        tool: 'settings.gemini-search.set',
        input: { enabled },
        refresh: ['settings.get'],
        done: () => t(enabled ? 'privacy.geminiSearch.enabled' : 'privacy.geminiSearch.disabled'),
      });
    } finally {
      setSaving(false);
    }
  }

  return (
    <SettingsCard title={t('privacy.geminiSearch.title')}>
      <SettingsCardBody>
        <Loaded query={setting} rows={1}>
          {(data) => (
            <SettingsToggle
              htmlFor="gemini-web-search"
              label={t('privacy.geminiSearch.label')}
              control={<Switch id="gemini-web-search" checked={data.value === true} disabled={!data.editable || saving} onCheckedChange={(enabled) => void update(enabled)} />}
            />
          )}
        </Loaded>
      </SettingsCardBody>
    </SettingsCard>
  );
}

function Retention({ editable }: { editable: boolean }) {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const retention = useToolQuery('retention.get', {});
  const keepText = (k: Keep) => (k === 'kept' ? t('privacy.keep.forever') : t('privacy.keep.days', { days: format.number(k) }));
  return (
    <SettingsCard title={t('privacy.retention.title')} data-testid="privacy-retention">
      <div className="flex flex-col px-6 py-2">
        <Loaded query={retention} rows={4}>
          {(data) => (
            <ul className="flex flex-col">
              {data.settings.map((row) => (
                <li key={row.kind} className="flex flex-col gap-2 border-t border-border py-3 first:border-t-0 sm:flex-row sm:items-center sm:justify-between" data-retention={row.kind}>
                  <span className="flex flex-col">
                    <span className="text-body text-text">{t(`privacy.kind.${row.kind}` as MessageKey)}</span>
                    {row.source === 'account' && !api.accountScope ? <span className="text-small text-text-muted">{t('privacy.retention.fromAccount')}</span> : null}
                  </span>
                  <div className="w-full sm:w-48">
                    <Select
                      value={String(row.keep)}
                      disabled={!editable || row.locked}
                      onValueChange={(v) =>
                        void change({
                          tool: 'retention.set',
                          input: { kind: row.kind, keep: v === 'kept' ? 'kept' : Number(v) },
                          refresh: READS,
                          done: () => t('privacy.retention.saved', { kind: t(`privacy.kind.${row.kind}` as MessageKey), keep: keepText(v === 'kept' ? 'kept' : Number(v)) }),
                        })
                      }
                    >
                      <SelectTrigger aria-label={t(`privacy.kind.${row.kind}` as MessageKey)}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {row.choices.map((c) => (
                          <SelectItem key={String(c)} value={String(c)}>
                            {keepText(c)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </Loaded>
      </div>
    </SettingsCard>
  );
}

const STATUS_TONE = { open: 'warning', completed: 'success', declined: 'neutral' } as const;

function Erasures() {
  const { t, format } = useApp();
  const api = useApi();
  const phone = usePhone();
  const { change } = useSettingsChange();
  const requests = useToolQuery('erasure-requests.list', {});
  const [logging, setLogging] = useState(false);
  const [erasing, setErasing] = useState<ErasureRequest | null>(null);
  const [declining, setDeclining] = useState<ErasureRequest | null>(null);
  const contactHref = (id: string) => `/s/${api.subAccountId}/contacts/${id}`;
  const actions = (r: ErasureRequest) =>
    r.status === 'open' ? (
      <div className="flex flex-wrap justify-end gap-1">
        <Button size="sm" variant="danger" onClick={() => setErasing(r)} data-testid={`erasure-complete-${r.id}`}>
          {t('privacy.erasure.erase')}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setDeclining(r)} data-testid={`erasure-decline-${r.id}`}>
          {t('privacy.erasure.decline')}
        </Button>
      </div>
    ) : null;
  const statusOf = (r: ErasureRequest) => <Badge tone={STATUS_TONE[r.status]}>{t(`privacy.erasure.status.${r.status}` as MessageKey)}</Badge>;
  return (
    <SettingsCard
      title={t('privacy.erasure.title')}
      data-testid="privacy-erasures"
      aside={
        <Button size="sm" variant="ghost" onClick={() => setLogging(true)} data-testid="erasure-log-open">
          <Icon icon={Plus} size="sm" />
          {t('privacy.erasure.log')}
        </Button>
      }
    >
      <div className="flex flex-col">
        <Loaded query={requests} rows={2}>
          {(data) =>
            data.requests.length === 0 ? null : phone ? (
              <ul className="flex flex-col px-6 py-2" data-testid="erasure-requests">
                {data.requests.map((r) => (
                  <li key={r.id} className="flex flex-col gap-1.5 border-t border-border py-2.5 first:border-t-0" data-erasure={r.id}>
                    <span className="flex items-center gap-2">
                      <AppLink href={contactHref(r.contactId)} className="text-body-medium text-text hover:underline">
                        <ContactName id={r.contactId} />
                      </AppLink>
                      {statusOf(r)}
                    </span>
                    <span className="text-small text-text-secondary">
                      {t(`privacy.erasure.source.${r.source}` as MessageKey)} · {t('privacy.erasure.due', { date: format.date(new Date(r.deadline)) })}
                    </span>
                    {r.reason ? <span className="text-small text-text-muted">{r.reason}</span> : null}
                    {actions(r)}
                  </li>
                ))}
              </ul>
            ) : (
              <Table data-testid="erasure-requests">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('privacy.erasure.contactColumn')}</TableHead>
                    <TableHead>{t('privacy.erasure.sourceColumn')}</TableHead>
                    <TableHead>{t('privacy.erasure.deadline')}</TableHead>
                    <TableHead>{t('privacy.erasure.statusColumn')}</TableHead>
                    <TableHead className="text-end">
                      <span className="sr-only">{t('privacy.erasure.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.requests.map((r) => (
                    <TableRow key={r.id} data-erasure={r.id}>
                      <TableCell>
                        <AppLink href={contactHref(r.contactId)} className="text-text hover:underline">
                          <ContactName id={r.contactId} />
                        </AppLink>
                      </TableCell>
                      <TableCell className="text-text-secondary">{t(`privacy.erasure.source.${r.source}` as MessageKey)}</TableCell>
                      <TableCell className="whitespace-nowrap">{format.date(new Date(r.deadline))}</TableCell>
                      <TableCell>
                        {statusOf(r)}
                        {r.reason ? <span className="block text-small text-text-muted">{r.reason}</span> : null}
                      </TableCell>
                      <TableCell className="text-end">{actions(r)}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
      </div>
      <LogErasure open={logging} onClose={() => setLogging(false)} />
      <FormDialog
        open={erasing !== null}
        onClose={() => setErasing(null)}
        testId="erasure-erase"
        tone="danger"
        title={t('privacy.erasure.eraseTitle')}
        description={t('privacy.erasure.eraseDescription')}
        submit={t('privacy.erasure.erase')}
        onSubmit={async () => {
          if (!erasing) return null;
          try {
            await api.change('erasure-requests.complete', { id: erasing.id });
            api.cache.invalidate(...READS);
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {() => (erasing ? <Person id={erasing.contactId} /> : null)}
      </FormDialog>
      <DeclineDialog request={declining} onClose={() => setDeclining(null)} onDone={(r, reason) => void change({ tool: 'erasure-requests.decline', input: { id: r.id, ...(reason ? { reason } : {}) }, refresh: READS, manage: false, done: () => t('privacy.erasure.declined') })} />
    </SettingsCard>
  );
}

function DeclineDialog({ request, onClose, onDone }: { request: ErasureRequest | null; onClose: () => void; onDone: (r: ErasureRequest, reason: string) => void }) {
  const { t } = useApp();
  const [reason, setReason] = useState('');
  return (
    <FormDialog
      open={request !== null}
      onClose={onClose}
      testId="erasure-decline"
      title={t('privacy.erasure.declineTitle')}
      submit={t('privacy.erasure.decline')}
      onSubmit={() => {
        if (request) onDone(request, reason.trim());
        setReason('');
        return Promise.resolve(null);
      }}
    >
      {() => (
        <>
          {request ? <Person id={request.contactId} /> : null}
          <FieldRow label={t('privacy.erasure.reason')} htmlFor="erasure-reason">
            <Textarea id="erasure-reason" value={reason} onChange={(e) => setReason(e.target.value)} rows={3} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}

function LogErasure({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [contactId, setContactId] = useState<string | null>(null);
  const [source, setSource] = useState<(typeof SOURCES)[number]>('email');
  const [note, setNote] = useState('');
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="erasure-log"
      title={t('privacy.erasure.logTitle')}
      submit={t('privacy.erasure.logSubmit')}
      disabled={contactId === null}
      fields={['contactId', 'source', 'note']}
      onSubmit={async () => {
        if (contactId === null) return null;
        try {
          await api.change('erasure-requests.create', { contactId, source, ...(note.trim() ? { note: note.trim() } : {}) });
          api.cache.invalidate(...READS);
          setContactId(null);
          setNote('');
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('privacy.erasure.contactColumn')} htmlFor="erasure-contact" error={error?.fieldMessage('contactId') ?? null}>
            <RecordPicker id="erasure-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('privacy.erasure.contactColumn')} />
          </FieldRow>
          <FieldRow label={t('privacy.erasure.sourceColumn')} htmlFor="erasure-source">
            <Select value={source} onValueChange={(v) => setSource(v as (typeof SOURCES)[number])}>
              <SelectTrigger id="erasure-source">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {SOURCES.map((s) => (
                  <SelectItem key={s} value={s}>
                    {t(`privacy.erasure.source.${s}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('privacy.erasure.note')} htmlFor="erasure-note">
            <Textarea id="erasure-note" value={note} onChange={(e) => setNote(e.target.value)} rows={2} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}
