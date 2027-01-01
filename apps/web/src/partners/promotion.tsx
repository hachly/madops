// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice } from '@mados/ui';
import { useState } from 'react';
import { today } from '../i18n/format.ts';
import { useApp } from '../app-context.tsx';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { AccountSelect, PartnerSelect } from './agreements.tsx';
import { useProgram } from './context.tsx';
import { CopyButton, CopyLink, Field, fields, Grid, line, Notes, Pick, safeUrl, Toggle } from './shared.tsx';
import { type Campaign, type Preferences as Preference, byCurrency, earned, shareUrl, shortUrl, trafficTotals } from './model.ts';

function LinkPreview({ campaign: c }: { campaign: Campaign }) {
  const { data, busy, save, allowed, admin } = useProgram();
  const { t } = useApp();
  const partner = data.partners.find((p) => p.accountId === c.partnerId);
  if (!partner) return null;
  const long = shareUrl(data.settings, partner.code, c.kind === 'recruit', c.destination, c.slug);
  const short = shortUrl(data.settings.linkHost, c.slug);
  const qr = short + '/qr.svg';
  return (
    <Card title={c.name}>
      <div className="flex flex-wrap items-center gap-4 p-4">
        <div className="flex min-w-0 flex-1 basis-64 flex-col gap-3">
          {short && <CopyLink url={short} label={t('partner.short')} />}
          <CopyLink url={long} label={c.kind === 'recruit' ? t('partner.recruitLong') : t('partner.campaignUrl')} />
          <div className={line}>
            {short && (
              <Button asChild size="sm">
                <a href={qr} download={c.slug + '.svg'} target="_blank" rel="noopener noreferrer">
                  {t('partner.qr')}
                </a>
              </Button>
            )}
            {!admin && allowed('links') && c.slug !== partner.code && (
              <Button size="sm" disabled={busy} onClick={() => void save('archive', { id: c.id })}>
                {t('partner.archive')}
              </Button>
            )}
          </div>
        </div>
        {short && <img className="size-36 rounded-md border border-border" referrerPolicy="no-referrer" src={qr} alt={t('partner.qrAlt')} />}
      </div>
    </Card>
  );
}

