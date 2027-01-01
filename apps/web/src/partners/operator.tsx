// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice } from '@mados/ui';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';
import { parseMicros, today } from '../i18n/format.ts';
import { AccountSelect, PartnerSelect } from './agreements.tsx';
import { useProgram } from './context.tsx';
import { CopyButton, textField, Field, fields, Grid, line, Notes, Pick, Toggle } from './shared.tsx';
import { pct } from './model.ts';

export function Operators() {
  const { t } = useApp();
  const { data, date, name, save, busy } = useProgram();
  const [accountId, setAccount] = useState('');
  const [status, setStatus] = useState('');
  const [reason, setReason] = useState('');
  const selected = data.partners.find((p) => p.accountId === accountId);
  return (
    <>
      <Grid
        title={t('partner.partners')}
        download="partners"
        columns={[
          t('partner.account'),
          t('partner.code'),
          t('partner.plan'),
          t('partner.direct'),
          t('partner.second'),
          t('partner.recruiter'),
          t('partner.created'),
        ]}
        rows={data.partners.map((p) => ({
          key: p.accountId,
          cells: [
            p.name,
            p.code,
            p.terms.planName,
            pct(p.terms.directBps),
            pct(p.terms.secondBps),
            p.recruiterId ? name(p.recruiterId) : '',
            date(p.createdAt),
          ],
          status: p.status,
          actions:
            p.status !== 'terminated' ? (
              <Button
                size="sm"
                onClick={() => {
                  setAccount(p.accountId);
                  setStatus('');
                  setReason('');
                }}
              >
                {t('partner.manage')}
              </Button>
            ) : null,
        }))}
      />
      {selected && (
        <Card title={selected.name}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              void save('status', { accountId, status, reason }).then((result) => {
                if (result) setAccount('');
              });
            }}
          >
            <Pick required label={t('partner.status')} value={status} onChange={(e) => setStatus(e.target.value)}>
              <option value="">{t('partner.changeStatus')}</option>
              {selected.status === 'suspended' && <option value="active">{t('partner.resume')}</option>}
              {selected.status === 'active' && <option value="suspended">{t('partner.suspend')}</option>}
              <option value="terminated">{t('partner.terminate')}</option>
            </Pick>
            <Field label={t('partner.reason')} value={reason} onChange={(e) => setReason(e.target.value)} required />
            {status === 'terminated' && <Toggle label={t('partner.termination')} required />}
            <div className={line}>
              <Button type="submit" disabled={busy || !reason.trim()} variant={status === 'terminated' ? 'danger' : 'primary'}>
                {t('partner.changeStatus')}
              </Button>
              <Button onClick={() => setAccount('')}>{t('partner.cancel')}</Button>
            </div>
          </form>
        </Card>
      )}
    </>
  );
}

