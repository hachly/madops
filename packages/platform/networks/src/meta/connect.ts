// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createSignIn, escapeHtml, scriptValue, signInPage, type SignInConfirmation, type SignInPlace } from '../sign-in.ts';
import { GRAPH_VERSION, type MetaApp } from './graph.ts';
import type { MetaChannel } from './messaging.ts';
const PATH = '/meta/connect';
const LABEL: Readonly<Record<MetaChannel, string>> = { whatsapp: 'WhatsApp', facebook: 'Facebook Messenger', instagram: 'Instagram' };
const SDK_HOSTS = ['connect.facebook.net', '*.facebook.com'] as const;

export interface MetaConnectOptions {
  app: MetaApp;
  configs: { whatsapp: string | null; pages: string | null };
  key: Buffer;
  hookBase: string;
  now: () => number;
  confirmation: SignInConfirmation | null;
}

export interface MetaChannelSignIn {
  authorize(place: SignInPlace, origin: string | null): string | null;
  checkState(state: string, place: SignInPlace): boolean;
  required: true;
}

export interface MetaConnect {
  signIn(channel: MetaChannel): MetaChannelSignIn;
  redirectUri(channel: 'facebook' | 'instagram'): string;
  page(request: Request): Promise<Response>;
}

const CHANNELS = new Set<string>(['whatsapp', 'facebook', 'instagram']);

export function metaConnect(options: MetaConnectOptions): MetaConnect {
  const base = options.hookBase.replace(/\/+$/, '');
  const signIn = createSignIn({ key: options.key, hookBase: base, now: options.now, purpose: 'meta', path: PATH, resultKey: 'channel', confirmation: options.confirmation });
  const configOf = (channel: MetaChannel): string | null => (channel === 'whatsapp' ? options.configs.whatsapp : options.configs.pages);

  return {
    signIn: (channel) => ({
      authorize(place, origin) {
        if (configOf(channel) === null) return null;
        return `${base}${PATH}/${channel}?state=${encodeURIComponent(signIn.state(place, channel, origin))}`;
      },
      checkState: (state, place) => signIn.check(state, place, channel),
      required: true,
    }),

    redirectUri: (channel) => signIn.redirectUri(channel),

    async page(request) {
      const url = new URL(request.url);
      const channel = /\/meta\/connect\/([a-z]{1,20})$/.exec(url.pathname)?.[1] ?? '';
      const state = url.searchParams.get('state') ?? '';
      if ((channel === 'facebook' || channel === 'instagram') && (url.searchParams.has('code') || url.searchParams.has('error') || url.searchParams.has('confirm'))) return signIn.callback(request);
      const read = signIn.read(state);
      const type = 'meta-sign-in';
      if (!CHANNELS.has(channel) || read === null || read.network !== channel) {
        return signInPage({ status: 400, heading: 'Start a new connection', message: 'This sign-in link is not valid or has expired. Return to Channels in your workspace and choose Connect again.', origin: null, result: null, type });
      }
      const which = channel as MetaChannel;
      const config = configOf(which);
      if (config === null) return signInPage({ status: 404, message: `${LABEL[which]} cannot be connected on this server yet.`, origin: null, result: null, type });
      if (which !== 'whatsapp') {
        const query = new URLSearchParams({ client_id: options.app.appId, config_id: config, redirect_uri: signIn.redirectUri(which), response_type: 'code', override_default_response_type: 'true', state });
        return new Response(null, { status: 302, headers: { location: `https://www.facebook.com/${options.app.version ?? GRAPH_VERSION}/dialog/oauth?${query.toString()}`, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' } });
      }
      const recipient = options.confirmation === null ? null : await options.confirmation({ origin: read.origin, subAccountId: read.subAccountId, userId: read.user });
      const login: Record<string, unknown> = { config_id: config, response_type: 'code', override_default_response_type: true };
      if (which === 'whatsapp') login['extras'] = { setup: {}, version: 'v5' };
      const script = [
        `var CH=${scriptValue(which)},ST=${scriptValue(state)},session={},go=document.getElementById('go'),said=document.getElementById('status');`,
        `window.fbAsyncInit=function(){FB.init({appId:${scriptValue(options.app.appId)},autoLogAppEvents:false,xfbml:false,cookie:false,version:${scriptValue(options.app.version ?? GRAPH_VERSION)}});go.disabled=false;said.dataset.loading='false';said.textContent='';};`,
        `setTimeout(function(){if(go.disabled && said.dataset.loading==='true'){said.textContent='Facebook could not load. Close this window and try again from Channels.';}},15000);`,
        `window.addEventListener('message',function(e){if(!/^https:\\/\\/([a-z0-9-]+\\.)*facebook\\.com$/.test(e.origin))return;var d=e.data;try{if(typeof d==='string')d=JSON.parse(d);}catch(x){return;}if(!d||d.type!=='WA_EMBEDDED_SIGNUP')return;if(typeof d.event==='string'&&d.event.indexOf('FINISH')===0&&d.data){var waba=d.data.waba_id||(Array.isArray(d.data.messaging_account_ids)?d.data.messaging_account_ids[0]:null);if(waba)session.wabaId=String(waba);if(d.data.phone_number_id)session.phoneNumberId=String(d.data.phone_number_id);}});`,
        `function back(code){var out={channel:CH,code:code,state:ST};if(session.wabaId)out.wabaId=session.wabaId;if(session.phoneNumberId)out.phoneNumberId=session.phoneNumberId;done(out);}`,
        `go.addEventListener('click',function(){go.disabled=true;said.dataset.loading='false';said.textContent='Finish the approval in the window opened by Meta.';FB.login(function(r){var code=r&&r.authResponse&&r.authResponse.code;if(!code){go.disabled=false;said.textContent=${scriptValue('The sign-in was not finished. Try again, or close this window.')};done({channel:CH,state:ST,error:'cancelled'});return;}`,
        `if(CH==='whatsapp'&&!session.phoneNumberId){setTimeout(function(){back(code);},1500);}else{back(code);}},${scriptValue(login)});});`,
      ].join('\n');
      const body = `<button id="go" type="button" disabled>${escapeHtml(`Continue to ${which === 'whatsapp' ? 'WhatsApp' : 'Facebook'}`)}</button><p id="status" role="status" data-loading="true">Loading Facebook…</p><script defer crossorigin="anonymous" src="https://connect.facebook.net/en_US/sdk.js"></script>`;
      const instructions: Record<MetaChannel, string> = {
        facebook: 'Choose the Facebook Page whose messages you want to read and reply to in your workspace. Facebook will open in a separate window so you can review access.',
        instagram: 'Choose the professional Instagram account whose messages you want to read and reply to in your workspace. Facebook will open in a separate window so you can review access.',
        whatsapp: 'Choose the WhatsApp business account and phone number you want to use in your workspace. Meta will open in a separate window so you can review access.',
      };
      return signInPage({
        status: 200,
        heading: `Connect ${LABEL[which]}`,
        message: instructions[which],
        origin: read.origin,
        result: null,
        type,
        run: { body, script, hosts: SDK_HOSTS },
        ...(recipient === null ? {} : { confirm: { recipient } }),
      });
    },
  };
}
