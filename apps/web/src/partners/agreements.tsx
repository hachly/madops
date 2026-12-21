// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice } from '@mados/ui';
import { useEffect, useState, type FormEvent } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { base64ToBlob, saveBlob } from '../money/common.tsx';
import { useProgram } from './context.tsx';
import { fields, Field, Grid, line, Notes, Pick, stack, Toggle } from './shared.tsx';
import { type Agreement, type Terms, type Plan, pct } from './model.ts';
import { standardAgreement } from './standard-agreement.ts';

const defaults: Terms = {
  directBps: 4000,
  secondBps: 0,
  duration: 'lifetime',
  months: 12,
  buyoutMultiple: 10,
  waiverBps: 0,
  canRecruit: false,
  noticeDays: 30,
  planName: '',
};

export function AccountSelect({ value, onChange, agencyOnly = false }: { value: string; onChange: (value: string, name: string) => void; agencyOnly?: boolean }) {
  const { t } = useApp();
  const accounts = useToolQuery('accounts.list', {});
  return (
    <>
      <Pick
        required
        label={t('partner.account')}
        disabled={accounts.loading}
        value={value}
        onChange={(e) => onChange(e.target.value, accounts.data?.accounts.find((a) => a.id === e.target.value)?.name ?? '')}
      >
        <option value="">{t('partner.selectAccount')}</option>
        {accounts.data?.accounts
          .filter((a) => !a.closedAt && (!agencyOnly || a.kind === 'agency'))
          .map((a) => (
            <option key={a.id} value={a.id}>
              {a.name} · {a.host || a.id}
            </option>
          ))}
      </Pick>
      {accounts.error && <Notice tone="danger" title={accounts.error.message} />}
    </>
  );
}

export function PartnerSelect({ value, onChange, optional = false }: { value: string; onChange: (v: string) => void; optional?: boolean }) {
  const { data } = useProgram();
  const { t } = useApp();
  return (
    <Pick required={!optional} label={t('partner.partner')} value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="">{optional ? t('partner.allPartners') : t('partner.selectPartner')}</option>
      {data.partners.map((p) => (
        <option key={p.accountId} value={p.accountId}>
          {p.name} · {p.code}
        </option>
      ))}
    </Pick>
  );
}

function TermsEditor({ terms, onChange, lockRate = false }: { terms: Terms; onChange: (terms: Terms) => void; lockRate?: boolean }) {
  const { t } = useApp();
  const update = (part: Partial<Terms>) => onChange({ ...terms, ...part });
  const numeric = (key: 'directBps' | 'secondBps' | 'waiverBps' | 'buyoutMultiple' | 'noticeDays' | 'months', label: string, maximum = 100) => {
    const percent = key.endsWith('Bps');
    const factor = percent ? 100 : 1;
    return (
      <Field
        required
        readOnly={key === 'directBps' && lockRate}
        label={label}
        type="number"
        min={key === 'months' || key === 'buyoutMultiple' ? 1 : 0}
        max={maximum}
        step={percent ? 0.01 : 1}
        value={Number.isFinite(terms[key]) ? terms[key] / factor : ''}
        onChange={(e) => update({ [key]: Math.round(e.target.valueAsNumber * factor) })}
      />
    );
  };
  return (
    <>
      {numeric('directBps', t('partner.directRate'))}
      {numeric('secondBps', t('partner.secondRate'))}
      <Pick label={t('partner.duration')} value={terms.duration} onChange={(e) => update({ duration: e.target.value as Terms['duration'] })}>
        <option value="lifetime">{t('partner.lifetime')}</option>
        <option value="first">{t('partner.first')}</option>
        <option value="months">{t('partner.fixed')}</option>
      </Pick>
      {terms.duration === 'months' && numeric('months', t('partner.months'), 120)}
      {numeric('waiverBps', t('partner.waiverBps'))}
      {numeric('buyoutMultiple', t('partner.buyoutMultiple'), 120)}
      {numeric('noticeDays', t('partner.noticeDays'), 365)}
      <Toggle label={t('partner.canRecruit')} checked={terms.canRecruit} onChange={(e) => update({ canRecruit: e.target.checked })} />
    </>
  );
}