export function Config() {
  const { t } = useApp();
  const { data, save, busy } = useProgram();
  const s = data.settings;
  const [mode, setMode] = useState(s.mode);
  const local = mode === 'local' || mode === 'both';
  const cloud = mode === 'cloud' || mode === 'both';
  const [invalid, setInvalid] = useState(false);
  const embed = document.createElement('script');
  embed.defer = true;
  embed.src = 'https://' + s.linkHost + '/partner.js';
  embed.dataset['signup'] = s.signupUrl;
  const script = embed.outerHTML;
  return (
    <>
      <Card title={t('partner.configuration')}>
        <form
          className={fields}
          onSubmit={(e) => {
            e.preventDefault();
            const values = new FormData(e.currentTarget);
            const rates: Record<string, number> = {};
            for (const row of textField(values, 'rates')
              .split('\n')
              .map((r) => r.trim())
              .filter(Boolean)) {
              const [currency, rate, extra] = row.split(/\s+/);
              if (!currency || !/^[A-Z]{3}$/.test(currency) || !rate || !Number.isFinite(Number(rate)) || Number(rate) <= 0 || extra) {
                setInvalid(true);
                return;
              }
              rates[currency] = Number(rate);
            }
            setInvalid(false);
            void save('settings', {
              mode,
              siteUrl: values.get('siteUrl'),
              signupUrl: values.get('signupUrl'),
              linkHost: values.get('linkHost'),
              cloudUrl: values.get('cloudUrl'),
              windowDays: Number(values.get('days')),
              currency: values.get('currency'),
              rates,
              maxBps: Math.round(Number(values.get('max')) * 100),
              legalParty: textField(values, 'legalParty').trim(),
              legalLaw: textField(values, 'legalLaw').trim(),
            });
          }}
        >
          <Pick label={t('partner.programMode')} value={mode} onChange={(e) => setMode(e.target.value as typeof mode)}>
            <option value="disabled">{t('partner.off')}</option>
            <option value="cloud">{t('partner.cloudOnly')}</option>
            <option value="local">{t('partner.localOnly')}</option>
            <option value="both">{t('partner.both')}</option>
          </Pick>
          <Field label={t('partner.cloudUrl')} name="cloudUrl" required={cloud} type="url" defaultValue={s.cloudUrl} />
          <Field label={t('partner.site')} name="siteUrl" required={local} type="url" defaultValue={s.siteUrl} />
          <Field label={t('partner.signup')} name="signupUrl" required={local} type="url" defaultValue={s.signupUrl} />
          <Field label={t('partner.host')} name="linkHost" required={local} defaultValue={s.linkHost} />
          <Field label={t('partner.window')} name="days" required type="number" min={1} max={365} defaultValue={s.windowDays} />
          <Field label={t('partner.max')} name="max" required type="number" min={0.01} max={100} step="0.01" defaultValue={s.maxBps / 100} />
          <Field label={t('partner.currency')} name="currency" required pattern="[A-Z]{3}" defaultValue={s.currency} />
          <Notes
            label={t('partner.rates')}
            name="rates"
            defaultValue={Object.entries(s.rates ?? {})
              .map(([currency, rate]) => currency + ' ' + String(rate))
              .join('\n')}
          />
          <Notes label={t('partner.legalParty')} name="legalParty" rows={3} maxLength={1000} defaultValue={s.legalParty ?? ''} />
          <Field label={t('partner.legalLaw')} name="legalLaw" maxLength={120} defaultValue={s.legalLaw ?? ''} />
          {invalid && <Notice tone="danger" title={t('partner.rateError')} />}
          <div className={line}>
            <Button type="submit" disabled={busy} variant="primary">
              {t('partner.saveSettings')}
            </Button>
          </div>
        </form>
      </Card>
      {['local', 'both'].includes(s.mode) && s.linkHost && s.signupUrl && (
        <Card title={t('partner.tracking')}>
          <div className="flex flex-col gap-3 p-4">
            <p>{t('partner.trackingHint')}</p>
            <div className="flex flex-wrap items-center gap-2">
              <code className="break-all">{script}</code>
              <CopyButton value={script} />
            </div>
          </div>
        </Card>
      )}
    </>
  );
}

