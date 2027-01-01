// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { SECTIONS_CSS } from './sections.ts';

export function baseCss(tokens: Record<string, string | number>): string {
  const t = (name: string, fallback: string) => {
    const value = tokens[name];
    if (value === undefined || value === '') return fallback;
    return typeof value === 'number' ? `${value}px` : String(value).replace(/[<>{};]/g, '');
  };
  const vars = [
    ['colour-primary', t('colour.primary', '#2563eb')],
    ['colour-accent', t('colour.accent', '#6b7280')],
    ['colour-background', t('colour.background', '#ffffff')],
    ['colour-text', t('colour.text', '#1f2937')],
    ['colour-button-text', t('colour.button-text', '#ffffff')],
    ['font-body', t('font.body', 'Helvetica, Arial, sans-serif')],
    ['font-heading', t('font.heading', 'Helvetica, Arial, sans-serif')],
    ['size-body', t('size.body', '16px')],
    ['size-heading', t('size.heading', '40px')],
    ['space-section', t('space.section', '48px')],
    ['radius-button', t('radius.button', '6px')],
  ];
  return `:root{${vars.map(([k, v]) => `--${k ?? ''}:${v ?? ''}`).join(';')};--radius-box:min(var(--radius-button),14px)}
*{box-sizing:border-box}input,textarea{unicode-bidi:plaintext}body{margin:0;background:var(--colour-background);color:var(--colour-text);font-family:var(--font-body);font-size:var(--size-body);line-height:1.5}
h1,h2,h3,h4,h5,h6{font-family:var(--font-heading);line-height:1.25;margin:0 0 .5em}h1{font-size:var(--size-heading)}h2{font-size:calc(var(--size-heading)*.7)}h3{font-size:calc(var(--size-heading)*.5)}
.ps-section{padding:var(--space-section) 16px}.ps-container{max-width:1080px;margin:0 auto}.ps-columns{display:flex;flex-wrap:wrap;gap:24px}.ps-column{flex:1 1 240px}
.ps-button{display:inline-block;padding:12px 20px;border-radius:var(--radius-button);background:var(--colour-primary);color:var(--colour-button-text);font-weight:bold;text-decoration:none}
.ps-image{max-width:100%;height:auto;display:block;margin:0 auto}hr.ps-divider{border:0;border-top:1px solid var(--colour-accent);margin:24px 0}
.ps-form{width:100%;min-height:420px;border:0}.ps-calendar{width:100%;min-height:720px;border:0}.ps-video{display:block;width:100%;aspect-ratio:16/9;border:0;border-radius:var(--radius-box);background:#000}
.ps-countdown{display:flex;flex-wrap:wrap;justify-content:center;gap:10px;margin:0;font-weight:600}.ps-countdown[hidden]{display:none}.ps-count{display:flex;flex-direction:column;align-items:center;min-width:76px;padding:14px 10px;border:1px solid color-mix(in srgb,currentColor 16%,transparent);border-radius:var(--radius-box);background:color-mix(in srgb,currentColor 6%,transparent)}.ps-count b{font-size:2rem;line-height:1.1;font-variant-numeric:tabular-nums}.ps-count small{font-weight:500;opacity:.75}
.ps-hole{display:flex;align-items:center;justify-content:center;min-height:44px;padding:8px 16px;border:1.5px dashed color-mix(in srgb,currentColor 35%,transparent);border-radius:var(--radius-box);background:color-mix(in srgb,currentColor 5%,transparent);color:inherit;box-shadow:none;font-weight:600;text-align:center}.ps-menu a{margin:0 12px;color:inherit}
.ps-webinar-register{display:flex;flex-direction:column;gap:14px;max-width:520px;margin:0 auto;text-align:start}.ps-webinar-times{border:0;margin:0;padding:0;display:flex;flex-direction:column;gap:8px}.ps-webinar-times legend{font-weight:bold;margin-bottom:8px;padding:0}
.ps-webinar-slots{display:flex;flex-direction:column;gap:8px}.ps-webinar-slot{display:flex;align-items:center;gap:10px;padding:12px 14px;border:1px solid var(--colour-accent);border-radius:var(--radius-box);cursor:pointer}.ps-webinar-slot:has(input:checked){border-color:var(--colour-primary);box-shadow:0 0 0 1px var(--colour-primary)}
.ps-webinar-field{display:flex;flex-direction:column;gap:6px}.ps-webinar-field input{font:inherit;padding:10px 12px;border:1px solid var(--colour-accent);border-radius:var(--radius-box);background:var(--colour-background);color:var(--colour-text)}
.ps-webinar-register .ps-button{border:0;cursor:pointer;font:inherit;font-weight:bold}.ps-webinar-register .ps-button:disabled{opacity:.6;cursor:default}.ps-webinar-status:empty{display:none}
.ps-webinar-confirmation{display:flex;flex-direction:column;gap:12px;align-items:center;text-align:center}.ps-webinar-when{font-size:1.25em;font-weight:bold;margin:0}.ps-webinar-actions{display:flex;flex-wrap:wrap;gap:12px;align-items:center;justify-content:center;margin:0}.ps-webinar-calendar{color:inherit}.ps-webinar-note,.ps-webinar-emailed{opacity:.8;margin:0}
.ps-webinar-watch{max-width:1080px;margin:0 auto}.ps-webinar-confirmation [hidden],.ps-webinar-watch [hidden],.ps-webinar-register [hidden]{display:none}.ps-webinar-frame{width:100%;aspect-ratio:16/9;min-height:420px;border:0;border-radius:var(--radius-box);background:#000}
.ps-popup{max-width:560px;border:0;border-radius:8px;padding:24px}.ps-popup-close{text-align:end}.ps-popup-close button{border:0;background:none;font-size:24px;cursor:pointer}
.ps-languages{display:flex;gap:12px;justify-content:center;padding:16px}.ps-languages a{color:inherit}.ps-languages a[aria-current]{font-weight:bold}
.ps-only-tablet,.ps-only-phone{display:none}@media (max-width:1024px){.ps-only-desktop{display:none}.ps-only-tablet{display:inline}}@media (max-width:640px){.ps-only-tablet{display:none}.ps-only-phone{display:inline}}
body{-webkit-font-smoothing:antialiased;text-rendering:optimizeLegibility}${SECTIONS_CSS}`;
}