function TermsSummary({ terms }: { terms: Terms }) {
  const { t } = useApp();
  return (
    <dl className="grid grid-cols-2 gap-3 rounded-md bg-surface-subtle p-4 md:col-span-2 md:grid-cols-4">
      {[
        [t('partner.plan'), terms.planName],
        [t('partner.direct'), pct(terms.directBps)],
        [t('partner.second'), pct(terms.secondBps)],
        [
          t('partner.duration'),
          terms.duration === 'months'
            ? t('partner.termMonths', { count: terms.months })
            : terms.duration === 'first'
              ? t('partner.first')
              : t('partner.lifetime'),
        ],
        [t('partner.waiver'), pct(terms.waiverBps)],
        [t('partner.notice'), t('partner.termDays', { count: terms.noticeDays })],
        [t('partner.multiple'), terms.buyoutMultiple ? terms.buyoutMultiple + '×' : '—'],
        [t('partner.recruitment'), terms.canRecruit ? t('partner.standardOnly') : t('partner.off')],
      ].map(([key, value]) => (
        <div key={key}>
          <dt className="text-small text-text-muted">{key}</dt>
          <dd className="font-medium">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function Plans() {
  const { t } = useApp();
  const { data, save, busy } = useProgram();
  const [current, setCurrent] = useState<Plan | null>(null);
  const [terms, setTerms] = useState(defaults);
  const [founding, setFounding] = useState(false);
  function select(plan: Plan | null) {
    setCurrent(plan);
    setTerms(plan ? { ...plan.terms, planName: plan.name } : defaults);
    setFounding(plan?.founding ?? false);
  }
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (await save('plan', { ...(current ? { id: current.id } : {}), name: terms.planName.trim(), terms, founding })) select(null);
  }
  return (
    <>
      <Grid
        title={t('partner.plans')}
        columns={[t('partner.plan'), t('partner.direct'), t('partner.second'), t('partner.recruitment')]}
        rows={data.plans.map((p) => ({
          key: p.id,
          cells: [p.name, pct(p.terms.directBps), pct(p.terms.secondBps), p.founding ? t('partner.operatorOnly') : t('partner.standard')],
          actions: (
            <Button size="sm" onClick={() => select(p)}>
              {t('partner.edit')}
            </Button>
          ),
        }))}
      />
      <Card title={current ? t('partner.editPlan') : t('partner.newPlan')}>
        <form className={fields} onSubmit={(e) => void submit(e)}>
          <Field
            required
            label={t('partner.planName')}
            value={terms.planName}
            maxLength={100}
            onChange={(e) => setTerms({ ...terms, planName: e.target.value })}
          />
          <Toggle label={t('partner.founding')} checked={founding} onChange={(e) => setFounding(e.target.checked)} />
          <TermsEditor terms={terms} onChange={setTerms} />
          <p className="text-small text-text-muted md:col-span-2">{t('partner.historic')}</p>
          <div className={line}>
            <Button disabled={busy} type="submit" variant="primary">
              {t('partner.savePlan')}
            </Button>
            {current && <Button onClick={() => select(null)}>{t('partner.cancel')}</Button>}
          </div>
        </form>
      </Card>
    </>
  );
}

function attachment(file: File) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error('PDF could not be loaded', { cause: reader.error }));
    reader.onload = () => resolve(typeof reader.result === 'string' ? (reader.result.split(',')[1] ?? '') : '');
    reader.readAsDataURL(file);
  });
}

