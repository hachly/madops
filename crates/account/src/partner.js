// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

// The marketing site loads this script with data-signup="https://app.example.com/sign-up".
// Use data-storage="consented" only after consent to remember a click across sessions.
// A direct sign-up needs no external script or third-party cookie.
(() => {
  const script = document.currentScript;
  if (!script || navigator.globalPrivacyControl || ['1', 'yes'].includes(navigator.doNotTrack)) return;
  const onSignup = script.hasAttribute('data-signup-form');
  const target = new URL(script.dataset.signup || location.href);
  const params = new URLSearchParams(location.search);
  const storage = script.dataset.storage === 'consented' ? 'localStorage' : 'sessionStorage';
  const key = 'partner.visits.v1';
  const valid = (id) => typeof id === 'string' && /^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id);
  const slug = (code) => typeof code === 'string' && /^[a-z0-9][a-z0-9_-]{1,62}$/i.test(code);
  const now = Date.now();
  let remembered = {};
  try {
    remembered = JSON.parse(window[storage].getItem(key)) || {};
  } catch {}
  const visits = {};
  for (const kind of ['referral', 'recruit']) {
    const saved = remembered[kind];
    if (saved && valid(saved.click) && saved.until > now) visits[kind] = saved;
  }

  const signal = () => {
    if (onSignup) {
      window.dispatchEvent(new CustomEvent('partner-attribution', {
        detail: { referralClick: visits.referral?.click, recruitClick: visits.recruit?.click },
      }));
    }
  };
  function forward(anchor) {
    if (onSignup || !anchor.href) return;
    const link = new URL(anchor.href, location.href);
    if (link.origin !== target.origin || !['https:', 'http:'].includes(link.protocol)) return;
    if (target.pathname !== '/' && link.pathname !== target.pathname) return;
    if (link.searchParams.has('ref') || link.searchParams.has('recruiter')) return;
    if (visits.referral) link.searchParams.set('mp_click', visits.referral.click);
    if (visits.recruit) link.searchParams.set('mp_recruit', visits.recruit.click);
    if (link.href !== anchor.href) anchor.href = link.href;
  }
  if (!onSignup) {
    document.addEventListener('click', (e) => {
      const anchor = e.target?.closest?.('a[href]');
      if (anchor) forward(anchor);
    }, true);
  }
  const advance = () => {
    signal();
    if (!onSignup) document.querySelectorAll('a[href]').forEach(forward);
  };

  async function track(kind, click, code) {
    const previous = visits[kind];
    const response = await fetch(new URL('/partner/visit', script.src), {
      method: 'POST',
      credentials: 'omit',
      referrerPolicy: 'origin',
      keepalive: true,
      body: JSON.stringify({
        ...(click ? { click } : { code, sub: params.get('sub'), recruit: kind === 'recruit' }),
        visitor: previous?.visitor,
        source: document.referrer ? new URL(document.referrer).origin : '',
      }),
    });
    if (!response.ok || response.status === 204) return;
    const answer = await response.json();
    if (!valid(answer.click) || !valid(answer.visitor) || answer.kind !== kind) return;
    const ttl = Math.max(1, Math.min(365, Number(answer.windowDays) || 90)) * 86400000;
    visits[kind] = {
      click: answer.click, visitor: answer.visitor,
      until: previous?.click === answer.click ? previous.until : now + ttl,
    };
    try {
      window[storage].setItem(key, JSON.stringify(visits));
    } catch {}
    if (onSignup) {
      try {
        document.cookie = '__Host-madops-' + kind + '=' + answer.click + '; Path=/; Max-Age=' + Math.max(0, Math.floor((visits[kind].until - now) / 1000)) + '; Secure; SameSite=Lax';
      } catch {}
    }
    advance();
  }

  // Our redirect may have preceded an uninstrumented marketing page.
  // Use only the opaque click ID. The server checks ownership and expiry again.
  function rememberedClick(kind, param, code) {
    const direct = params.get(param);
    if (!onSignup || direct || params.has(code)) return direct;
    try {
      const prefix = '__Host-madops-' + kind + '=';
      return document.cookie.split(/;\s*/).find(value => value.startsWith(prefix))?.slice(prefix.length);
    } catch { return null; }
  }
  const inputs = [
    ['referral', rememberedClick('referral', 'mp_click', 'ref'), params.get('ref')],
    ['recruit', rememberedClick('recruit', 'mp_recruit', 'recruiter'), params.get('recruiter')],
  ];
  let arrived = false;
  for (const [kind, id, code] of inputs) {
    if (!valid(id) && !slug(code)) continue;
    arrived = true;
    void track(kind, valid(id) ? id : null, code).catch(() => {});
  }
  if (!arrived) {
    advance();
    const current = visits.referral || visits.recruit;
    if (current && !onSignup) void track(visits.referral ? 'referral' : 'recruit', current.click).catch(() => {});
  }
})();
