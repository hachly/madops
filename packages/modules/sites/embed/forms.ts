// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

if (globalThis.isSecureContext) {
  for (const form of document.querySelectorAll<HTMLFormElement>('form[data-ps-form]')) form.noValidate = true;
}

const sending = new WeakSet<HTMLFormElement>();
const attempts = new WeakMap<HTMLFormElement, { answers: string; key: string }>();

async function send(form: HTMLFormElement, action: string) {
  if (sending.has(form)) return;
  sending.add(form);
  form.setAttribute('aria-busy', 'true');
  form.querySelectorAll('[data-ps-error]').forEach((node) => node.remove());
  form.querySelectorAll('[aria-invalid="true"]').forEach((node) => node.removeAttribute('aria-invalid'));
  const fail = (message: string, path?: string) => {
    const error = document.createElement('span');
    error.setAttribute('role', 'alert');
    error.setAttribute('data-ps-error', '');
    error.textContent = message;
    const name = path?.replace(/^answers\./, '');
    const field = Array.from(form.elements).find((control) => control.getAttribute('name') === name);
    if (field instanceof HTMLElement && field.getAttribute('type') !== 'hidden') {
      field.setAttribute('aria-invalid', 'true');
      field.after(error);
      field.focus();
    } else form.append(error);
  };
  try {
    const body = new URLSearchParams();
    for (const [key, value] of new FormData(form)) if (typeof value === 'string') body.append(key, value);
    const answers = body.toString();
    const previous = attempts.get(form);
    const key = previous?.answers === answers ? previous.key : crypto.randomUUID();
    attempts.set(form, { answers, key });
    body.set('_request', key);
    const response = await fetch(action, { method: 'POST', credentials: 'omit', headers: { accept: 'application/json' }, body });
    const result = await response.json() as { redirect?: string; error?: { message?: string; fields?: { path: string; message: string }[] } };
    if (result.redirect && response.ok) {
      location.assign(result.redirect);
      return;
    }
    const first = result.error?.fields?.[0];
    fail(first?.message ?? result.error?.message ?? 'Could not send this Form. Please try again.', first?.path);
  } catch {
    fail('Could not send this Form. Check your connection and try again.');
  } finally {
    sending.delete(form);
    form.removeAttribute('aria-busy');
  }
}

document.addEventListener('submit', (event) => {
  const form = event.target;
  if (event.defaultPrevented || !(form instanceof HTMLFormElement) || !form.hasAttribute('data-ps-form')) return;
  const action = form.getAttribute('action');
  if (!action || !globalThis.isSecureContext) return;
  event.preventDefault();
  void send(form, action);
});

export {};