export function Campaigns() {
  const { t } = useApp();
  const { admin, allowed, account, data, name, money, busy, save, links: primary } = useProgram();
  const [selected, setSelected] = useState('');
  const [showArchive, setShowArchive] = useState(false);
  const [creating, setCreating] = useState(false);
  const links = data.campaigns.filter((c) => c.archived === showArchive);
  const detail = links.find((c) => c.id === selected) ?? links[0];
  const analytics = allowed('analytics');
  const finances = analytics && allowed('finance');
  const { byCampaign } = trafficTotals(data.visits);
  return (
    <>
      {account && allowed('links') && (
        <>
          <Card title={t('partner.links')}>
            <div className="grid gap-4 p-4 md:grid-cols-2">
              <CopyLink url={primary.referral} label={t('partner.link')} />
              {primary.recruitment && <CopyLink url={primary.recruitment} label={t('partner.recruitUrl')} />}
            </div>
          </Card>
          {creating && (
          <Card title={t('partner.newCampaign')}>
            <form
              className={fields}
              onSubmit={(e) => {
                e.preventDefault();
                const form = e.currentTarget;
                const raw = Object.fromEntries(new FormData(form));
                void save<{ id?: string }>('campaign', raw).then((result) => {
                  if (result) {
                    form.reset();
                    setCreating(false);
                    setShowArchive(false);
                    setSelected(result.id ?? '');
                  }
                });
              }}
            >
              <Field label={t('partner.campaignName')} required name="name" maxLength={100} />
              <Field label={t('partner.slug')} required name="slug" pattern="[a-z0-9][a-z0-9_\-]{1,62}" maxLength={63} />
              <Field label={t('partner.destination')} name="destination" type="url" defaultValue={data.settings.siteUrl} required />
              <Field label={t('partner.channel')} name="channel" maxLength={80} />
              <Pick label={t('partner.linkType')} name="kind">
                <option value="referral">{t('partner.customer')}</option>
                {account.terms.canRecruit && <option value="recruit">{t('partner.standardOnly')}</option>}
              </Pick>
              <div className={line + ' self-end'}>
                <Button disabled={busy} type="submit" variant="primary">
                  {t('partner.createCampaign')}
                </Button>
                <Button onClick={() => setCreating(false)}>{t('partner.cancel')}</Button>
              </div>
            </form>
          </Card>
          )}
        </>
      )}
      <Grid
        title={t('partner.campaigns')}
        download="campaigns"
        extra={
          <>
            <Toggle label={t('partner.archived')} checked={showArchive} onChange={(e) => setShowArchive(e.target.checked)} />
            {account && allowed('links') && !creating && (
              <Button size="sm" variant="primary" onClick={() => setCreating(true)}>
                {t('partner.newCampaign')}
              </Button>
            )}
          </>
        }
        columns={[
          t('partner.campaignName'),
          ...(admin ? [t('partner.partner')] : []),
          t('partner.channel'),
          ...(analytics ? [t('partner.clicks'), t('partner.views'), t('partner.signups'), t('partner.paid')] : []),
          ...(finances ? [t('partner.mrr'), t('partner.revenue'), t('partner.commissions')] : []),
        ]}
        rows={links.map((c) => {
          const refs = data.referrals.filter((r) => r.campaignId === c.id);
          const customers = new Set(refs.map((r) => r.customerId));
          const entries = data.ledger.filter((r) => earned(r) && customers.has(r.customerId) && c.partnerId === r.partnerId);
          const traffic = byCampaign.get(c.id);
          return {
            key: c.id,
            cells: [
              c.name,
              ...(admin ? [name(c.partnerId)] : []),
              c.channel,
              ...(analytics ? [traffic?.click ?? 0, traffic?.view ?? 0, refs.length, refs.filter((r) => r.firstPaidAt).length] : []),
              ...(finances
                ? [
                    byCurrency(
                      refs.filter((r) => !r.risk),
                      (r) => r.currency,
                      (r) => r.mrr,
                      money,
                      data.settings.currency,
                    ),
                    byCurrency(
                      entries,
                      (r) => r.currency,
                      (r) => r.revenue,
                      money,
                      data.settings.currency,
                    ),
                    byCurrency(
                      entries,
                      (r) => r.currency,
                      (r) => r.commission,
                      money,
                      data.settings.currency,
                    ),
                  ]
                : []),
            ],
            actions:
              !showArchive && (admin || allowed('links')) ? (
                <Button size="sm" onClick={() => setSelected(c.id)}>
                  {t('partner.showLinks')}
                </Button>
              ) : null,
          };
        })}
      />
      {detail && !showArchive && (admin || allowed('links')) && <LinkPreview campaign={detail} />}
    </>
  );
}

export function Resources() {
  const { t } = useApp();
  const { admin, data, save, busy, links } = useProgram();
  const link = links.referral;
  return (
    <>
      {admin && (
        <Card title={t('partner.newResource')}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              const form = e.currentTarget;
              const values = new FormData(form);
              if (!values.get('planId')) values.delete('planId');
              void save('resource', Object.fromEntries(values)).then((s) => {
                if (s) form.reset();
              });
            }}
          >
            <Field required name="title" label={t('partner.title')} />
            <Field required name="category" label={t('partner.category')} />
            <Field type="url" name="url" label={t('partner.assetUrl')} />
            <Pick name="planId" label={t('partner.audience')}>
              <option value="">{t('partner.allPartners')}</option>
              {data.plans.map((p) => (
                <option value={p.id} key={p.id}>
                  {p.name}
                </option>
              ))}
            </Pick>
            <Notes name="body" rows={5} label={t('partner.body')} required />
            <p className="text-small text-text-muted md:col-span-2">{t('partner.templateTip', { token: '{{link}}' })}</p>
            <Button className="justify-self-start" type="submit" disabled={busy} variant="primary">
              {t('partner.publish')}
            </Button>
          </form>
        </Card>
      )}
      <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
        {data.resources.map((r) => {
          const body = link ? r.body.replaceAll('{{link}}', link) : r.body;
          const url = safeUrl(r.url);
          return (
            <Card title={r.title} key={r.id}>
              <div className="flex flex-col gap-3 p-4">
                <p className="text-small text-text-muted">{r.category}</p>
                <p className="whitespace-pre-wrap wrap-anywhere">{body}</p>
                <div className={line}>
                  <CopyButton value={body} />
                  {url && (
                    <Button asChild size="sm">
                      <a rel="noopener noreferrer" target="_blank" href={url}>
                        {t('partner.open')}
                      </a>
                    </Button>
                  )}
                </div>
              </div>
            </Card>
          );
        })}
        {!data.resources.length && <p className="text-text-muted">{t('partner.noResources')}</p>}
      </div>
    </>
  );
}

