// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Input, Label, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Building2, ClipboardCheck, Contact, Link2, Link2Off, Save, UserPlus } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadState, useAct } from '../money/common.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { Unparked } from '../shell/parked.tsx';
import { AddToCrmDialog } from './add-to-crm.tsx';
import { CopyLine } from './common.tsx';
import { PROSPECT_READS, Rating, type Prospect } from './prospecting.tsx';

interface Draft {
  id: string;
  prospectId: string;
  channel: 'email' | 'sms';
  subject: string | null;
  body: string;
  createdAt: string;
}

export function ProspectScreen() {
  const { subAccountId, prospectId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !prospectId) return <ModulePage module="marketing" />;
  return (
    <Unparked module="prospecting">
      <ProspectPage key={prospectId} subAccountId={subAccountId} prospectId={prospectId} />
    </Unparked>
  );
}

function ProspectPage({ subAccountId, prospectId }: { subAccountId: string; prospectId: string }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const found = useToolQuery('prospects.get', { id: prospectId });
  const p = found.data;
  const [toCrm, setToCrm] = useState(false);
  const openContact = (contactId: string) => void navigate({ to: '/s/$subAccountId/contacts/$recordId', params: { subAccountId, recordId: contactId } });
  const back = () => void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId }, search: { type: 'prospecting' } });
  const detail = (key: string, value: string | null) =>
    value ? (
      <div className="flex flex-col">
        <dt className="text-small text-text-muted">{t(`marketing.prospects.field.${key}` as MessageKey)}</dt>
        <dd className="break-words text-body text-text">{value}</dd>
      </div>
    ) : null;
  return (
    <div className="flex min-h-full flex-col" data-testid="prospect-page">
      <PageHeader
        title={
          <span className="flex items-center gap-2">
            <Button size="icon-sm" variant="ghost" onClick={back} aria-label={t('marketing.back')}>
              <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            </Button>
            {p?.name ?? t('marketing.prospects.prospect')}
          </span>
        }
        actions={
          p ? (
            p.contactId ? (
              <Button size="sm" onClick={() => openContact(p.contactId ?? '')} data-testid="prospect-open-contact">
                <Icon icon={Contact} size="sm" />
                {t('marketing.prospects.crm.openContact')}
              </Button>
            ) : (
              <Button size="sm" variant="primary" onClick={() => setToCrm(true)} data-testid="prospect-add-to-crm">
                <Icon icon={UserPlus} size="sm" />
                {t('marketing.prospects.crm.add')}
              </Button>
            )
          ) : null
        }
      />
      {p ? <AddToCrmDialog open={toCrm} prospects={[{ id: p.id, name: p.name }]} onClose={() => setToCrm(false)} /> : null}
      <ReadState query={found} empty={() => false} icon={Building2} emptyTitle="" testId="prospect">
        {(d) => (
          <div className="grid gap-4 px-6 py-4 lg:grid-cols-3">
            <div className="flex min-w-0 flex-col gap-4">
              <Card title={t('marketing.prospects.details')}>
                <dl className="flex flex-col gap-2 p-3" data-testid="prospect-details">
                  {detail('category', d.category)}
                  {detail('address', d.address)}
                  {detail('city', d.city)}
                  {detail('phone', d.phone)}
                  {detail('email', d.email)}
                  {detail('website', d.website)}
                  {d.rating !== null ? (
                    <div className="flex flex-col">
                      <dt className="text-small text-text-muted">{t('marketing.prospects.col.rating')}</dt>
                      <dd>
                        <Rating rating={d.rating} count={d.reviewCount} />
                      </dd>
                    </div>
                  ) : null}
                  <div className="flex flex-col">
                    <dt className="text-small text-text-muted">{t('marketing.prospects.col.source')}</dt>
                    <dd className="text-body">{d.source.kind === 'provider' ? (d.source.provider ?? t('marketing.prospects.provider')) : t('marketing.prospects.byHand')}</dd>
                  </div>
                  <div className="flex flex-col">
                    <dt className="text-small text-text-muted">{t('marketing.prospects.col.added')}</dt>
                    <dd>
                      <Mono>{format.date(new Date(d.createdAt))}</Mono>
                    </dd>
                  </div>
                  {d.tags.length ? (
                    <div className="flex flex-wrap gap-1">
                      {d.tags.map((tag) => (
                        <Badge key={tag}>{tag}</Badge>
                      ))}
                    </div>
                  ) : null}
                </dl>
              </Card>
              <Drafts prospect={d} />
            </div>
            <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
              <Audits prospectId={d.id} />
            </div>
          </div>
        )}
      </ReadState>
    </div>
  );
}