export function Invitation() {
  const { t, brand } = useApp();
  const { data, busy, save } = useProgram();
  const [party, setParty] = useState('');
  const [drafted, setDrafted] = useState('');
  const [accountId, setAccount] = useState('');
  const [code, setCode] = useState('');
  const [planId, setPlan] = useState('');
  const [recruiterId, setRecruiter] = useState('');
  const [terms, setTerms] = useState(defaults);
  const [override, setOverride] = useState(false);
  const [body, setBody] = useState('');
  const [signature, setSignature] = useState('');
  const [problem, setProblem] = useState(false);
  const [attachmentVersion, setAttachmentVersion] = useState(0);
  const [reading, setReading] = useState(false);
  const partner = data.partners.find((p) => p.accountId === accountId);
  const plan = data.plans.find((p) => p.id === planId);
  const recruiter = data.partners.find((p) => p.accountId === recruiterId);
  const combined = (recruiter?.terms.secondBps ?? 0) + terms.directBps;
  const existingMax = data.partners
    .filter((p) => p.recruiterId === accountId && p.status !== 'terminated')
    .reduce((n, p) => Math.max(n, p.terms.directBps + terms.secondBps), 0);
  const high = Math.max(combined, existingMax) > data.settings.maxBps;
  const legal = (data.settings.legalParty ?? '').trim();
  const draft = (next: Terms, partyText: string) =>
    plan && legal && partyText.trim()
      ? standardAgreement({
          product: brand.name,
          company: legal,
          partner: partyText,
          law: (data.settings.legalLaw ?? '').trim() || 'England and Wales',
          currency: data.settings.currency,
          founding: plan.founding,
          affiliateBps: data.plans.find((p) => !p.founding && !p.terms.canRecruit)?.terms.directBps ?? null,
          terms: next,
        })
      : '';
  useEffect(() => {
    const text = draft(terms, party);
    if (!text || (body.trim() && body !== drafted)) return;
    setBody(text);
    setDrafted(text);
  }, [terms, party, plan?.id, legal]);
  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const form = e.currentTarget;
    const file = new FormData(form).get('attachment');
    let pdf = '';
    setProblem(false);
    if (file instanceof File && file.size) {
      if (file.size > 2 * 1024 * 1024 || file.type !== 'application/pdf') {
        setProblem(true);
        return;
      }
      setReading(true);
      try {
        pdf = await attachment(file);
      } catch {
        setProblem(true);
        return;
      } finally {
        setReading(false);
      }
    }
    if (
      await save('invite', {
        accountId,
        code,
        planId,
        terms,
        ...(recruiterId ? { recruiterId } : {}),
        body: body.trim(),
        signature: signature.trim(),
        override: high && override,
        ...(pdf ? { pdf } : {}),
      })
    ) {
      form.reset();
      setAccount('');
      setPlan('');
      setRecruiter('');
      setCode('');
      setTerms(defaults);
      setOverride(false);
      setSignature('');
      setBody('');
      setDrafted('');
      setParty('');
    }
  }
  return (
    <Card title={partner ? t('partner.amend') : t('partner.invite')}>
      <form onSubmit={(e) => void submit(e)} className={fields}>
        <AccountSelect
          agencyOnly
          value={accountId}
          onChange={(id, accountName) => {
            const current = data.partners.find((p) => p.accountId === id);
            setAccount(id);
            setCode(current?.code ?? '');
            setRecruiter(current?.recruiterId ?? '');
            setSignature('');
            setBody('');
            setDrafted('');
            setParty(accountName);
            setPlan('');
            setTerms(defaults);
            setOverride(false);
          }}
        />
        <Field
          label={t('partner.code')}
          pattern="[a-z0-9][a-z0-9_\-]{1,62}"
          autoComplete="off"
          required
          value={code}
          readOnly={!!partner}
          onChange={(e) => setCode(e.target.value.trim().toLowerCase())}
        />
        <Pick
          label={t('partner.plan')}
          value={planId}
          required
          onChange={(e) => {
            const next = data.plans.find((p) => p.id === e.target.value);
            setPlan(e.target.value);
            setTerms(next ? { ...next.terms, planName: next.name } : defaults);
            if (next?.founding) setRecruiter('');
            setOverride(false);
          }}
        >
          <option value="">{t('partner.choosePlan')}</option>
          {data.plans
            .filter((p) => !partner?.recruiterId || !p.founding)
            .map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
        </Pick>
        <Pick
          label={t('partner.recruiter')}
          value={recruiterId}
          disabled={!!partner || plan?.founding === true}
          onChange={(e) => {
            setRecruiter(e.target.value);
            if (e.target.value && plan) setTerms({ ...terms, directBps: plan.terms.directBps });
            setOverride(false);
          }}
        >
          <option value="">{t('partner.operatorOnly')}</option>
          {data.partners
            .filter((p) => p.terms.canRecruit && p.accountId !== accountId && p.status === 'active')
            .map((p) => (
              <option value={p.accountId} key={p.accountId}>
                {p.name}
              </option>
            ))}
        </Pick>
        {!data.plans.length && <p className="text-text-muted md:col-span-2">{t('partner.createFirst')}</p>}
        {plan && (
          <>
            <details className="md:col-span-2">
              <summary className="cursor-pointer text-text-accent">{t('partner.adjust')}</summary>
              <div className={fields}>
                <TermsEditor
                  terms={terms}
                  lockRate={!!recruiterId}
                  onChange={(v) => {
                    setTerms(v);
                    setOverride(false);
                  }}
                />
              </div>
            </details>
            <TermsSummary terms={terms} />
            {recruiter && <p className="md:col-span-2">{t('partner.combined', { total: pct(combined) })}</p>}
            {high && (
              <Toggle
                label={t('partner.override', { rate: pct(data.settings.maxBps) })}
                required
                checked={override}
                onChange={(e) => setOverride(e.target.checked)}
              />
            )}
            {legal ? (
              <Notes label={t('partner.partyDetails')} value={party} rows={2} maxLength={1000} onChange={(e) => setParty(e.target.value)} />
            ) : (
              <Notice tone="info" title={t('partner.legalMissing')} />
            )}
            <Notes label={t('partner.terms')} value={body} rows={14} onChange={(e) => setBody(e.target.value)} required />
            <Field
              type="file"
              key={accountId}
              label={t('partner.attach')}
              name="attachment"
              accept="application/pdf"
              onChange={() => {
                setProblem(false);
                setAttachmentVersion((version) => version + 1);
              }}
            />
            <Field
              label={t('partner.signName')}
              minLength={2}
              maxLength={200}
              autoComplete="off"
              required
              value={signature}
              onChange={(e) => setSignature(e.target.value)}
            />
            {problem && <Notice tone="danger" title={t('partner.pdfError')} />}
            <div className={line}>
              <Toggle
                key={JSON.stringify([accountId, planId, body, terms, code, recruiterId, attachmentVersion, signature])}
                label={t('partner.operatorConfirm')}
                required
              />
            </div>
            <Button className="justify-self-start" variant="primary" type="submit" disabled={reading || busy || !signature.trim() || !body.trim()}>
              {t('partner.signInvite')}
            </Button>
          </>
        )}
      </form>
    </Card>
  );
}

