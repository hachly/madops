// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, cn, EmptyState, FieldRow, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { renderSystemEmail, systemEmailProblem, type SystemEmailKind } from '@mados/shared';
import { Palette } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { Loaded } from './parts.tsx';

type Email = ToolOutput<'brands.system-emails.get'>['emails'][number];

const KIND_TEXT: Record<SystemEmailKind, { name: MessageKey; description: MessageKey }> = {
  invitation: { name: 'agency.systemEmails.kind.invitation', description: 'agency.systemEmails.kind.invitation.description' },
  'password-reset': { name: 'agency.systemEmails.kind.password-reset', description: 'agency.systemEmails.kind.password-reset.description' },
  'sign-in-paused': { name: 'agency.systemEmails.kind.sign-in-paused', description: 'agency.systemEmails.kind.sign-in-paused.description' },
};

const currentOf = (email: Email) => ({ subject: email.override?.subject ?? email.default.subject, body: email.override?.body ?? email.default.body });

function Editor({ brandId, brandName, appHost, email }: { brandId: string; brandName: string; appHost: string; email: Email }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const kind = email.kind;
  const initial = currentOf(email);
  const [subject, setSubject] = useState(initial.subject);
  const [body, setBody] = useState(initial.body);
  const [saving, setSaving] = useState(false);
  const dirty = subject !== initial.subject || body !== initial.body;
  const problem = systemEmailProblem(kind, { subject: subject.trim(), body: body.trim() });
  const subAccount = t('agency.systemEmails.sample.subAccount');
  const sample: Record<string, string> = {
    'brand.name': brandName,
    'inviter.name': t('agency.systemEmails.sample.inviter'),
    'sub_account.name': subAccount,
    'place.name': t('agency.systemEmails.sample.place', { subAccount, brand: brandName }),
    'role.name': t('agency.systemEmails.sample.role'),
    'user.name': t('agency.systemEmails.sample.userName'),
    'user.email': t('agency.systemEmails.sample.email'),
    'accept.within': t('agency.plans.days', { count: 7 }),
    minutes: '15',
    link: `https://${appHost}/${kind === 'invitation' ? 'auth/invitations/open' : 'auth/password-reset/open'}?token=…`,
  };
  const preview = renderSystemEmail({ subject, body }, sample, { kind, brand: { name: brandName } });
  const send = async (input: { subject: string; body: string } | { reset: true }, done: string) => {
    setSaving(true);
    await change({ tool: 'brands.system-emails.set', input: { brandId, kind, ...input }, done: () => done, refresh: ['brands.system-emails.get'] });
    setSaving(false);
  };
  return (
    <div className="grid grid-cols-1 gap-4 lg:grid-cols-2" data-testid={`system-email-editor-${kind}`}>
      <Card title={t(KIND_TEXT[kind].name)}>
        <div className="flex flex-col gap-3 p-3">
          <FieldRow label={t('agency.systemEmails.subject')} htmlFor={`system-email-subject-${kind}`}>
            <Input id={`system-email-subject-${kind}`} value={subject} onChange={(e) => setSubject(e.target.value)} data-testid="system-email-subject" />
          </FieldRow>
          <FieldRow label={t('agency.systemEmails.body')} htmlFor={`system-email-body-${kind}`}>
            <Textarea id={`system-email-body-${kind}`} rows={8} value={body} onChange={(e) => setBody(e.target.value)} aria-invalid={problem?.path === 'body' ? true : undefined} data-testid="system-email-body" />
          </FieldRow>
          <div className="flex flex-col gap-1.5">
            <p className="text-small text-text-muted">{t('agency.systemEmails.fieldsHint')}</p>
            <ul className="flex flex-col gap-1">
              {email.fields.map((field) => (
                <li key={field.name} className="flex flex-wrap items-baseline gap-2 text-small text-text-muted">
                  <Mono>{`{{${field.name}}}`}</Mono>
                  <span>{field.meaning}</span>
                </li>
              ))}
            </ul>
          </div>
          {problem ? <Notice tone="warning" title={problem.message} data-testid="system-email-problem" /> : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button
              variant="ghost"
              disabled={email.override === null || saving}
              onClick={() => void send({ reset: true }, t('agency.systemEmails.resetDone', { name: t(KIND_TEXT[kind].name) }))}
              data-testid="system-email-reset"
            >
              {t('agency.systemEmails.reset')}
            </Button>
            <Button
              variant="ghost"
              disabled={!dirty || saving}
              onClick={() => {
                setSubject(initial.subject);
                setBody(initial.body);
              }}
              data-testid="system-email-discard"
            >
              {t('agency.systemEmails.discard')}
            </Button>
            <Button variant="primary" disabled={!dirty || problem !== null || saving} onClick={() => void send({ subject, body }, t('agency.systemEmails.saved', { name: t(KIND_TEXT[kind].name) }))} data-testid="system-email-save">
              {t('agency.systemEmails.save')}
            </Button>
          </div>
        </div>
      </Card>
      <Card title={t('agency.systemEmails.preview')} data-testid="system-email-preview">
        <div className="flex flex-col gap-3 p-3">
          <div className="flex flex-col gap-1">
            <span className="text-small text-text-muted">{t('agency.systemEmails.subject')}</span>
            <p className="text-body-medium text-text" data-testid="system-email-preview-subject">
              {preview.subject}
            </p>
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-small text-text-muted">{t('agency.systemEmails.body')}</span>
            <p className="whitespace-pre-wrap break-words text-body text-text" data-testid="system-email-preview-body">
              {preview.text}
            </p>
          </div>
        </div>
      </Card>
    </div>
  );
}

export function SystemEmailsSection() {
  const { t } = useApp();
  const brands = useToolQuery('brands.list', {});
  const [picked, setPicked] = useState<string | null>(null);
  const [kind, setKind] = useState<SystemEmailKind>('invitation');
  const list = brands.data?.brands ?? [];
  const brand = list.find((b) => b.id === picked) ?? list.find((b) => b.isDefault) ?? list[0];
  const emails = useToolQuery('brands.system-emails.get', brand ? { brandId: brand.id } : null);
  return (
    <div className="flex flex-col gap-4" data-testid="system-emails-settings">
      <SectionHeader title={t('settings.section.system-emails')} />
      <ReadOnlyNotice />
      <Loaded query={brands}>
        {() =>
          !brand ? (
            <EmptyState icon={Palette} title={t('brands.empty')} />
          ) : (
            <>
              <label className="flex flex-col gap-1.5 text-body-medium text-text">
                {t('agency.systemEmails.brand')}
                <Select value={brand.id} onValueChange={setPicked}>
                  <SelectTrigger className="w-64" aria-label={t('agency.systemEmails.brand')} data-testid="system-emails-brand">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {list.map((b) => (
                      <SelectItem key={b.id} value={b.id}>
                        {b.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
              <Loaded query={emails}>
                {(data) => {
                  const open = data.emails.find((e) => e.kind === kind) ?? data.emails[0];
                  return (
                    <>
                      <ul className="flex flex-col rounded-md border border-border" data-testid="system-emails-list">
                        {data.emails.map((email) => (
                          <li key={email.kind} className="border-b border-border last:border-b-0">
                            <button
                              type="button"
                              onClick={() => setKind(email.kind)}
                              aria-current={email.kind === open?.kind ? 'true' : undefined}
                              className={cn('flex w-full items-start justify-between gap-3 px-3 py-2 text-start hover:bg-surface-hover', email.kind === open?.kind && 'bg-surface-hover')}
                              data-testid={`system-emails-item-${email.kind}`}
                            >
                              <span className="flex min-w-0 flex-col gap-0.5">
                                <span className="text-body-medium text-text">{t(KIND_TEXT[email.kind].name)}</span>
                                <span className="text-small text-text-muted">{t(KIND_TEXT[email.kind].description)}</span>
                              </span>
                              {email.override === null ? null : <Badge>{t('agency.systemEmails.custom')}</Badge>}
                            </button>
                          </li>
                        ))}
                      </ul>
                      {open ? <Editor key={`${data.brandId}:${open.kind}:${JSON.stringify(open.override)}`} brandId={data.brandId} brandName={brand.name} appHost={brand.appHost} email={open} /> : null}
                    </>
                  );
                }}
              </Loaded>
            </>
          )
        }
      </Loaded>
    </div>
  );
}
