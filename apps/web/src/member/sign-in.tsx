// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BrandMark, Button, Card, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { useSearch } from '@tanstack/react-router';
import { useCallback, useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { devSignInAvailable } from '../api/dev-sign-in.ts';
import { devMemberSignIn, type MemberSession } from '../api/member-session.ts';
import { signInInfo, startSignIn } from '../api/oidc.ts';
import { ToolCallError } from '../api/tools.ts';
import { visitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';

function Frame({ children }: { children: ReactNode }) {
  const { t, brand } = useApp();
  const title = t('member.signIn.title', { name: brand.name });
  useEffect(() => {
    document.title = title;
  }, [title]);
  return (
    <div className="flex min-h-dvh flex-col items-center bg-bg px-4 py-10 text-text md:py-20" data-testid="member-sign-in">
      <div className="flex w-full max-w-100 flex-col gap-4">
        <div className="flex items-center gap-2" data-testid="member-sign-in-brand">
          <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />
          <span className="text-product-name text-text">{brand.name}</span>
        </div>
        <h1 className="text-title-md text-text">{title}</h1>
        {children}
      </div>
    </div>
  );
}

type LinkPage = 'join' | 'reset' | 'sign-in';

export function isSignInPage(path: string): boolean {
  const page = path.split('/')[0] ?? '';
  return page === 'sign-in' || page === 'join' || page === 'reset';
}

function pageOf(slug: string): { page: string; rest: string } {
  const base = `/portal/${slug}`;
  const path = window.location.pathname;
  const rest = path.startsWith(base) ? path.slice(base.length).replace(/^\/+/, '') : '';
  return { page: rest.split('/')[0] ?? '', rest };
}

export function MemberSignIn({ slug, onSignedIn }: { slug: string; onSignedIn: (session: MemberSession) => void }) {
  const search: Record<string, unknown> = useSearch({ strict: false });
  const authRequest = typeof search['authRequest'] === 'string' ? search['authRequest'] : null;
  const link = typeof search['link'] === 'string' ? search['link'] : null;
  const { page } = pageOf(slug);
  const linkPage: LinkPage | null = link === null ? null : page === 'join' || page === 'reset' ? page : 'sign-in';
  if (authRequest === null) return <StartPortalSignIn slug={slug} linkPage={linkPage} link={link} onSignedIn={onSignedIn} />;
  return <PortalSignIn slug={slug} authRequest={authRequest} linkPage={linkPage} link={link} />;
}

function StartPortalSignIn({ slug, linkPage, link, onSignedIn }: { slug: string; linkPage: LinkPage | null; link: string | null; onSignedIn: (session: MemberSession) => void }) {
  const { t } = useApp();
  const [problem, setProblem] = useState<'unavailable' | 'failed' | 'dev' | null>(null);
  useEffect(() => {
    let live = true;
    const { rest } = pageOf(slug);
    const next = link === null && rest !== '' && rest !== 'sign-in' ? `/portal/${slug}/${rest}${window.location.search}` : null;
    const page = link === null || linkPage === null ? 'sign-in' : `${linkPage}?${new URLSearchParams({ link }).toString()}`;
    signInInfo('portal')
      .then(async (info) => {
        if (!live) return;
        if (info === null) setProblem(devSignInAvailable ? 'dev' : 'unavailable');
        else await startSignIn(info, next, { slug, page });
      })
      .catch(() => {
        if (live) setProblem('failed');
      });
    return () => {
      live = false;
    };
  }, [slug, linkPage, link]);
  if (problem === 'dev') return <DevMemberSignIn onSignedIn={onSignedIn} />;
  return (
    <Frame>
      {problem === null ? (
        <div className="flex flex-col gap-3" aria-busy="true" data-testid="member-sign-in-starting">
          <p className="text-body text-text-secondary" role="status">
            {t('signIn.starting')}
          </p>
          <Skeleton className="w-1/2" />
        </div>
      ) : (
        <Notice tone={problem === 'failed' ? 'danger' : 'info'} title={problem === 'failed' ? t('signIn.failedDescription') : t('member.signIn.noRequest')} data-testid="member-sign-in-problem" />
      )}
    </Frame>
  );
}

function PortalSignIn({ slug, authRequest, linkPage, link }: { slug: string; authRequest: string; linkPage: LinkPage | null; link: string | null }) {
  const { t } = useApp();
  const id = useId();
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState<'sign-in' | 'reset' | null>(null);
  const [linkSpent, setLinkSpent] = useState(false);
  const tried = useRef(false);
  const choosing = link !== null && linkPage !== null && linkPage !== 'sign-in' && !linkSpent;

  const finish = useCallback(async (input: Record<string, string>) => {
    setBusy(true);
    setProblem(null);
    try {
      const answer = await visitorClient(null).call('memberships.auth.sign-in', { portal: slug, authRequest, ...input });
      if (answer.callbackUrl) window.location.assign(answer.callbackUrl);
      else setProblem(t('member.signIn.noRequest'));
    } catch (caught) {
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  }, [slug, authRequest, t]);

  useEffect(() => {
    if (link === null || linkPage !== 'sign-in' || tried.current) return;
    tried.current = true;
    void finish({ link }).then(() => setLinkSpent(true));
  }, [link, linkPage, finish]);

  const sendLink = async (kind: 'sign-in' | 'reset') => {
    setProblem(null);
    try {
      await visitorClient(null).call(kind === 'sign-in' ? 'memberships.auth.magic-link' : 'memberships.auth.reset-password', { portal: slug, email: email.trim() });
      setSent(kind);
    } catch (caught) {
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    }
  };

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (choosing && link !== null) void finish({ link, newPassword: password });
    else void finish({ email: email.trim(), password });
  };

  if (link !== null && linkPage === 'sign-in' && !linkSpent)
    return (
      <Frame>
        <div className="flex flex-col gap-3" aria-busy="true">
          <p className="text-body text-text-secondary" role="status">
            {t('signIn.finishing')}
          </p>
          <Skeleton className="w-1/2" />
        </div>
      </Frame>
    );

  return (
    <Frame>
      {problem ? <Notice tone="danger" title={problem} data-testid="member-sign-in-problem" /> : null}
      {sent ? (
        <Notice
          tone="success"
          title={t('member.signIn.linkSent')}
          description={sent === 'sign-in' ? t('member.signIn.linkSentDescription', { email: email.trim() }) : t('portal.m.signIn.resetSent', { email: email.trim() })}
          data-testid="member-link-sent"
        />
      ) : null}
      {choosing ? <p className="text-body text-text-secondary">{t(linkPage === 'join' ? 'portal.m.signIn.join' : 'portal.m.signIn.reset')}</p> : null}
      <Card>
        <form className="flex flex-col gap-3 p-4" onSubmit={submit}>
          {choosing ? null : (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${id}-email`}>{t('member.signIn.email')}</Label>
              <Input id={`${id}-email`} type="email" autoComplete="email" value={email} onChange={(e) => setEmail(e.target.value)} data-testid="member-email" />
            </div>
          )}
          <div className="flex flex-col gap-1.5">
            <Label htmlFor={`${id}-password`}>{t(choosing ? 'portal.m.signIn.newPassword' : 'member.signIn.password')}</Label>
            <Input
              id={`${id}-password`}
              type="password"
              autoComplete={choosing ? 'new-password' : 'current-password'}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              data-testid={choosing ? 'member-new-password' : 'member-password'}
            />
          </div>
          <Button type="submit" variant="primary" disabled={busy || !password || (!choosing && !email.trim())} data-testid="member-sign-in-submit">
            {t(choosing ? 'portal.m.signIn.choose' : 'member.signIn.submit')}
          </Button>
          {choosing ? null : (
            <div className="flex flex-wrap justify-between gap-2">
              <Button variant="ghost" size="sm" disabled={!email.trim()} onClick={() => void sendLink('sign-in')} data-testid="member-magic-link">
                {t('member.signIn.link')}
              </Button>
              <Button variant="ghost" size="sm" disabled={!email.trim()} onClick={() => void sendLink('reset')} data-testid="member-forgot">
                {t('portal.m.signIn.forgot')}
              </Button>
            </div>
          )}
        </form>
      </Card>
    </Frame>
  );
}

interface World {
  subAccounts: { id: string; name: string }[];
}

function DevMemberSignIn({ onSignedIn }: { onSignedIn: (session: MemberSession) => void }) {
  const { t } = useApp();
  const id = useId();
  const [subs, setSubs] = useState<string[]>([]);
  const [sub, setSub] = useState('');
  const [contact, setContact] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    void fetch('/__dev/sign-in/world')
      .then((r) => r.json() as Promise<World>)
      .then((w) => {
        setSubs(w.subAccounts.map((s) => s.name));
        setSub((current) => current || (w.subAccounts[0]?.name ?? ''));
      })
      .catch((error: Error) => setProblem(error.message));
  }, []);
  const go = async (e: FormEvent) => {
    e.preventDefault();
    setProblem(null);
    try {
      onSignedIn(await devMemberSignIn(sub, contact.trim(), t('member.you')));
    } catch (caught) {
      setProblem((caught as Error).message);
    }
  };
  return (
    <Frame>
      <Notice title={t('member.signIn.devTitle')} />
      {problem ? <Notice tone="danger" title={problem} /> : null}
      <Card>
        <form className="flex flex-col gap-3 p-4" onSubmit={(e) => void go(e)}>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor={`${id}-sub`}>{t('member.signIn.subAccount')}</Label>
            <Select value={sub} onValueChange={setSub}>
              <SelectTrigger id={`${id}-sub`}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {subs.map((s) => (
                  <SelectItem key={s} value={s}>
                    {s}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor={`${id}-contact`}>{t('member.signIn.contactId')}</Label>
            <Input id={`${id}-contact`} value={contact} onChange={(e) => setContact(e.target.value)} data-testid="member-dev-contact" />
          </div>
          <Button type="submit" variant="primary" disabled={!sub || !contact.trim()} data-testid="member-dev-sign-in">
            {t('member.signIn.submit')}
          </Button>
        </form>
      </Card>
    </Frame>
  );
}
