// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { UserError, type ICredentialDataDecryptedObject, type IHttpRequestOptions } from 'n8n-workflow';

const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]']);

const trimmed = (value: unknown): string => (typeof value === 'string' ? value.trim() : '');

export function baseUrlOf(raw: unknown): string {
  const given = trimmed(raw);
  if (!URL.canParse(given)) {
    throw new UserError(`"${given}" is not a web address, such as https://api.chtly.com`, { description: 'Change the App Address of the madOps API credential.' });
  }
  const url = new URL(given);
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && LOOPBACK.has(url.hostname))) {
    throw new UserError(`${url.href} must start with https:// (http:// only for localhost)`, { description: 'Change the App Address of the madOps API credential, so the API key never crosses the network in clear.' });
  }
  return url.href.replace(/\/+$/, '');
}

export const apiOf = (base: string): string => (base.endsWith('/api') ? base : `${base}/api`);

export function withKey(credentials: ICredentialDataDecryptedObject, request: IHttpRequestOptions): Promise<IHttpRequestOptions> {
  const base = baseUrlOf(credentials['baseUrl']);
  const asked = request.url || trimmed((request as { uri?: unknown }).uri);
  const full = URL.canParse(asked) ? asked : `${request.baseURL ?? ''}/${asked}`;
  if (!URL.canParse(full) || !`${new URL(full).href}/`.startsWith(`${base}/`)) {
    return Promise.reject(new UserError('The madOps API key is only sent to its App Address', { description: `This request goes elsewhere. Send it to an address under ${base}, or use another credential for it.` }));
  }
  return Promise.resolve({ ...request, headers: { ...request.headers, authorization: `Bearer ${trimmed(credentials['apiKey'])}` } });
}