function AgreementText({ body }: { body: string }) {
  const blocks = body.split(/\n\s*\n/).map((b) => b.trim()).filter(Boolean);
  return (
    <div className="flex max-w-3xl flex-col gap-3 text-body">
      {blocks.map((block, i) => {
        const clause = /^(\d+\.\d+)\s+([\s\S]*)$/.exec(block);
        if (clause) {
          return (
            <div key={i} className="flex gap-2">
              <span className="w-10 shrink-0 font-medium tabular-nums">{clause[1]}</span>
              <p className="whitespace-pre-wrap wrap-anywhere">{clause[2]}</p>
            </div>
          );
        }
        if (/^\d+\s+\D/.test(block) && block.length < 120 && !block.includes('\n')) {
          return (
            <h3 key={i} className="mt-3 text-title-sm">
              {block}
            </h3>
          );
        }
        if (i === 0 && block.length < 120 && !block.includes('\n')) {
          return (
            <h2 key={i} className="text-title-md">
              {block}
            </h2>
          );
        }
        return (
          <p key={i} className="whitespace-pre-wrap wrap-anywhere">
            {block}
          </p>
        );
      })}
    </div>
  );
}

function AgreementView({ agreement: a, canSign }: { agreement: Agreement; canSign: boolean }) {
  const { t } = useApp();
  const { name, date, save, busy } = useProgram();
  const [signature, setSignature] = useState('');
  const heading = name(a.partnerId) + ' · ' + date(a.createdAt) + (a.status ? ' · ' + a.status : '');
  const print = () => {
    const receipt = document.getElementById('contract-' + a.id);
    if (!receipt) return;
    const page = window.open('', '_blank');
    if (!page) return;
    page.opener = null;
    page.document.title = heading;
    const body = page.document.createElement('main');
    const h1 = page.document.createElement('h1');
    h1.textContent = heading;
    body.append(h1, receipt.cloneNode(true));
    page.document.body.append(body);
    for (const style of document.querySelectorAll('style,link[rel="stylesheet"]')) page.document.head.append(style.cloneNode(true));
    page.document.close();
    page.addEventListener('afterprint', () => page.close(), { once: true });
    page.print();
  };
  return (
    <Card
      title={heading}
      actions={
        <Button size="sm" onClick={print}>
          {t('partner.print')}
        </Button>
      }
    >
      <div className="flex flex-col gap-4 p-4">
        <article className={stack} id={'contract-' + a.id}>
          <TermsSummary terms={a.terms} />
          <AgreementText body={a.body} />
          <p className="text-small text-text-secondary">
            {t('partner.reference')} · {a.id}
          </p>
          {a.digest && (
            <p className="break-all text-small text-text-secondary">
              {t('partner.digestLabel')} · {a.digest}
            </p>
          )}
          <p>
            {t('partner.operatorSigner')} · <strong>{a.signature}</strong> · {date(a.createdAt)}
          </p>
          <p>
            {t('partner.ownerSigner')} ·{' '}
            {a.ownerSignature ? (
              <>
                <strong>{a.ownerSignature}</strong> · {date(a.signedAt)}
              </>
            ) : a.supersededAt ? (
              t('partner.superseded')
            ) : (
              t('partner.awaiting')
            )}
          </p>
        </article>
        {a.pdf && (
          <Button className="self-start" onClick={() => saveBlob(base64ToBlob(a.pdf ?? '', 'application/pdf'), a.id + '.pdf')}>
            {t('partner.downloadPdf')}
          </Button>
        )}
        {canSign && (
          <form
            className="flex flex-col gap-3 border-t border-border pt-3"
            onSubmit={(e) => {
              e.preventDefault();
              void save('sign', { id: a.id, signature: signature.trim() });
            }}
          >
            <Field
              label={t('partner.signName')}
              minLength={2}
              maxLength={200}
              autoComplete="off"
              required
              value={signature}
              onChange={(e) => setSignature(e.target.value)}
            />
            <Toggle required key={signature} label={t('partner.ownerConfirm')} />
            <Button className="self-start" type="submit" variant="primary" disabled={busy || !signature.trim()}>
              {t('partner.sign')}
            </Button>
          </form>
        )}
      </div>
    </Card>
  );
}

export function Agreements() {
  const { t } = useApp();
  const { data, admin, allowed, account } = useProgram();
  const [partner, setPartner] = useState('');
  const local = ['local', 'both'].includes(data.settings.mode);
  const agreements = data.agreements.filter((a) => !partner || a.partnerId === partner).sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  return (
    <>
      {admin && <PartnerSelect value={partner} onChange={setPartner} optional />}
      {agreements.length === 0 && <p>{t('partner.noAgreements')}</p>}
      {agreements.map((a, i) => (
        <AgreementView
          key={a.id}
          agreement={a}
          canSign={
            local &&
            !admin &&
            allowed('owner') &&
            !a.signedAt &&
            !a.supersededAt &&
            i === 0 &&
            account?.status !== 'terminated' &&
            account?.status !== 'suspended' &&
            (!a.status || a.status === 'pending')
          }
        />
      ))}
    </>
  );
}
