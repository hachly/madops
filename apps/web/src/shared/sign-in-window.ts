// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Approval {
  url: string;
  state: string;
  callbackOrigin: string;
}

export type SignInOutcome =
  | { kind: 'code'; code: string; state: string; data: Readonly<Record<string, unknown>> }
  | { kind: 'refused'; reason: string | null; code: string | null }
  | { kind: 'closed' }
  | { kind: 'failed'; error: unknown };

export interface SignInWindow {
  result: Promise<SignInOutcome>;
  cancel: () => void;
}

export function openSignInWindow<A extends Approval>(options: {
  name: string;
  type: string;
  ask: () => Promise<A>;
  accept?: (data: Readonly<Record<string, unknown>>) => boolean;
  onAsked?: (approval: A) => void;
  onBlocked?: (url: string) => void;
}): SignInWindow {
  const win = window.open('', options.name, 'popup,width=620,height=760');
  let asked: A | null = null;
  let settle: (outcome: SignInOutcome) => void = () => undefined;
  const result = new Promise<SignInOutcome>((resolve) => {
    settle = resolve;
  });
  let timer = 0;
  const onMessage = (event: MessageEvent<unknown>) => {
    if (asked === null || event.origin !== asked.callbackOrigin || (win !== null && event.source !== win)) return;
    const data = event.data as ({ type?: unknown; code?: unknown; state?: unknown; error?: unknown } & Record<string, unknown>) | null;
    if (data === null || typeof data !== 'object' || data.type !== options.type || data.state !== asked.state) return;
    if (options.accept && !options.accept(data)) return;
    finish(typeof data.code === 'string' && data.code !== '' ? { kind: 'code', code: data.code, state: asked.state, data } : { kind: 'refused', reason: typeof data.error === 'string' ? data.error : null, code: typeof data['errorCode'] === 'string' ? data['errorCode'] : null });
  };
  const finish = (outcome: SignInOutcome) => {
    window.removeEventListener('message', onMessage);
    window.clearInterval(timer);
    settle(outcome);
  };
  window.addEventListener('message', onMessage);
  if (win !== null) timer = window.setInterval(() => (win.closed ? finish({ kind: 'closed' }) : undefined), 600);
  options.ask().then(
    (approval) => {
      asked = approval;
      options.onAsked?.(approval);
      if (win !== null) win.location.href = approval.url;
      else options.onBlocked?.(approval.url);
    },
    (error: unknown) => {
      win?.close();
      finish({ kind: 'failed', error });
    },
  );
  return {
    result,
    cancel: () => {
      win?.close();
      finish({ kind: 'closed' });
    },
  };
}

export function approvalOf(address: string): Approval | null {
  const url = new URL(address, window.location.href);
  const state = url.searchParams.get('state');
  if (!state) return null;
  const back = url.searchParams.get('redirect_uri');
  let callbackOrigin = url.origin;
  if (back) {
    try {
      callbackOrigin = new URL(back).origin;
    } catch {
      return null;
    }
  }
  return { url: url.href, state, callbackOrigin };
}

export function signInFromAddress(link: string | null, address: string): { code: string; state: string } | null {
  if (!link || !URL.canParse(address)) return null;
  const request = new URL(link);
  const redirect = request.searchParams.get('redirect_uri');
  const state = request.searchParams.get('state');
  if (!state || !redirect || !URL.canParse(redirect)) return null;
  const expected = new URL(redirect);
  const returned = new URL(address);
  const code = returned.searchParams.get('code');
  if (!code || returned.searchParams.get('state') !== state || returned.origin !== expected.origin || returned.pathname !== expected.pathname) return null;
  return { code, state };
}
