/// <reference lib="dom" />

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

interface Prompt {
  siteKey: string;
  action: string;
  cData: string;
}

interface WidgetOptions {
  sitekey: string;
  action: string;
  cData: string;
  'response-field': false;
  retry: 'never';
  appearance: 'always' | 'interaction-only';
  'before-interactive-callback'(): void;
  callback(token: string): void;
  'expired-callback'(): void;
  'error-callback'(): void;
  'timeout-callback'(): void;
}

interface Api {
  render(element: HTMLElement, options: WidgetOptions): string;
  remove(widget: string): void;
}

declare global {
  interface Window {
    turnstile?: Api;
  }
}

let loading: Promise<Api> | undefined;
function loadWidget(): Promise<Api> {
  if (window.turnstile) return Promise.resolve(window.turnstile);
  if (!loading) {
    loading = new Promise<Api>((resolve, reject) => {
      const script = document.createElement('script');
      const fail = () => {
        clearTimeout(timeout);
        script.remove();
        reject(new Error('The visitor check could not load.'));
      };
      const timeout = setTimeout(fail, 20000);
      script.onload = () => {
        clearTimeout(timeout);
        if (window.turnstile) resolve(window.turnstile);
        else fail();
      };
      script.onerror = fail;
      script.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';
      document.head.append(script);
    }).catch((error) => {
      loading = undefined;
      throw error;
    });
  }
  return loading;
}

export async function proveVisitor(element: HTMLElement, prompt: Prompt, signal?: AbortSignal, appearance: 'always' | 'interaction-only' = 'always', onInteractive: () => void = () => undefined): Promise<string> {
  const api = await loadWidget();
  signal?.throwIfAborted();
  let widget: string | undefined;
  let abort: (() => void) | undefined;
  try {
    return await new Promise<string>((resolve, reject) => {
      const failed = () => reject(new Error('Complete the visitor check and try again.'));
      abort = failed;
      signal?.addEventListener('abort', abort, { once: true });
      widget = api.render(element, {
        sitekey: prompt.siteKey,
        action: prompt.action,
        cData: prompt.cData,
        'response-field': false,
        retry: 'never',
        appearance,
        'before-interactive-callback': onInteractive,
        callback: resolve,
        'expired-callback': failed,
        'error-callback': failed,
        'timeout-callback': failed,
      });
    });
  } finally {
    if (abort) signal?.removeEventListener('abort', abort);
    if (widget !== undefined) api.remove(widget);
  }
}
