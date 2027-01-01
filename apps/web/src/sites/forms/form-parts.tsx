// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea } from '@mados/ui';
import { CircleAlert, CircleCheck, Copy, ExternalLink, Lightbulb } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { pageUrl } from '../../automation/calendars/parts.tsx';
import { PersonPicker, PersonName } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { FORM_READS } from './common.ts';
import { EMBED_MODES, type EmbedMode, type Form } from './types.ts';
import { ReadNotice } from '../../settings/access.tsx';

function NextPage({ value, onChange }: { value: string; onChange: (url: string) => void }) {
  const { t } = useApp();
  const calendars = useToolQuery('calendars.list', {});
  const sites = useToolQuery('sites.projects.list', { status: 'published', limit: 100 });
  const places = [
    ...(calendars.data?.calendars ?? []).filter((c) => c.active).map((c) => ({ url: pageUrl(c.link), name: c.name, kind: t('sites.form.after.calendar') })),
    ...(sites.data?.projects ?? []).flatMap((p) => (p.url && !p.formId ? [{ url: p.url, name: p.name, kind: t(`sites.type.${p.type}` as MessageKey) }] : [])),
  ];
  return (
    <>
      {places.length > 0 ? (
        <Select value={places.find((p) => p.url === value)?.url ?? ''} onValueChange={onChange}>
          <SelectTrigger aria-label={t('sites.form.after.pick')} data-testid="form-after-pick">
            <SelectValue placeholder={t('sites.form.after.pick')} />
          </SelectTrigger>
          <SelectContent>
            {places.map((p) => (
              <SelectItem key={p.url} value={p.url}>
                {p.name} <span className="text-text-muted">{p.kind}</span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      <Input value={value} onChange={(e) => onChange(e.target.value.trim())} aria-label={t('sites.form.after.address')} placeholder={t('sites.form.after.addressHint')} inputMode="url" data-testid="form-after-url" />
    </>
  );
}

function PaidInto({ value, onChange }: { value: string | null; onChange: (id: string) => void }) {
  const { t } = useApp();
  const accounts = useToolQuery('payments.accounts.list', {});
  const usable = (accounts.data?.accounts ?? []).filter((a) => a.status !== 'disconnected');
  return (
    <Select value={value ?? ''} onValueChange={onChange}>
      <SelectTrigger id="form-paid-into" data-testid="form-paid-into">
        <SelectValue placeholder={t(accounts.data && usable.length === 0 ? 'sites.form.paidIntoNone' : 'sites.form.paidIntoPick')} />
      </SelectTrigger>
      <SelectContent>
        {usable.map((a) => (
          <SelectItem key={a.id} value={a.id}>
            {a.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export function FormSettings({ form }: { form: Form }) {
  const { t, prefs } = useApp();
  const act = useAct();
  const [notify, setNotify] = useState(form.notify);
  const [adding, setAdding] = useState<string | null>(null);
  const [emailTo, setEmailTo] = useState(form.emailTo.join(', '));
  const [contactless, setContactless] = useState(form.contactless);
  const [opensAt, setOpensAt] = useState(form.opensAt);
  const [closesAt, setClosesAt] = useState(form.closesAt);
  const [closedMessage, setClosedMessage] = useState(form.closedMessage ?? '');
  const [css, setCss] = useState(form.css);
  const [submitText, setSubmitText] = useState(form.submitText ?? '');
  const [after, setAfter] = useState(form.after ?? { message: '' });
  const [account, setAccount] = useState(form.paymentAccountId);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const emails = emailTo
    .split(/[,\s]+/)
    .map((e) => e.trim())
    .filter(Boolean);
  const input = {
    id: form.id,
    ...(JSON.stringify(notify) !== JSON.stringify(form.notify) ? { notify } : {}),
    emailTo: emails,
    contactless,
    opensAt,
    closesAt,
    closedMessage,
    css,
    submitText: submitText.trim() || null,
    after: 'url' in after ? after : after.message.trim() ? { message: after.message.trim() } : null,
    ...(account !== form.paymentAccountId ? { paymentAccountId: account } : {}),
  };
  const dirty =
    JSON.stringify(notify) !== JSON.stringify(form.notify) ||
    JSON.stringify(emails) !== JSON.stringify(form.emailTo) ||
    contactless !== form.contactless ||
    opensAt !== form.opensAt ||
    closesAt !== form.closesAt ||
    closedMessage !== (form.closedMessage ?? '') ||
    css !== form.css ||
    submitText.trim() !== (form.submitText ?? '') ||
    JSON.stringify(input.after) !== JSON.stringify(form.after ?? null) ||
    account !== form.paymentAccountId;
  const guard = useLeaveGuard(() => dirty, { place: (search) => search['view'] ?? 'fields' });
  const save = async () => {
    setBusy(true);
    setError(null);
    await act({ tool: 'sites.forms.update', input, done: () => t('sites.form.saved'), refresh: FORM_READS, onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };
  const fieldError = (key: string) => error?.fieldMessage(key) ?? null;
  const section = useRef<HTMLElement>(null);
  useEffect(() => {
    if (error) section.current?.querySelector('[role=alert]')?.scrollIntoView({ block: 'center' });
  }, [error]);
  return (
    <section ref={section} className="flex max-w-3xl flex-col gap-4" data-testid="form-settings" aria-labelledby="form-settings-title">
      {guard.question}
      <h2 id="form-settings-title" className="text-title-sm text-text">
        {t('sites.form.settings')}
      </h2>
      {error && !Object.keys(input).some((k) => fieldError(k)) ? <Notice tone="danger" title={t('sites.form.notSaved')} description={error.message} /> : null}
      <Card title={t('sites.form.afterSubmit')}>
        <div className="flex flex-col gap-1 p-3">
          {form.kind === 'quiz' ? null : (
            <FieldRow label={t('sites.form.after')} htmlFor="form-after" error={fieldError('after') ?? fieldError('after.url') ?? fieldError('after.message')}>
              <div className="flex flex-col gap-2">
                <Select value={'url' in after ? 'url' : 'message'} onValueChange={(to) => setAfter(to === 'url' ? { url: '' } : { message: '' })}>
                  <SelectTrigger id="form-after" data-testid="form-after">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="message">{t('sites.form.after.message')}</SelectItem>
                    <SelectItem value="url">{t('sites.form.after.page')}</SelectItem>
                  </SelectContent>
                </Select>
                {'url' in after ? (
                  <NextPage value={after.url} onChange={(url) => setAfter({ url })} />
                ) : (
                  <Textarea rows={2} maxLength={1000} value={after.message} onChange={(e) => setAfter({ message: e.target.value })} aria-label={t('sites.form.after.message')} placeholder={t('sites.form.after.messageHint')} data-testid="form-after-message" />
                )}
              </div>
            </FieldRow>
          )}
          <FieldRow label={t('sites.form.notify')} error={fieldError('notify')}>
            <div className="flex flex-col gap-2">
              {notify === null ? (
                <span className="flex items-center justify-between gap-2 text-body" data-testid="form-notify-default">
                  {t('sites.form.notifyDefault')}
                  <Button size="sm" variant="ghost" onClick={() => setNotify([])}>
                    {t('sites.form.remove')}
                  </Button>
                </span>
              ) : null}
              {notify?.map((userId) => (
                <span key={userId} className="flex items-center justify-between gap-2 text-body">
                  <PersonName userId={userId} />
                  <Button size="sm" variant="ghost" onClick={() => setNotify(notify.filter((n) => n !== userId))}>
                    {t('sites.form.remove')}
                  </Button>
                </span>
              ))}
              <PersonPicker
                value={adding}
                onChange={(userId) => {
                  if (userId && !notify?.includes(userId)) setNotify([...(notify ?? []), userId]);
                  setAdding(null);
                }}
                label={t('sites.form.addPerson')}
              />
            </div>
          </FieldRow>
          <FieldRow label={t('sites.form.emailTo')} htmlFor="form-email-to" error={fieldError('emailTo')}>
            <Input id="form-email-to" value={emailTo} onChange={(e) => setEmailTo(e.target.value)} placeholder={t('sites.form.emailToHint')} data-testid="form-email-to" />
            {form.warnings
              .filter((w) => w.field === 'emailTo')
              .map((w) => (
                <p key={w.message} className="pt-1 text-small text-warning" data-testid="form-email-to-warning">
                  {w.message}
                </p>
              ))}
          </FieldRow>
          {form.fields.some((f) => f.type === 'payment') ? (
            <FieldRow label={t('sites.form.paidInto')} htmlFor="form-paid-into" error={fieldError('paymentAccountId')}>
              <PaidInto value={account} onChange={setAccount} />
            </FieldRow>
          ) : null}
          <FieldRow label={t('sites.form.contactless')} htmlFor="form-contactless">
            <div className="flex min-h-control items-center">
              <Switch id="form-contactless" checked={contactless} onCheckedChange={setContactless} />
            </div>
          </FieldRow>
        </div>
      </Card>
      <Card title={t('sites.form.availability')}>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.form.opensAt')} htmlFor="form-opens" error={fieldError('opensAt')}>
            <DateTimeInput id="form-opens" zone={prefs.timeZone} value={opensAt} onChange={setOpensAt} />
          </FieldRow>
          <FieldRow label={t('sites.form.closesAt')} htmlFor="form-closes" error={fieldError('closesAt')}>
            <DateTimeInput id="form-closes" zone={prefs.timeZone} value={closesAt} onChange={setClosesAt} />
          </FieldRow>
          <FieldRow label={t('sites.form.closedMessage')} htmlFor="form-closed-message" error={fieldError('closedMessage')}>
            <Textarea id="form-closed-message" rows={2} value={closedMessage} onChange={(e) => setClosedMessage(e.target.value)} />
          </FieldRow>
        </div>
      </Card>
      <Card title={t('sites.form.style')}>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.form.submitText')} htmlFor="form-submit-text" error={fieldError('submitText')}>
            <Input id="form-submit-text" value={submitText} maxLength={60} onChange={(e) => setSubmitText(e.target.value)} placeholder={t('sites.form.submitTextHint')} data-testid="form-submit-text" />
          </FieldRow>
          <FieldRow label={t('sites.form.css')} htmlFor="form-css" error={fieldError('css')}>
            <Textarea id="form-css" rows={5} className="font-mono" value={css} onChange={(e) => setCss(e.target.value)} />
          </FieldRow>
        </div>
      </Card>
      <div className="flex justify-end">
        <Button variant="primary" disabled={!dirty || busy} onClick={() => void save()} data-testid="form-settings-save">
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}

export function FormChecks({ form, onFix }: { form: Form; onFix: (fix: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const checks = useToolQuery('sites.forms.check', { id: form.id });
  return (
    <section className="flex max-w-3xl flex-col gap-3" data-testid="form-checks" aria-labelledby="form-checks-title">
      <h2 id="form-checks-title" className="text-title-sm text-text">
        {t('sites.form.checks')}
      </h2>
      {checks.error ? <ReadNotice title={t('sites.list.readError')} error={checks.error} /> : null}
      {!checks.data && !checks.error ? <Skeleton className="h-row w-full" /> : null}
      {checks.data && checks.data.checks.filter((c) => !c.dismissed).length === 0 ? (
        <p className="flex items-center gap-2 text-body text-success" data-testid="form-checks-clear">
          <Icon icon={CircleCheck} size="sm" />
          {t('sites.form.checksClear')}
        </p>
      ) : null}
      <ul className="flex flex-col gap-2">
        {(checks.data?.checks ?? [])
          .filter((c) => !c.dismissed)
          .map((check) => (
            <li key={check.id} className="flex items-start gap-3 rounded-md border border-border p-3" data-testid="form-check" data-level={check.level}>
              <Icon icon={check.level === 'error' ? CircleAlert : Lightbulb} size="sm" className={check.level === 'error' ? 'mt-0.5 shrink-0 text-danger' : 'mt-0.5 shrink-0 text-warning'} />
              <div className="flex min-w-0 flex-1 flex-col items-start gap-1">
                <span className="text-body text-text">{check.message}</span>
                <Button size="sm" variant="ghost" className="-ms-2.5 text-text-accent" onClick={() => onFix(check.fix)} data-testid="form-check-fix">
                  {t('sites.form.fix')}
                </Button>
              </div>
              {check.level === 'recommendation' ? (
                <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'sites.forms.check', input: { id: form.id, dismiss: check.id }, done: () => t('sites.form.checkDismissed'), refresh: FORM_READS })}>
                  {t('sites.form.dismiss')}
                </Button>
              ) : (
                <Badge tone="danger">{t('sites.form.blocksPublish')}</Badge>
              )}
            </li>
          ))}
      </ul>
    </section>
  );
}

export function FormShare({ form }: { form: Form }) {
  const { t } = useApp();
  const toast = useToast();
  const [mode, setMode] = useState<EmbedMode>('inline');
  const embed = useToolQuery('sites.forms.embed-code', form.status === 'draft' ? null : { id: form.id, mode });
  const copy = (text: string) =>
    void navigator.clipboard.writeText(text).then(
      () => toast({ message: t('sites.form.copied') }),
      () => toast({ message: t('sites.form.copyFailed'), tone: 'danger' }),
    );
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="form-share" aria-labelledby="form-share-title">
      <h2 id="form-share-title" className="text-title-sm text-text">
        {t('sites.form.share')}
      </h2>
      {form.status === 'draft' ? <Notice tone="info" title={t('sites.form.publishFirst')} /> : null}
      {form.url ? (
        <Card title={t('sites.form.link')}>
          <div className="flex flex-wrap items-center gap-2 p-3">
            <Mono className="min-w-0 flex-1 truncate text-mono-meta text-text-secondary" data-testid="form-url">
              {form.url}
            </Mono>
            <Button size="sm" onClick={() => copy(form.url ?? '')}>
              <Icon icon={Copy} size="sm" />
              {t('sites.form.copy')}
            </Button>
            {form.status !== 'draft' ? (
              <Button size="sm" variant="ghost" asChild>
                <a href={form.url} target="_blank" rel="noopener noreferrer">
                  <Icon icon={ExternalLink} size="sm" />
                  {t('sites.form.open')}
                </a>
              </Button>
            ) : null}
          </div>
        </Card>
      ) : null}
      {form.status !== 'draft' ? (
        <Card
          title={t('sites.form.embed')}
          actions={
            <Select value={mode} onValueChange={(value) => setMode(value as EmbedMode)}>
              <SelectTrigger className="h-control-sm w-40" aria-label={t('sites.form.embedMode')} data-testid="embed-mode">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {EMBED_MODES.map((m) => (
                  <SelectItem key={m} value={m}>
                    {t(`sites.embedMode.${m}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          }
        >
          <div className="flex flex-col gap-2 p-3">
            {embed.error ? <ReadNotice title={t('sites.list.readError')} error={embed.error} /> : null}
            <Textarea readOnly rows={4} className="font-mono text-mono-small" value={embed.data?.code ?? ''} aria-label={t('sites.form.embedCode')} data-testid="embed-code" />
            <div className="flex justify-end">
              <Button size="sm" disabled={!embed.data} onClick={() => copy(embed.data?.code ?? '')}>
                <Icon icon={Copy} size="sm" />
                {t('sites.form.copyCode')}
              </Button>
            </div>
          </div>
        </Card>
      ) : null}
    </section>
  );
}
