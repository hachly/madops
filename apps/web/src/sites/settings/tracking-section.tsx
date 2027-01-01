// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, EmptyState, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { CONTACT_FIELDS } from '@mados/shared/form-fields';
import { Activity, ClipboardList, Code2, Eye, EyeOff, KeyRound, Plus, RefreshCw, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';
import { contactKind } from '../../records/kinds.ts';
import { useContactPage, type ListedContact } from '../../shared/contact-page.ts';
import { RecordLinkText } from '../../records/page/side-cards.tsx';
import { CopyButton } from '../project/site-parts.tsx';

interface Tracking {
  siteKey: string | null;
  code: string | null;
  hosts: string[];
}

interface CapturedForm {
  formKey: string;
  pageUrl: string;
  fields: string[];
  mapping: Record<string, string>;
  capturable: boolean;
  reason: string | null;
  waiting: number;
  formId: string | null;
}

const READS = ['sites.tracking.forms.list', 'sites.tracking.settings.get', 'sites.tracking.events.list', 'sites.tracking.secret.get'];
const REGIONS = ['eu', 'uk', 'us', 'other'] as const;
const MODES = ['ask', 'notice', 'off'] as const;
type Settings = ToolOutput<'sites.tracking.settings.get'>;
type WebsiteEvent = ToolOutput<'sites.tracking.events.list'>['events'][number];
const NONE = 'none';

const hostOf = (url: string) => {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
};

export function ExternalTrackingSection() {
  const { t, format } = useApp();
  const [capture, setCapture] = useState(false);
  const tracking = useToolQuery('sites.tracking.settings.get', capture ? { capture } : {});
  const forms = useToolQuery('sites.tracking.forms.list', {});
  const [mapping, setMapping] = useState<string | null>(null);
  const open = forms.data?.forms.find((f) => f.formKey === mapping) ?? null;
  return (
    <div className="flex flex-col gap-4" data-testid="external-tracking">
      <SectionHeader title={t('settings.section.external-tracking')} />
      <ReadOnlyNotice />
      {tracking.error && !tracking.data ? <ReadError error={tracking.error} onRetry={() => void tracking.refresh()} /> : null}
      {tracking.data ? <ScriptCard tracking={tracking.data} capture={capture} setCapture={setCapture} /> : tracking.error ? null : <Skeleton className="h-32 w-full" />}
      {tracking.data?.siteKey ? <ConsentCard settings={tracking.data} /> : null}
      {tracking.data?.siteKey ? <EventsCard /> : null}
      <Card title={t('sites.tracking.forms')}>
        <div className="flex flex-col gap-2 p-3">
          {forms.error && !forms.data ? <ReadError error={forms.error} onRetry={() => void forms.refresh()} /> : null}
          {forms.data && forms.data.forms.length === 0 ? <EmptyState icon={ClipboardList} title={t('sites.tracking.noForms')} /> : null}
          {forms.data && forms.data.forms.length > 0 ? (
            <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="captured-forms">
              {forms.data.forms.map((f) => {
                const mapped = Object.keys(f.mapping).length > 0 && f.formId !== null;
                return (
                  <li key={f.formKey} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2" data-testid="captured-form">
                    <div className="flex min-w-0 flex-1 basis-48 flex-col">
                      <Mono className="truncate text-mono-meta text-text">{f.formKey}</Mono>
                      <span className="truncate text-caption text-text-muted">{t('sites.tracking.formOn', { host: hostOf(f.pageUrl), count: f.fields.length })}</span>
                      {f.waiting > 0 ? <span className="text-caption text-text" data-testid="captured-form-waiting">{t('sites.tracking.waitingCount', { count: format.number(f.waiting) })}</span> : null}
                    </div>
                    {!f.capturable ? (
                      <Badge tone="warning">{t('sites.tracking.cannot')}</Badge>
                    ) : mapped ? (
                      <Badge tone="success">{t('sites.tracking.mapped')}</Badge>
                    ) : (
                      <Badge tone="accent">{t('sites.tracking.waiting')}</Badge>
                    )}
                    <Button size="sm" onClick={() => setMapping(f.formKey)} data-testid="captured-form-map">
                      {f.capturable ? (mapped ? t('sites.tracking.changeMapping') : t('sites.tracking.map')) : t('sites.tracking.why')}
                    </Button>
                  </li>
                );
              })}
            </ul>
          ) : null}
          {forms.loading && !forms.data ? <Skeleton className="h-row w-full" /> : null}
        </div>
      </Card>
      <Sheet open={open !== null} onOpenChange={(next) => (next ? null : setMapping(null))}>
        <SheetContent title={open?.formKey ?? ''} description={open ? hostOf(open.pageUrl) : ''} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="captured-form-sheet">
          {open ? <MappingForm key={open.formKey} form={open} onDone={() => setMapping(null)} /> : null}
        </SheetContent>
      </Sheet>
    </div>
  );
}

function ScriptCard({ tracking, capture, setCapture }: { tracking: Tracking; capture: boolean; setCapture: (enabled: boolean) => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [host, setHost] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const install = async (hosts: string[]) => {
    const done = await change({
      tool: 'sites.tracking.install',
      input: { hosts },
      manage: false,
      done: () => (hosts.length ? t('sites.tracking.hostAdded', { host: hosts.join(', ') }) : t('sites.tracking.made')),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) {
      setError(null);
      setHost('');
    }
  };
  const [rotating, setRotating] = useState(false);
  const rotate = async () => {
    const done = await change({
      tool: 'sites.tracking.rotate',
      input: {},
      manage: false,
      done: () => t('sites.tracking.rotated'),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) setError(null);
    setRotating(false);
  };
  const removeHost = async (gone: string) => {
    await change({
      tool: 'sites.tracking.update',
      input: { hosts: tracking.hosts.filter((h) => h !== gone) },
      manage: false,
      done: () => t('sites.tracking.hostRemoved', { host: gone }),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
  };
  return (
    <Card title={t('sites.tracking.script')}>
      <div className="flex flex-col gap-3 p-3">
        <p className="text-body text-text-muted">{t('sites.tracking.scriptDescription')}</p>
        {tracking.code ? (
          <label className="flex items-center gap-2 text-small">
            <Checkbox checked={capture} onCheckedChange={(value) => setCapture(value === true)} />
            {t('sites.tracking.capture')}
          </label>
        ) : null}
        {error && !error.fieldMessage('hosts') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
        {tracking.code ? (
          <div className="flex items-start gap-2 rounded-md border border-border bg-surface-subtle p-2">
            <Mono className="min-w-0 flex-1 break-all text-mono-meta text-text" data-testid="tracking-code">
              {tracking.code}
            </Mono>
            <CopyButton text={tracking.code} />
          </div>
        ) : (
          <Button variant="primary" className="self-start" onClick={() => void install([])} data-testid="tracking-make">
            <Icon icon={Code2} size="sm" />
            {t('sites.tracking.make')}
          </Button>
        )}
        {tracking.code && !rotating ? (
          <Button variant="ghost" className="self-start" onClick={() => setRotating(true)} data-testid="tracking-rotate">
            <Icon icon={RefreshCw} size="sm" />
            {t('sites.tracking.rotate')}
          </Button>
        ) : null}
        {rotating ? (
          <Notice
            tone="warning"
            title={t('sites.tracking.rotateTitle')}
            description={t('sites.tracking.rotateDescription')}
            data-testid="tracking-rotate-confirm"
            action={
              <div className="flex flex-wrap gap-2">
                <Button variant="primary" size="sm" onClick={() => void rotate()} data-testid="tracking-rotate-now">
                  {t('sites.tracking.rotateNow')}
                </Button>
                <Button variant="ghost" size="sm" onClick={() => setRotating(false)}>
                  {t('records.cancel')}
                </Button>
              </div>
            }
          />
        ) : null}
        <div className="flex flex-col gap-1">
          <h3 className="text-body-medium text-text">{t('sites.tracking.hosts')}</h3>
          <p className="text-caption text-text-muted">{t('sites.tracking.hostsDescription')}</p>
          {tracking.hosts.length > 0 ? (
            <ul className="flex flex-wrap gap-1.5 pt-1" data-testid="tracking-hosts">
              {tracking.hosts.map((h) => (
                <li key={h}>
                  <Badge className="gap-1 pe-0.5">
                    <Mono className="text-mono-meta">{h}</Mono>
                    <button
                      type="button"
                      className="inline-flex size-4 items-center justify-center rounded-sm text-text-muted hover:bg-surface-hover hover:text-text focus-visible:outline-2 focus-visible:outline-focus"
                      aria-label={t('sites.tracking.removeHost', { host: h })}
                      onClick={() => void removeHost(h)}
                      data-testid="tracking-host-remove"
                    >
                      <Icon icon={X} size="xs" />
                    </button>
                  </Badge>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (host.trim()) void install([host.trim()]);
          }}
        >
          <div className="flex gap-2">
            <Input aria-label={t('sites.tracking.addHost')} placeholder={t('sites.tracking.hostHint')} value={host} onChange={(e) => setHost(e.target.value)} aria-invalid={error?.fieldMessage('hosts') ? true : undefined} data-testid="tracking-host" />
            <Button type="submit" disabled={!host.trim()} data-testid="tracking-host-add">
              <Icon icon={Plus} size="sm" />
              {t('sites.tracking.add')}
            </Button>
          </div>
          {error?.fieldMessage('hosts') ? <p className="text-small text-danger">{error.fieldMessage('hosts')}</p> : null}
        </form>
      </div>
    </Card>
  );
}

function ConsentCard({ settings }: { settings: Settings }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [error, setError] = useState<ToolCallError | null>(null);
  const save = async (settings: Settings, region: (typeof REGIONS)[number], mode: (typeof MODES)[number]) => {
    const done = await change({
      tool: 'sites.tracking.update',
      input: { consent: { [region]: mode } },
      manage: false,
      done: () => t('sites.tracking.consentSaved'),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) setError(null);
    return settings;
  };
  return (
    <Card title={t('sites.tracking.consent')}>
      <div className="flex flex-col gap-3 p-3" data-testid="tracking-consent">
        {error && !REGIONS.some((r) => error.fieldMessage(`consent.${r}`)) ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
          <div className="grid gap-x-4 gap-y-2 sm:grid-cols-2">
            {REGIONS.map((region) => {
              return (
                <FieldRow key={region} label={t(`sites.consent.region.${region}` as MessageKey)} htmlFor={`tracking-consent-${region}`} error={error?.fieldMessage(`consent.${region}`) ?? null}>
                  <div className="flex flex-col gap-1">
                    <Select value={settings.consent[region]} onValueChange={(value) => void save(settings, region, value as (typeof MODES)[number])}>
                      <SelectTrigger id={`tracking-consent-${region}`} data-testid={`tracking-consent-${region}`}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {MODES.map((mode) => (
                          <SelectItem key={mode} value={mode}>
                            {t(`sites.tracking.mode.${mode}` as MessageKey)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                </FieldRow>
              );
            })}
          </div>
        <div className="flex flex-col gap-1">
          <p className="text-small text-text-muted">{t('sites.tracking.consentCode')}</p>
          <CodeLine code="pst.consent({ analytics: true })" />
        </div>
      </div>
    </Card>
  );
}

function CodeLine({ code }: { code: string }) {
  return (
    <div className="flex items-start gap-2 rounded-md border border-border bg-surface-subtle p-2">
      <Mono className="min-w-0 flex-1 break-all text-mono-meta text-text">{code}</Mono>
      <CopyButton text={code} />
    </div>
  );
}

function EventsCard() {
  const { t, brand } = useApp();
  const events = useToolQuery('sites.tracking.events.list', { limit: 10 });
  const contacts = useContactPage((events.data?.events ?? []).flatMap(event => event.contactId ? [event.contactId] : []));
  return (
    <Card title={t('sites.tracking.events')}>
      <div className="flex flex-col gap-3 p-3" data-testid="tracking-events">
        <div className="flex flex-col gap-1">
          <p className="text-small-medium text-text">{t('sites.tracking.trackCode')}</p>
          <CodeLine code="pst.track('Pricing viewed', { plan: 'pro' })" />
        </div>
        <div className="flex flex-col gap-1">
          <p className="text-small-medium text-text">{t('sites.tracking.identifyCode')}</p>
          <CodeLine code="pst.identify({ email: 'ada@example.com', signature: '<signed by your server>' })" />
          <p className="text-caption text-text-muted">{t('sites.tracking.identifyHint', { brand: brand.name })}</p>
        </div>
        <SecretPanel />
        <div className="flex flex-col gap-1">
          <h3 className="text-body-medium text-text">{t('sites.tracking.recent')}</h3>
          {events.error && !events.data ? <ReadError error={events.error} onRetry={() => void events.refresh()} /> : null}
          {events.data && events.data.events.length === 0 ? <EmptyState icon={Activity} title={t('sites.tracking.noEvents')} /> : null}
          {events.data && events.data.events.length > 0 ? (
            <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="tracking-event-list">
              {events.data.events.map((event) => (
                <EventRow key={event.id} event={event} contact={event.contactId ? contacts.rows.get(event.contactId) : undefined} loading={contacts.loading} />
              ))}
            </ul>
          ) : null}
          {events.loading && !events.data ? <Skeleton className="h-row w-full" /> : null}
        </div>
      </div>
    </Card>
  );
}

function SecretPanel() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('sites.tracking.secret.get', {});
  const [shown, setShown] = useState(false);
  const [rotating, setRotating] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const secret = read.data?.secret ?? null;
  const rotate = async () => {
    const done = await change({
      tool: 'sites.tracking.secret.rotate',
      input: {},
      manage: false,
      done: () => t('sites.tracking.secretRotated'),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) setError(null);
    setRotating(false);
  };
  return (
    <div className="flex flex-col gap-1" data-testid="tracking-secret">
      <h3 className="flex items-center gap-1.5 text-body-medium text-text">
        <Icon icon={KeyRound} size="sm" />
        {t('sites.tracking.secret')}
      </h3>
      <p className="text-caption text-text-muted">{t('sites.tracking.secretDescription')}</p>
      {read.error && !read.data ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
      {error ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
      {read.data && secret === null ? <p className="text-small text-text-muted">{t('sites.tracking.secretHidden')}</p> : null}
      {secret !== null ? (
        <>
          <div className="flex items-start gap-2 rounded-md border border-border bg-surface-subtle p-2">
            <Mono className="min-w-0 flex-1 break-all text-mono-meta text-text" data-testid="tracking-secret-value">
              {shown ? secret : '•'.repeat(24)}
            </Mono>
            <Button variant="ghost" size="sm" onClick={() => setShown(!shown)} aria-label={shown ? t('sites.tracking.secretHide') : t('sites.tracking.secretShow')} data-testid="tracking-secret-show">
              <Icon icon={shown ? EyeOff : Eye} size="sm" />
            </Button>
            <CopyButton text={secret} />
          </div>
          <p className="text-caption text-text-muted">{t('sites.tracking.signCode')}</p>
          <CodeLine code="crypto.createHmac('sha256', SECRET).update(email.toLowerCase()).digest('hex')" />
          {rotating ? (
            <Notice
              tone="warning"
              title={t('sites.tracking.secretRotateTitle')}
              description={t('sites.tracking.secretRotateDescription')}
              data-testid="tracking-secret-rotate-confirm"
              action={
                <div className="flex flex-wrap gap-2">
                  <Button variant="primary" size="sm" onClick={() => void rotate()} data-testid="tracking-secret-rotate-now">
                    {t('sites.tracking.rotateNow')}
                  </Button>
                  <Button variant="ghost" size="sm" onClick={() => setRotating(false)}>
                    {t('records.cancel')}
                  </Button>
                </div>
              }
            />
          ) : (
            <Button variant="ghost" className="self-start" onClick={() => setRotating(true)} data-testid="tracking-secret-rotate">
              <Icon icon={RefreshCw} size="sm" />
              {t('sites.tracking.secretRotate')}
            </Button>
          )}
        </>
      ) : null}
      {read.loading && !read.data ? <Skeleton className="h-row w-full" /> : null}
    </div>
  );
}

function EventRow({ event, contact, loading }: { event: WebsiteEvent; contact: ListedContact | undefined; loading: boolean }) {
  const { t, format } = useApp();
  const properties = Object.entries(event.properties ?? {});
  return (
    <li className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2" data-testid="tracking-event">
      <div className="flex min-w-0 flex-1 basis-48 flex-col">
        <span className="flex min-w-0 items-center gap-1.5">
          <span className="truncate text-body-medium text-text">{event.name}</span>
          {event.contactId && !event.verified ? (
            <Badge tone="warning" data-testid="tracking-event-unverified">
              {t('sites.tracking.unverified')}
            </Badge>
          ) : null}
        </span>
        <Mono className="truncate text-mono-meta text-text-muted">{event.url.replace(/^https:\/\//, '')}</Mono>
        {properties.length > 0 ? (
          <span className="truncate text-caption text-text-muted">{properties.map(([key, value]) => `${key}: ${typeof value === 'string' ? value : JSON.stringify(value)}`).join(' · ')}</span>
        ) : null}
      </div>
      <div className="flex flex-col items-start gap-0.5 sm:items-end sm:text-end">
        {event.contactId ? <EventContact contactId={event.contactId} contact={contact} loading={loading} /> : <span className="text-small text-text-muted">{t('sites.tracking.anonymous')}</span>}
        <span className="text-caption text-text-muted">{format.dateTime(new Date(event.at))}</span>
      </div>
    </li>
  );
}

function EventContact({ contactId, contact, loading }: { contactId: string; contact: ListedContact | undefined; loading: boolean }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  if (!contact && loading) return <Skeleton className="w-24" />;
  const name = (contact && contactKind.name(contact)) || t('records.unnamed');
  return subAccountId ? <RecordLinkText kind="contact" id={contactId} name={name} subAccountId={subAccountId} /> : <span className="text-body-medium text-text">{name}</span>;
}

function MappingForm({ form, onDone }: { form: CapturedForm; onDone: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' });
  const [mapping, setMapping] = useState<Record<string, string>>(form.mapping);
  const [error, setError] = useState<ToolCallError | null>(null);
  if (!form.capturable) return <Notice tone="warning" title={t('sites.tracking.cannot')} description={form.reason} data-testid="captured-form-reason" />;
  const choices = [...CONTACT_FIELDS.filter((key) => key !== 'address').map((key) => ({ value: key, label: t(`sites.contactField.${key}` as MessageKey) })), ...(custom.data?.fields ?? []).map((f) => ({ value: f.key, label: f.name }))];
  const save = async () => {
    const done = await change({
      tool: 'sites.tracking.forms.map',
      input: { formKey: form.formKey, mapping },
      manage: false,
      done: () => t('sites.tracking.mappingSaved'),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) onDone();
  };
  return (
    <form
      className="flex flex-col gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
      data-testid="captured-form-mapping"
    >
      {error?.beyond('mapping') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.beyond('mapping')} /> : null}
      {form.fields.map((name) => (
        <FieldRow key={name} label={<Mono className="text-mono-meta">{name}</Mono>} htmlFor={`map-${name}`} error={error?.fieldMessage(`mapping.${name}`) ?? null}>
          <Select value={mapping[name] ?? NONE} onValueChange={(value) => setMapping(value === NONE ? Object.fromEntries(Object.entries(mapping).filter(([k]) => k !== name)) : { ...mapping, [name]: value })}>
            <SelectTrigger id={`map-${name}`} data-testid="captured-field-map">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('sites.tracking.notMapped')}</SelectItem>
              {choices.map((c) => (
                <SelectItem key={c.value} value={c.value}>
                  {c.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      ))}
      <div className="flex justify-end gap-2 pt-2">
        <Button variant="ghost" onClick={onDone}>
          {t('records.cancel')}
        </Button>
        <Button type="submit" variant="primary" disabled={Object.keys(mapping).length === 0} data-testid="captured-form-save">
          {t('records.save')}
        </Button>
      </div>
    </form>
  );
}