export function Recruits() {
  const { account, data, date, links, allowed } = useProgram();
  const { t } = useApp();
  return (
    <>
      {allowed('links') && links.recruitment && <CopyLink label={t('partner.recruitUrl')} url={links.recruitment} />}
      <Grid
        title={t('partner.recruits')}
        columns={[t('partner.account'), t('partner.created')]}
        rows={data.partners
          .filter((p) => p.recruiterId === account?.accountId)
          .map((p) => ({ key: p.accountId, cells: [p.name, date(p.createdAt)], status: p.status }))}
      />
    </>
  );
}

export function Referrals() {
  const { t } = useApp();
  const { data, name, admin, account, date, money, busy, save, allowed } = useProgram();
  const [claim, setClaim] = useState('');
  const [override, setOverride] = useState(false);
  const [risk, setRisk] = useState('');
  const [attribution, setAttribution] = useState(false);
  const [customerId, setCustomer] = useState('');
  const [partnerId, setPartner] = useState('');
  const [approve, setApprove] = useState(true);
  const [reason, setReason] = useState('');
  const selected = data.claims.find((c) => c.id === claim);
  function reset() {
    setClaim('');
    setOverride(false);
    setRisk('');
    setCustomer('');
    setPartner('');
    setReason('');
    setAttribution(false);
    setApprove(true);
  }
  const financial = allowed('finance');
  const tiered = data.referrals.some((r) => r.tier === 2);
  return (
    <>
      {admin && (
        <div>
          <Button
            onClick={() => {
              reset();
              setAttribution(true);
            }}
          >
            {t('partner.attribute')}
          </Button>
        </div>
      )}
      {admin && (selected || risk || attribution) && (
        <Card title={selected?.name ?? (risk ? t('partner.reviewRisk') : t('partner.attribute'))}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              const task = selected
                ? save('resolve', { id: claim, approve, override, ...(approve ? { customerId } : {}), reason })
                : risk
                  ? save('risk', { customerId: risk, approve, reason })
                  : save('attribute', { customerId, partnerId, reason });
              void task.then((s) => {
                if (s) reset();
              });
            }}
          >
            {selected && <p className="md:col-span-2 wrap-anywhere">{selected.details}</p>}
            {risk && (
              <p>
                {data.referrals.find((r) => r.customerId === risk)?.name} · {risk}
              </p>
            )}
            {!attribution && (
              <Pick label={t('partner.decision')} value={approve ? 'approve' : 'reject'} onChange={(e) => setApprove(e.target.value === 'approve')}>
                <option value="approve">{t('partner.approve')}</option>
                <option value="reject">{t('partner.reject')}</option>
              </Pick>
            )}
            {selected && approve && <Toggle label={t('partner.overrideClaim')} checked={override} onChange={(e) => setOverride(e.target.checked)} />}
            {!risk && approve && <AccountSelect value={customerId} onChange={setCustomer} />}
            {attribution && <PartnerSelect value={partnerId} onChange={setPartner} />}
            <Notes label={t('partner.reason')} required value={reason} onChange={(e) => setReason(e.target.value)} />
            <div className={line}>
              <Button variant="primary" type="submit" disabled={busy || !reason.trim()}>
                {t('partner.recordDecision')}
              </Button>
              <Button onClick={reset}>{t('partner.cancel')}</Button>
            </div>
          </form>
        </Card>
      )}
      {allowed('analytics') && (
        <Grid
          title={t('partner.referrals')}
          download="referrals"
          columns={[
            t('partner.customer'),
            t('partner.email'),
            ...(admin ? [t('partner.partner')] : []),
            ...(tiered ? [t('partner.tier')] : []),
            t('partner.plan'),
            t('partner.joined'),
            t('partner.firstPaid'),
            t('partner.renewal'),
            t('partner.cancellation'),
            t('partner.source'),
            ...(financial ? [t('partner.mrr'), t('partner.revenue'), t('partner.commissions')] : []),
            ...(admin ? [t('partner.risk')] : []),
          ]}
          rows={data.referrals.map((r) => {
            const ledger = data.ledger.filter((e) => e.customerId === r.customerId && earned(e));
            return {
              key: r.customerId,
              cells: [
                r.name || (r.tier === 2 ? t('partner.viaAffiliate') : admin ? r.customerId : '—'),
                r.email ?? '',
                ...(admin ? [r.partnerId ? name(r.partnerId) : ''] : []),
                ...(tiered ? [r.tier ?? 1] : []),
                r.planId ?? '',
                date(r.signedUpAt),
                date(r.firstPaidAt),
                date(r.renewsAt),
                date(r.cancelAt),
                r.source ?? '',
                ...(financial
                  ? [
                      money(r.mrr, r.currency),
                      byCurrency(
                        ledger.filter((e) => !admin || e.tier === 1),
                        (e) => e.currency,
                        (e) => e.revenue,
                        money,
                        data.settings.currency,
                      ),
                      byCurrency(
                        ledger,
                        (e) => e.currency,
                        (e) => e.commission,
                        money,
                        data.settings.currency,
                      ),
                    ]
                  : []),
                ...(admin ? [r.risk === 'rejected' ? t('partner.rejected') : r.risk ? t('partner.held') + ' · ' + r.risk : ''] : []),
              ],
              status: r.status,
              actions:
                admin && r.risk && r.risk !== 'rejected' ? (
                  <Button
                    size="sm"
                    onClick={() => {
                      reset();
                      setRisk(r.customerId);
                    }}
                  >
                    {t('partner.reviewRisk')}
                  </Button>
                ) : null,
            };
          })}
        />
      )}
      {account?.status === 'active' && allowed('analytics') && (
        <Card title={t('partner.claim')}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              const form = e.currentTarget;
              void save('claim', Object.fromEntries(new FormData(form))).then((s) => {
                if (s) form.reset();
              });
            }}
          >
            <Field label={t('partner.business')} name="name" required />
            <Field label={t('partner.introduced')} type="date" max={today('UTC')} name="introducedAt" required />
            <Notes name="details" required label={t('partner.details')} />
            <Button type="submit" disabled={busy} variant="primary" className="justify-self-start">
              {t('partner.submitClaim')}
            </Button>
          </form>
        </Card>
      )}
      <Grid
        title={t('partner.claims')}
        columns={[t('partner.partner'), t('partner.business'), t('partner.introduced'), t('partner.reason')]}
        rows={data.claims.map((c) => ({
          key: c.id,
          cells: [name(c.partnerId), c.name, c.introducedAt, c.reason ?? ''],
          status: c.status,
          actions:
            admin && c.status === 'pending' ? (
              <Button
                size="sm"
                onClick={() => {
                  reset();
                  setClaim(c.id);
                }}
              >
                {t('partner.risk')}
              </Button>
            ) : null,
        }))}
      />
    </>
  );
}