export function Discounts() {
  const { t } = useApp();
  const { admin, data, money, name, date, busy, save } = useProgram();
  const [partnerId, setPartner] = useState('');
  const [percent, setPercent] = useState(true);
  const [invalid, setInvalid] = useState(false);
  return (
    <>
      {admin && (
        <Card title={t('partner.newDiscount')}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              const form = e.currentTarget;
              const values = new FormData(form);
              const currency = textField(values, 'currency');
              const amount = percent ? 0 : parseMicros(textField(values, 'amount'), currency);
              if (amount === null || (!percent && amount <= 0)) {
                setInvalid(true);
                return;
              }
              setInvalid(false);
              void save('discount', {
                partnerId,
                code: values.get('code'),
                amount,
                bps: percent ? Math.round(Number(values.get('amount')) * 100) : 0,
                months: Number(values.get('months')),
                currency,
                maxUses: Number(values.get('uses')),
                ...(values.get('endsAt') ? { endsAt: textField(values, 'endsAt') + 'T23:59:59Z' } : {}),
                ...(values.get('planId') ? { planId: values.get('planId') } : {}),
              }).then((s) => {
                if (s) {
                  form.reset();
                  setPartner('');
                }
              });
            }}
          >
            <PartnerSelect value={partnerId} onChange={setPartner} />
            <Field required name="code" minLength={2} maxLength={64} pattern="[A-Za-z0-9_\-]{2,64}" label={t('partner.discountCode')} />
            <Pick label={t('partner.discountType')} value={percent ? 'percent' : 'fixed'} onChange={(e) => setPercent(e.target.value === 'percent')}>
              <option value="percent">{t('partner.percent')}</option>
              <option value="fixed">{t('partner.monthlyAmount')}</option>
            </Pick>
            <Field
              key={String(percent)}
              required
              type="number"
              min="0.01"
              step="0.01"
              max={percent ? 100 : undefined}
              name="amount"
              label={percent ? t('partner.percent') : t('partner.monthlyAmount')}
            />
            <Field required name="currency" pattern="[A-Z]{3}" defaultValue={data.settings.currency} label={t('partner.discountCurrency')} />
            <Field name="planId" label={t('partner.eligiblePlan')} />
            <Field required name="months" type="number" defaultValue="1" min="0" max="1200" label={t('partner.discountDuration')} />
            <Field required name="uses" type="number" defaultValue="100" min="1" label={t('partner.maxUses')} />
            <Field name="endsAt" type="date" min={today('UTC')} label={t('partner.expires')} />
            {invalid && <Notice tone="danger" title={t('partner.amountError')} />}
            <div className={line}>
              <Button type="submit" variant="primary" disabled={busy}>
                {t('partner.newDiscount')}
              </Button>
            </div>
          </form>
        </Card>
      )}
      <Notice tone="info" title={t('partner.couponCredit')} description={t('partner.couponTerm')} />
      <Grid
        title={t('partner.discounts')}
        columns={[t('partner.partner'), t('partner.discountCode'), t('partner.value'), t('partner.months'), t('partner.maxUses'), t('partner.expires')]}
        rows={data.discounts.map((d) => ({
          key: d.code,
          cells: [
            name(d.partnerId),
            d.code,
            d.bps ? pct(d.bps) : t('partner.discountMonthly', { amount: money(d.amount, d.currency) }),
            d.months || t('partner.ongoing'),
            d.maxUses ?? t('partner.unlimited'),
            date(d.endsAt),
          ],
          actions: <CopyButton value={d.code} />,
        }))}
      />
    </>
  );
}

export function Waivers() {
  const { t } = useApp();
  const { data, date, name, save, busy } = useProgram();
  const [accountId, setAccount] = useState('');
  return (
    <>
      <Card title={t('partner.grantWaiver')}>
        <form
          className={fields}
          onSubmit={(e) => {
            e.preventDefault();
            const form = e.currentTarget;
            const values = new FormData(form);
            void save('waiver', {
              accountId,
              bps: Math.round(Number(values.get('percent')) * 100),
              partnerOnly: values.has('active'),
              reason: values.get('reason'),
              ...(values.get('endsAt') ? { endsAt: textField(values, 'endsAt') + 'T23:59:59Z' } : {}),
            }).then((s) => {
              if (s) {
                setAccount('');
                form.reset();
              }
            });
          }}
        >
          <AccountSelect value={accountId} onChange={setAccount} />
          <Field required name="percent" label={t('partner.waiverBps')} type="number" min={0} max={100} step="0.01" />
          <Field name="endsAt" type="date" min={today('UTC')} label={t('partner.expires')} />
          <Toggle name="active" label={t('partner.partnerOnly')} />
          <Notes required name="reason" label={t('partner.reason')} />
          <div className={line}>
            <Button type="submit" disabled={busy} variant="primary">
              {t('partner.grantWaiver')}
            </Button>
            <p className="text-small text-text-muted">{t('partner.usage')}</p>
          </div>
        </form>
      </Card>
      <Grid
        title={t('partner.waivers')}
        columns={[t('partner.account'), t('partner.waiver'), t('partner.expires'), t('partner.reason')]}
        rows={data.waivers.map((w) => ({ key: w.id ?? w.accountId, cells: [name(w.accountId), pct(w.bps), date(w.endsAt), w.reason] }))}
      />
    </>
  );
}