function Drafts({ prospect }: { prospect: Prospect & { drafts: Draft[] } }) {
  const { t, format } = useApp();
  const act = useAct();
  const [form, setForm] = useState({ channel: 'email' as 'email' | 'sms', subject: '', body: '' });
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setError(null);
    const made = await act({
      tool: 'prospects.drafts.save',
      input: { prospectId: prospect.id, channel: form.channel, ...(form.channel === 'email' && form.subject.trim() ? { subject: form.subject.trim() } : {}), body: form.body.trim() },
      done: () => t('marketing.prospects.draftSaved'),
      refresh: PROSPECT_READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (made) setForm({ ...form, subject: '', body: '' });
  };
  return (
    <Card title={t('marketing.prospects.outreach')}>
      <div className="flex flex-col gap-3 p-3" data-testid="prospect-drafts">
        {prospect.drafts.map((d) => (
          <div key={d.id} className="flex flex-col gap-1 rounded-md border border-border p-2" data-testid={`prospect-draft-${d.id}`}>
            <div className="flex items-center gap-2">
              <Badge>{t(`marketing.prospects.channel.${d.channel}` as MessageKey)}</Badge>
              <Mono className="text-mono-small text-text-muted">{format.dateTime(new Date(d.createdAt))}</Mono>
            </div>
            {d.subject ? <p className="text-body-medium text-text">{d.subject}</p> : null}
            <p className="whitespace-pre-wrap text-body text-text-secondary">{d.body}</p>
          </div>
        ))}
        {prospect.drafts.length === 0 ? <p className="text-body text-text-muted">{t('marketing.prospects.noDrafts')}</p> : null}
        <form
          className="flex flex-col gap-2 border-t border-border pt-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <Label htmlFor="draft-channel">{t('marketing.prospects.newDraft')}</Label>
          <Select value={form.channel} onValueChange={(v) => setForm({ ...form, channel: v as 'email' | 'sms' })}>
            <SelectTrigger id="draft-channel" data-testid="draft-channel">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="email">{t('marketing.prospects.channel.email')}</SelectItem>
              <SelectItem value="sms">{t('marketing.prospects.channel.sms')}</SelectItem>
            </SelectContent>
          </Select>
          {form.channel === 'email' ? <Input aria-label={t('marketing.email.subject')} placeholder={t('marketing.email.subject')} value={form.subject} onChange={(e) => setForm({ ...form, subject: e.target.value })} data-testid="draft-subject" /> : null}
          <Textarea aria-label={t('marketing.prospects.draftBody')} placeholder={t('marketing.prospects.draftBody')} rows={4} value={form.body} onChange={(e) => setForm({ ...form, body: e.target.value })} data-testid="draft-body" />
          {error ? <Notice tone="danger" title={error} /> : null}
          <Button type="submit" className="self-end" disabled={!form.body.trim()} data-testid="draft-save">
            <Icon icon={Save} size="sm" />
            {t('marketing.prospects.saveDraft')}
          </Button>
        </form>
      </div>
    </Card>
  );
}

const BRAND = 'brand';

function Audits({ prospectId }: { prospectId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('prospects.audits.list', { prospectId });
  const domains = useToolQuery('sites.domains.list', {});
  const [chosen, setChosen] = useState<string | null>(null);
  const [domain, setDomain] = useState(BRAND);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const fail = (e: { message: string }) => {
    setError(e.message);
    return true;
  };
  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const made = await act({ tool: 'prospects.audits.run', input: { prospectId }, done: (a) => t('marketing.prospects.audited', { score: a.score }), refresh: PROSPECT_READS, undoable: false, onError: fail });
      if (made) setChosen(made.id);
    } finally {
      setBusy(false);
    }
  };
  const verified = (domains.data?.domains ?? []).filter((d) => d.status === 'verified');
  return (
    <Card
      title={t('marketing.prospects.audits')}
      actions={
        <Button size="sm" variant="primary" disabled={busy} onClick={() => void run()} data-testid="audit-run">
          <Icon icon={ClipboardCheck} size="sm" />
          {t('marketing.prospects.runAudit')}
        </Button>
      }
    >
      <div className="flex flex-col gap-3 p-3" data-testid="prospect-audits">
        <p className="text-small text-text-muted">{t('marketing.prospects.auditCharged')}</p>
        {error ? <Notice tone="danger" title={error} data-testid="audit-error" /> : null}
        <ReadState query={list} empty={(d) => d.audits.length === 0} icon={ClipboardCheck} emptyTitle={t('marketing.prospects.noAudits')} testId="audits">
          {(d) => {
            const audit = d.audits.find((a) => a.id === chosen) ?? d.audits[0];
            if (!audit) return null;
            return (
              <div className="flex flex-col gap-3">
                {d.audits.length > 1 ? (
                  <Select value={audit.id} onValueChange={setChosen}>
                    <SelectTrigger className="w-64" aria-label={t('marketing.prospects.audits')}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {d.audits.map((a) => (
                        <SelectItem key={a.id} value={a.id}>
                          {format.dateTime(new Date(a.createdAt))} · {a.score}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ) : null}
                <div className="flex flex-wrap items-center gap-3" data-testid="audit-summary">
                  <span className="text-figure text-text tabular-nums" data-testid="audit-score">
                    {audit.score}
                  </span>
                  <span className="text-body text-text-secondary">{t('marketing.prospects.overall', { name: audit.businessName })}</span>
                  <Mono className="text-mono-small text-text-muted">{format.dateTime(new Date(audit.createdAt))}</Mono>
                </div>
                <div className="grid gap-2 sm:grid-cols-2" data-testid="audit-sections">
                  {audit.sections.map((s) => (
                    <section key={s.area} className="flex flex-col gap-1 rounded-md border border-border p-2" data-testid={`audit-section-${s.area}`}>
                      <div className="flex items-center justify-between gap-2">
                        <h3 className="text-body-medium text-text">{t(`marketing.prospects.area.${s.area}` as MessageKey)}</h3>
                        <Badge tone={s.score >= 70 ? 'success' : s.score >= 40 ? 'warning' : 'danger'}>{s.score}</Badge>
                      </div>
                      {s.findings.length ? (
                        <ul className="list-disc ps-4 text-small text-text-secondary">
                          {s.findings.map((f) => (
                            <li key={f}>{f}</li>
                          ))}
                        </ul>
                      ) : null}
                      {s.fixes.length ? (
                        <>
                          <span className="text-small-medium text-text-muted">{t('marketing.prospects.fixes')}</span>
                          <ul className="list-disc ps-4 text-small text-text-secondary">
                            {s.fixes.map((f) => (
                              <li key={f}>{f}</li>
                            ))}
                          </ul>
                        </>
                      ) : null}
                    </section>
                  ))}
                </div>
                <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="audit-share">
                  <span className="text-small-medium text-text-muted">{t('marketing.prospects.share')}</span>
                  {audit.shareUrl ? (
                    <>
                      <CopyLine value={audit.shareUrl} testId="audit-share-url" />
                      <Button
                        size="sm"
                        variant="ghost"
                        className="self-start"
                        onClick={() => void act({ tool: 'prospects.audits.revoke', input: { id: audit.id }, done: () => t('marketing.prospects.revoked'), refresh: PROSPECT_READS, undoable: false, onError: fail })}
                        data-testid="audit-revoke"
                      >
                        <Icon icon={Link2Off} size="sm" />
                        {t('marketing.prospects.revoke')}
                      </Button>
                    </>
                  ) : (
                    <div className="flex flex-wrap items-center gap-2">
                      {verified.length ? (
                        <Select value={domain} onValueChange={setDomain}>
                          <SelectTrigger className="w-56" aria-label={t('marketing.prospects.shareOn')} data-testid="audit-domain">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem value={BRAND}>{t('marketing.prospects.brandDomain')}</SelectItem>
                            {verified.map((v) => (
                              <SelectItem key={v.host} value={v.host}>
                                {v.host}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      ) : null}
                      <Button
                        size="sm"
                        onClick={() => void act({ tool: 'prospects.audits.share', input: { id: audit.id, ...(domain !== BRAND ? { domain } : {}) }, done: () => t('marketing.prospects.shared'), refresh: PROSPECT_READS, undoable: false, onError: fail })}
                        data-testid="audit-share-make"
                      >
                        <Icon icon={Link2} size="sm" />
                        {t('marketing.prospects.makeLink')}
                      </Button>
                    </div>
                  )}
                </div>
              </div>
            );
          }}
        </ReadState>
      </div>
    </Card>
  );
}