function Access() {
  const { t } = useApp();
  const { data, save, busy } = useProgram();
  const { session } = useApi();
  const [userId, setUser] = useState('');
  const [query, setQuery] = useState('');
  const users = useToolQuery('users.list', { limit: 200, ...(query ? { query } : {}) });
  const [permissions, setPermissions] = useState<string[]>([]);
  const rights = [
    ['analytics', t('partner.analytics')],
    ['links', t('partner.manageLinks')],
    ['finance', t('partner.viewFinancial')],
    ['payouts', t('partner.managePayout')],
  ] as const;
  return (
    <Card title={t('partner.permissions')}>
      <form
        className={fields}
        onSubmit={(e) => {
          e.preventDefault();
          void save('grant', { userId, permissions }).then((s) => {
            if (s) {
              setUser('');
              setPermissions([]);
            }
          });
        }}
      >
        <Field
          label={t('partner.findUser')}
          type="search"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setUser('');
            setPermissions([]);
          }}
        />
        <Pick
          label={t('partner.user')}
          required
          value={userId}
          onChange={(e) => {
            const id = e.target.value;
            setUser(id);
            setPermissions(data.team.find((g) => g.userId === id)?.permissions ?? []);
          }}
        >
          <option value="">{t('partner.chooseUser')}</option>
          {users.data?.users
            .filter((u) => u.id !== session.userId && !(u.role && 'builtIn' in u.role && u.role.builtIn === 'owner'))
            .map((u) => (
              <option value={u.id} key={u.id}>
                {u.name} · {u.email}
              </option>
            ))}
        </Pick>
        {users.error && <Notice tone="danger" title={users.error.message} />}
        {userId && rights.map(([key, label]) => (
          <Toggle
            key={key}
            label={label}
            checked={permissions.includes(key)}
            onChange={(e) => setPermissions(e.target.checked ? [...permissions, key] : permissions.filter((p) => p !== key))}
          />
        ))}
        {userId && (
          <div className={line}>
            <Button disabled={busy} variant="primary" type="submit">
              {permissions.length ? t('partner.saveAccess') : t('partner.revoke')}
            </Button>
          </div>
        )}
      </form>
    </Card>
  );
}

export function Preferences() {
  const { t } = useApp();
  const { busy, save, data, allowed, date } = useProgram();
  const selected = data.preferences;
  const [events, setEvents] = useState<string[]>(selected?.events ?? ['signup', 'paid', 'upgrade', 'cancel', 'commission', 'recruit', 'payout']);
  const [digest, setDigest] = useState<Preference['digest']>(selected?.digest ?? 'off');
  const keys = [
    ['signup', t('partner.signups')],
    ['paid', t('partner.first')],
    ['upgrade', t('partner.upgrade')],
    ['cancel', t('partner.cancelled')],
    ['commission', t('partner.commissions')],
    ['recruit', t('partner.recruits')],
    ['payout', t('partner.payouts')],
  ] as const;
  return (
    <>
      {allowed('owner') && <Access />}
      {allowed('owner') && (
        <Card title={t('partner.notifications')}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              const form = new FormData(e.currentTarget);
              void save('preferences', { events, digest, inApp: form.has('inApp'), email: form.has('email') });
            }}
          >
            <Toggle name="inApp" label={t('partner.inApp')} defaultChecked={selected?.inApp ?? true} />
            <Toggle name="email" label={t('partner.email')} defaultChecked={selected?.email ?? false} />
            <Pick label={t('partner.digest')} value={digest} onChange={(e) => setDigest(e.target.value as Preference['digest'])}>
              <option value="off">{t('partner.off')}</option>
              <option value="weekly">{t('partner.weekly')}</option>
              <option value="monthly">{t('partner.monthly')}</option>
            </Pick>
            <div className="grid gap-2 md:col-span-2 md:grid-cols-2">
              {keys.map(([key, label]) => (
                <Toggle
                  key={key}
                  label={label}
                  checked={events.includes(key)}
                  onChange={(e) => setEvents(e.target.checked ? [...events, key] : events.filter((v) => v !== key))}
                />
              ))}
            </div>
            <Button className="justify-self-start" type="submit" disabled={busy} variant="primary">
              {t('partner.saveSettings')}
            </Button>
          </form>
        </Card>
      )}
      <Grid
        title={t('partner.activity')}
        columns={[t('partner.created'), t('partner.message')]}
        rows={(data.notifications ?? []).map((n) => ({ key: n.id, cells: [date(n.createdAt), n.message] }))}
      />
    </>
  );
}
