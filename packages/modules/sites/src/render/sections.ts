// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createElement as h, type ReactNode } from 'react';

export const SECTION_TYPES = ['header', 'hero', 'features', 'feature-row', 'testimonials', 'stats', 'logos', 'steps', 'faq', 'pricing', 'guarantee', 'cta', 'footer'] as const;
export type SectionType = (typeof SECTION_TYPES)[number];
export const isSection = (type: string): type is SectionType => (SECTION_TYPES as readonly string[]).includes(type);

export const TONES = ['light', 'tint', 'dark', 'brand'] as const;

export const ICONS: Readonly<Record<string, string>> = {
  check: 'M20 6 9 17l-5-5',
  star: 'm12 3 2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1L3.2 9.5l6.1-.9z',
  bolt: 'M13 2 4 14h7l-1 8 9-12h-7z',
  shield: 'M12 3 4 6v6c0 5 3.4 8.3 8 9 4.6-.7 8-4 8-9V6z',
  clock: 'M12 7v5l3 2M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0z',
  heart: 'M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z',
  chat: 'M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12z',
  calendar: 'M7 3v3M17 3v3M4 8h16M5 5h14a1 1 0 0 1 1 1v13a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z',
  phone: 'M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a1 1 0 0 1-1 1A16 16 0 0 1 4 5a1 1 0 0 1 1-1z',
  pin: 'M12 21s7-6.2 7-12a7 7 0 0 0-14 0c0 5.8 7 12 7 12zm0-9.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z',
  gift: 'M4 11h16v9H4zM3 7h18v4H3zM12 7v13M12 7S10 3 7.5 4 9 7 12 7zm0 0s2-4 4.5-3S15 7 12 7z',
  chart: 'M4 20V10M10 20V4M16 20v-7M22 20H2',
  users: 'M16 20v-1a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v1M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM22 20v-1a4 4 0 0 0-3-3.9M16 3.1a4 4 0 0 1 0 7.8',
  sparkle: 'M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6',
  lock: 'M6 11h12v10H6zM8 11V8a4 4 0 0 1 8 0v3',
  smile: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM8.5 14a4 4 0 0 0 7 0M9 9.5h.01M15 9.5h.01',
  leaf: 'M5 21c0-9 5-15 15-16-1 10-7 15-16 15M5 21l7-7',
  home: 'M3 11 12 4l9 7M5 10v10h14V10',
  money: 'M3 7h18v10H3zM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM6 10v4M18 10v4',
  rocket: 'M5 15c-1.5 1.5-2 5-2 5s3.5-.5 5-2M9 13l2 2M14 4c3 0 6 3 6 6l-6 6-6-6 6-6zM15 9h.01',
};

export interface SectionLinks {
  annotate?: boolean | undefined;
  href: (value: unknown) => string | undefined;
  image: (value: unknown) => string | undefined;
  canvas?: boolean | undefined;
  cart?: boolean | undefined;
}

const str = (value: unknown) => (typeof value === 'string' ? value.trim() : '');
const items = (value: unknown): Record<string, unknown>[] => (Array.isArray(value) ? value.filter((v): v is Record<string, unknown> => v !== null && typeof v === 'object' && !Array.isArray(v)) : []);
const toneOf = (value: unknown, fallback: (typeof TONES)[number]) => ((TONES as readonly string[]).includes(str(value)) ? str(value) : fallback);

const CART = 'M6 8h12l1 12H5zM9 8V7a3 3 0 0 1 6 0v1';

function icon(name: string, key?: string | number, d = ICONS[name] ?? ICONS['check'] ?? ''): ReactNode {
  return h('svg', { key, viewBox: '0 0 24 24', 'aria-hidden': 'true', className: 'ps-icon', fill: 'none', stroke: 'currentColor', strokeWidth: 1.8, strokeLinecap: 'round', strokeLinejoin: 'round' }, h('path', { d }));
}

function field(links: SectionLinks, name: string): Record<string, string> {
  return links.annotate ? { 'data-ps-field': name } : {};
}

export function hole(words: string, className: string, attrs: Record<string, unknown> = {}): ReactNode {
  return h('div', { ...attrs, className: `ps-hole ${className}` }, words);
}

const missing = (links: SectionLinks, value: unknown) => links.canvas === true && value === '';

function paragraphs(text: string, className: string, links: SectionLinks, name: string): ReactNode[] {
  return text
    .split(/\n\s*\n/)
    .map((part) => part.trim())
    .filter(Boolean)
    .map((part, i) => h('p', { key: i, className, ...field(links, name) }, part));
}

function button(links: SectionLinks, text: unknown, href: unknown, ghost = false, key?: string, part: 'button' | 'secondary' = 'button', name = part === 'secondary' ? 'secondaryText' : 'buttonText'): ReactNode {
  const label = str(text);
  const to = links.href(href);
  if (label === '' || to === undefined) return null;
  return h('a', { key, className: `${ghost ? 'ps-btn ps-btn-ghost' : 'ps-btn'} ps-part-${part}`, href: to, ...field(links, name) }, label);
}

function heading(level: 1 | 2 | 3, text: string, className: string, links: SectionLinks, name: string): ReactNode {
  return text === '' ? null : h(`h${level}`, { className, ...field(links, name) }, text);
}

function intro(p: Record<string, unknown>, links: SectionLinks, center = true): ReactNode {
  const eyebrow = str(p['eyebrow']);
  const title = str(p['title']);
  const lead = str(p['intro']);
  if (eyebrow === '' && title === '' && lead === '') return null;
  return h(
    'div',
    { className: center ? 'ps-intro ps-center' : 'ps-intro' },
    eyebrow ? h('span', { className: 'ps-eyebrow', ...field(links, 'eyebrow') }, eyebrow) : null,
    heading(2, title, 'ps-h2', links, 'title'),
    lead ? h('p', { className: 'ps-lead', ...field(links, 'intro') }, lead) : null,
  );
}

export function renderSection(type: SectionType, p: Record<string, unknown>, kids: ReactNode[], links: SectionLinks, attrs: { key?: number; id?: string | undefined; className?: string | undefined } = {}): ReactNode {
  const wrap = (tag: string, tone: string, inner: ReactNode[], extra = '') =>
    h(tag, { key: attrs.key, id: attrs.id, className: [`ps-blk ps-b-${type} ps-tone-${tone}`, extra, attrs.className].filter(Boolean).join(' ') }, h('div', { className: 'ps-in' }, ...inner));
  switch (type) {
    case 'header': {
      const logo = links.image(p['logo']);
      const name = str(p['name']);
      const nav = items(p['links'])
        .map((item, i) => {
          const to = links.href(item['href']);
          return to === undefined ? null : h('a', { key: i, href: to, ...field(links, `links/${i}/label`) }, str(item['label']) || to);
        })
        .filter(Boolean);
      return h(
        'header',
        { key: attrs.key, id: attrs.id, className: ['ps-blk ps-b-header', attrs.className].filter(Boolean).join(' ') },
        h(
          'div',
          { className: 'ps-in' },
          h('a', { className: 'ps-brand', href: '/' }, logo ? h('img', { ...field(links, 'logo'), src: logo, alt: name || 'Home' }) : null, logo && name === '' ? null : h('span', field(links, 'name'), name)),
          nav.length ? h('nav', { className: 'ps-nav', 'aria-label': 'Menu' }, ...nav) : null,
          button(links, p['buttonText'], p['buttonHref']),
          links.cart ? h('button', { type: 'button', className: 'ps-cart-open', 'aria-label': 'Cart' }, icon('cart', undefined, CART), h('span', { className: 'ps-cart-count', hidden: true })) : null,
          nav.length ? h('details', { className: 'ps-burger' }, h('summary', { 'aria-label': 'Menu' }, h('span', { 'aria-hidden': true }, '\u2630')), h('nav', { className: 'ps-burger-nav', 'aria-label': 'Menu' }, ...nav)) : null,
        ),
      );
    }
    case 'hero': {
      const img = links.image(p['image']);
      const empty = !kids.length && missing(links, p['image']);
      const layout = ['split', 'centered', 'cover'].includes(str(p['layout'])) ? str(p['layout']) : img || empty || kids.length ? 'split' : 'centered';
      const copy = h(
        'div',
        { className: 'ps-hero-copy' },
        str(p['eyebrow']) ? h('span', { className: 'ps-eyebrow', ...field(links, 'eyebrow') }, str(p['eyebrow'])) : null,
        heading(1, str(p['headline']), 'ps-h1', links, 'headline'),
        ...paragraphs(str(p['subheadline']), 'ps-lead', links, 'subheadline'),
        h('div', { className: 'ps-actions' }, button(links, p['buttonText'], p['buttonHref'], false, 'a'), button(links, p['secondaryText'], p['secondaryHref'], true, 'b', 'secondary')),
        str(p['note']) ? h('p', { className: 'ps-note', ...field(links, 'note') }, str(p['note'])) : null,
        layout !== 'split' && kids.length ? h('div', { className: 'ps-hero-slot' }, ...kids) : null,
      );
      if (layout === 'cover') {
        return h(
          'section',
          { key: attrs.key, id: attrs.id, className: ['ps-blk ps-b-hero ps-hero-cover ps-tone-dark', attrs.className].filter(Boolean).join(' '), style: img ? { backgroundImage: `linear-gradient(rgba(15,23,42,.62),rgba(15,23,42,.62)),url(${JSON.stringify(img)})` } : undefined },
          h('div', { className: 'ps-in' }, copy),
        );
      }
      const side = layout === 'split' ? (kids.length ? h('div', { className: 'ps-hero-slot ps-card' }, ...kids) : img ? h('img', { className: 'ps-hero-img ps-part-image', ...field(links, 'image'), src: img, alt: str(p['imageAlt']) }) : empty ? hole('Add a picture', 'ps-hero-img ps-part-image', field(links, 'image')) : null) : null;
      return wrap('section', toneOf(p['tone'], 'light'), [h('div', { className: layout === 'split' && side ? 'ps-hero-grid' : 'ps-hero-solo' }, copy, side)]);
    }
    case 'features': {
      const cols = ['2', '3', '4'].includes(str(p['columns'])) ? str(p['columns']) : '3';
      const cards = items(p['items']).map((item, i) =>
        h(
          'div',
          { key: i, className: 'ps-card ps-feature' },
          str(item['icon']) ? h('span', { className: 'ps-icon-tile' }, icon(str(item['icon']))) : null,
          heading(3, str(item['title']), 'ps-h3', links, `items/${i}/title`),
          ...paragraphs(str(item['text']), 'ps-muted', links, `items/${i}/text`),
        ),
      );
      return wrap('section', toneOf(p['tone'], 'light'), [intro(p, links), h('div', { className: `ps-grid ps-cols-${cols}` }, ...cards)]);
    }
    case 'feature-row': {
      const img = links.image(p['image']);
      const bullets = items(p['bullets']).map((item, i) => h('li', { key: i }, icon('check'), h('span', field(links, `bullets/${i}/text`), str(item['text']))));
      const copy = h(
        'div',
        { className: 'ps-row-copy' },
        str(p['eyebrow']) ? h('span', { className: 'ps-eyebrow', ...field(links, 'eyebrow') }, str(p['eyebrow'])) : null,
        heading(2, str(p['title']), 'ps-h2', links, 'title'),
        ...paragraphs(str(p['text']), 'ps-lead', links, 'text'),
        bullets.length ? h('ul', { className: 'ps-checks' }, ...bullets) : null,
        h('div', { className: 'ps-actions' }, button(links, p['buttonText'], p['buttonHref'])),
      );
      const picture = img ? h('img', { className: 'ps-row-img ps-part-image', ...field(links, 'image'), src: img, alt: str(p['imageAlt']) }) : missing(links, p['image']) ? hole('Add a picture', 'ps-row-img ps-part-image', field(links, 'image')) : null;
      return wrap('section', toneOf(p['tone'], 'light'), [h('div', { className: `ps-row${str(p['side']) === 'left' ? ' ps-row-flip' : ''}${picture ? '' : ' ps-row-solo'}` }, copy, picture)]);
    }
    case 'testimonials': {
      const cards = items(p['items']).map((item, i) => {
        const avatar = links.image(item['avatar']);
        return h(
          'figure',
          { key: i, className: 'ps-card ps-quote' },
          h('blockquote', field(links, `items/${i}/quote`), str(item['quote'])),
          h(
            'figcaption',
            null,
            avatar ? h('img', { ...field(links, `items/${i}/avatar`), src: avatar, alt: '' }) : h('span', { className: 'ps-initial', 'aria-hidden': 'true', ...(missing(links, item['avatar']) ? field(links, `items/${i}/avatar`) : {}) }, str(item['name']).charAt(0) || '·'),
            h('span', null, h('strong', field(links, `items/${i}/name`), str(item['name'])), str(item['role']) ? h('small', field(links, `items/${i}/role`), str(item['role'])) : null),
          ),
        );
      });
      return wrap('section', toneOf(p['tone'], 'tint'), [intro(p, links), h('div', { className: 'ps-grid ps-cols-3' }, ...cards)]);
    }
    case 'stats': {
      const figures = items(p['items']).map((item, i) => h('div', { key: i, className: 'ps-stat' }, h('strong', field(links, `items/${i}/value`), str(item['value'])), h('span', field(links, `items/${i}/label`), str(item['label']))));
      return wrap('section', toneOf(p['tone'], 'light'), [intro(p, links), h('div', { className: 'ps-stats' }, ...figures)]);
    }
    case 'logos': {
      const logos = items(p['items']).map((item, i) => {
        const src = links.image(item['src']);
        return h('div', { key: i, className: 'ps-logo' }, src ? h('img', { ...field(links, `items/${i}/src`), src, alt: str(item['name']) }) : missing(links, item['src']) ? hole(str(item['name']) || 'Add a logo', '', field(links, `items/${i}/src`)) : h('span', field(links, `items/${i}/name`), str(item['name'])));
      });
      return wrap('section', toneOf(p['tone'], 'light'), [str(p['title']) ? h('p', { className: 'ps-logos-title', ...field(links, 'title') }, str(p['title'])) : null, h('div', { className: 'ps-logos' }, ...logos)], 'ps-slim');
    }
    case 'steps': {
      const steps = items(p['items']).map((item, i) => h('li', { key: i, className: 'ps-step' }, h('span', { className: 'ps-step-n', 'aria-hidden': 'true' }, String(i + 1)), heading(3, str(item['title']), 'ps-h3', links, `items/${i}/title`), ...paragraphs(str(item['text']), 'ps-muted', links, `items/${i}/text`)));
      return wrap('section', toneOf(p['tone'], 'light'), [intro(p, links), h('ol', { className: 'ps-steps' }, ...steps), h('div', { className: 'ps-actions ps-center' }, button(links, p['buttonText'], p['buttonHref']))]);
    }
    case 'faq': {
      const qa = items(p['items']).map((item, i) => h('details', { key: i, className: 'ps-qa' }, h('summary', field(links, `items/${i}/question`), str(item['question'])), ...paragraphs(str(item['answer']), 'ps-muted', links, `items/${i}/answer`)));
      return wrap('section', toneOf(p['tone'], 'light'), [intro(p, links), h('div', { className: 'ps-faq-list' }, ...qa)]);
    }
    case 'pricing': {
      const several = items(p['plans']).length > 1;
      const plans = items(p['plans']).map((plan, i) => {
        const featured = str(plan['badge']) !== '';
        const features = str(plan['features'])
          .split('\n')
          .map((line) => line.replace(/^[-•*]\s*/, '').trim())
          .filter(Boolean);
        return h(
          'div',
          { key: i, className: featured ? 'ps-card ps-plan ps-plan-featured' : 'ps-card ps-plan' },
          featured ? h('span', { className: 'ps-badge', ...field(links, `plans/${i}/badge`) }, str(plan['badge'])) : null,
          heading(3, str(plan['name']), 'ps-h3', links, `plans/${i}/name`),
          h('p', { className: 'ps-price' }, h('strong', field(links, `plans/${i}/price`), str(plan['price'])), str(plan['period']) ? h('span', field(links, `plans/${i}/period`), ` ${str(plan['period'])}`) : null),
          str(plan['description']) ? h('p', { className: 'ps-muted', ...field(links, `plans/${i}/description`) }, str(plan['description'])) : null,
          features.length ? h('ul', { className: 'ps-checks' }, ...features.map((f, n) => h('li', { key: n }, icon('check'), h('span', field(links, `plans/${i}/features`), f)))) : null,
          button(links, plan['buttonText'], plan['buttonHref'], !featured && several, undefined, 'button', `plans/${i}/buttonText`),
        );
      });
      return wrap('section', toneOf(p['tone'], 'light'), [intro(p, links), h('div', { className: `ps-grid ps-cols-${Math.min(3, Math.max(1, plans.length))}` }, ...plans)]);
    }
    case 'guarantee':
      return wrap('section', toneOf(p['tone'], 'light'), [
        h(
          'div',
          { className: 'ps-card ps-guarantee' },
          h('span', { className: 'ps-seal' }, icon('shield'), str(p['badge']) ? h('span', null, str(p['badge'])) : null),
          h('div', null, heading(2, str(p['title']), 'ps-h3', links, 'title'), ...paragraphs(str(p['text']), 'ps-muted', links, 'text')),
        ),
      ]);
    case 'cta':
      return wrap('section', toneOf(p['tone'], 'brand'), [
        h(
          'div',
          { className: 'ps-cta-box ps-center' },
          heading(2, str(p['title']), 'ps-h2', links, 'title'),
          ...paragraphs(str(p['text']), 'ps-lead', links, 'text'),
          kids.length ? h('div', { className: 'ps-hero-slot' }, ...kids) : null,
          h('div', { className: 'ps-actions' }, button(links, p['buttonText'], p['buttonHref'])),
          str(p['note']) ? h('p', { className: 'ps-note', ...field(links, 'note') }, str(p['note'])) : null,
        ),
      ]);
    case 'footer': {
      const nav = items(p['links'])
        .map((item, i) => {
          const to = links.href(item['href']);
          return to === undefined ? null : h('a', { key: i, href: to, ...field(links, `links/${i}/label`) }, str(item['label']) || to);
        })
        .filter(Boolean);
      return h(
        'footer',
        { key: attrs.key, id: attrs.id, className: ['ps-blk ps-b-footer ps-tone-dark', attrs.className].filter(Boolean).join(' ') },
        h(
          'div',
          { className: 'ps-in' },
          h('div', null, h('strong', field(links, 'name'), str(p['name'])), ...paragraphs(str(p['text']), 'ps-muted', links, 'text')),
          nav.length ? h('nav', { 'aria-label': 'Footer' }, ...nav) : null,
          str(p['note']) ? h('p', { className: 'ps-note', ...field(links, 'note') }, str(p['note'])) : null,
        ),
      );
    }
  }
}

export const SECTIONS_CSS = `
.ps-blk{padding:clamp(56px,8vw,104px) 20px;font-size:1.0625rem}
.ps-blk>.ps-in{max-width:1120px;margin:0 auto}
.ps-blk.ps-slim{padding:36px 20px}
.ps-tone-light{background:var(--colour-background);color:var(--colour-text)}
.ps-tone-tint{background:color-mix(in srgb,var(--colour-primary) 7%,var(--colour-background));color:var(--colour-text)}
.ps-tone-dark{background:color-mix(in srgb,var(--colour-text) 92%,#000);color:#f8fafc}
.ps-tone-brand{background:var(--colour-primary);color:var(--colour-button-text)}
.ps-center{text-align:center;margin-left:auto;margin-right:auto}
.ps-intro{max-width:720px;margin-bottom:clamp(32px,5vw,56px)}
.ps-eyebrow{display:inline-flex;align-items:center;gap:6px;padding:5px 12px;border-radius:999px;background:color-mix(in srgb,var(--colour-primary) 12%,transparent);color:var(--colour-primary);font-size:.875rem;font-weight:600;margin-bottom:18px}
.ps-tone-dark .ps-eyebrow,.ps-tone-brand .ps-eyebrow{background:rgba(255,255,255,.14);color:inherit}
.ps-h1{font-size:clamp(2.25rem,5.2vw,3.9rem);line-height:1.06;letter-spacing:-.025em;font-weight:750;margin:0 0 20px;text-wrap:balance}
.ps-h2{font-size:clamp(1.75rem,3.4vw,2.6rem);line-height:1.12;letter-spacing:-.02em;font-weight:720;margin:0 0 14px;text-wrap:balance}
.ps-h3{font-size:1.2rem;line-height:1.3;font-weight:650;margin:0 0 8px}
.ps-lead{font-size:clamp(1.0625rem,1.5vw,1.25rem);line-height:1.6;opacity:.82;margin:0 0 12px;max-width:62ch}
.ps-center .ps-lead{margin-left:auto;margin-right:auto}
.ps-muted{opacity:.75;line-height:1.6;margin:0 0 8px}
.ps-note{font-size:.9rem;opacity:.7;margin:14px 0 0}
.ps-actions{display:flex;flex-wrap:wrap;gap:12px;margin-top:28px}
.ps-actions:empty{display:none}
.ps-center .ps-actions,.ps-actions.ps-center{justify-content:center}
.ps-btn{display:inline-flex;align-items:center;justify-content:center;min-height:52px;padding:14px 28px;border-radius:var(--radius-button);background:var(--colour-primary);color:var(--colour-button-text);font-weight:650;font-size:1.0625rem;text-decoration:none;box-shadow:0 1px 2px rgba(15,23,42,.08),0 8px 24px -12px color-mix(in srgb,var(--colour-primary) 70%,transparent);transition:transform .15s ease,box-shadow .15s ease}
.ps-btn:hover{transform:translateY(-1px)}
.ps-btn-ghost{background:transparent;color:inherit;box-shadow:inset 0 0 0 1.5px color-mix(in srgb,currentColor 35%,transparent)}
.ps-tone-brand .ps-btn:not(.ps-btn-ghost){background:var(--colour-button-text);color:var(--colour-primary)}
.ps-tone-dark .ps-btn:not(.ps-btn-ghost){box-shadow:inset 0 0 0 1.5px rgba(255,255,255,.32)}
.ps-card{background:var(--colour-background);color:var(--colour-text);border:1px solid color-mix(in srgb,var(--colour-text) 9%,transparent);border-radius:18px;padding:28px;box-shadow:0 1px 2px rgba(15,23,42,.04),0 12px 32px -20px rgba(15,23,42,.18)}
.ps-icon{width:22px;height:22px;flex:none}
.ps-icon-tile{display:inline-flex;align-items:center;justify-content:center;width:46px;height:46px;border-radius:13px;background:color-mix(in srgb,var(--colour-primary) 12%,transparent);color:var(--colour-primary);margin-bottom:18px}
.ps-grid{display:grid;gap:20px;grid-template-columns:1fr}
@media (min-width:640px){.ps-cols-2,.ps-cols-3,.ps-cols-4{grid-template-columns:repeat(2,1fr)}}
@media (min-width:960px){.ps-cols-3{grid-template-columns:repeat(3,1fr)}.ps-cols-4{grid-template-columns:repeat(4,1fr)}}
.ps-b-header{padding:14px 20px;background:var(--colour-background);border-bottom:1px solid color-mix(in srgb,var(--colour-text) 8%,transparent);position:sticky;top:0;z-index:20}
.ps-b-header>.ps-in{display:flex;align-items:center;gap:24px}
.ps-brand{display:flex;align-items:center;gap:10px;font-weight:750;font-size:1.15rem;color:inherit;text-decoration:none;margin-inline-end:auto}
.ps-brand img{height:36px;width:auto}
.ps-nav{display:none;gap:26px}.ps-nav a{color:inherit;text-decoration:none;opacity:.8;font-weight:500}.ps-nav a:hover{opacity:1}
@media (min-width:900px){.ps-nav{display:flex}}
.ps-burger{position:relative}.ps-burger>summary{list-style:none;cursor:pointer;min-width:44px;min-height:44px;display:flex;align-items:center;justify-content:center;font-size:1.4rem;border-radius:10px}.ps-burger>summary::-webkit-details-marker{display:none}
.ps-burger-nav{position:absolute;top:calc(100% + 8px);inset-inline-end:0;min-width:220px;display:flex;flex-direction:column;background:var(--colour-background);border:1px solid color-mix(in srgb,var(--colour-text) 10%,transparent);border-radius:12px;padding:6px;box-shadow:0 12px 32px rgba(0,0,0,.12)}
.ps-burger-nav a{color:inherit;text-decoration:none;padding:12px 14px;border-radius:8px;font-weight:500}.ps-burger-nav a:hover{background:color-mix(in srgb,var(--colour-text) 6%,transparent)}
@media (min-width:900px){.ps-burger{display:none}}
@media (max-width:479px){.ps-b-header>.ps-in{gap:12px}.ps-b-header .ps-btn{padding:10px 14px;font-size:.9rem}}
.ps-b-header .ps-btn{min-height:44px;padding:10px 20px;font-size:.95rem}
.ps-cart-open{position:relative;display:inline-flex;align-items:center;justify-content:center;width:44px;height:44px;padding:0;border:0;border-radius:10px;background:none;color:inherit;cursor:pointer}.ps-cart-open:hover{background:color-mix(in srgb,currentColor 7%,transparent)}
.ps-cart-count{position:absolute;top:3px;inset-inline-end:1px;min-width:18px;height:18px;padding:0 5px;border-radius:9px;background:var(--colour-primary);color:var(--colour-button-text);font-size:.72rem;line-height:18px;font-weight:700;text-align:center}.ps-cart-count[hidden]{display:none}
.ps-cart-open+.ps-burger{margin-inline-start:-16px}
.ps-hero-grid{display:grid;gap:44px;align-items:center}
@media (min-width:900px){.ps-hero-grid{grid-template-columns:1.05fr .95fr;gap:64px}}
.ps-hero-solo{max-width:820px;margin:0 auto;text-align:center}
.ps-hero-solo .ps-lead{margin-left:auto;margin-right:auto}.ps-hero-solo .ps-actions{justify-content:center}
.ps-hero-img{width:100%;aspect-ratio:4/3;object-fit:cover;border-radius:22px;box-shadow:0 40px 80px -36px rgba(15,23,42,.45)}
.ps-hero-slot{margin-top:28px}.ps-hero-grid .ps-hero-slot{margin-top:0}
.ps-hero-slot iframe{display:block;width:100%;border:0}
.ps-hero-slot.ps-card:has(>.ps-video){padding:0;border:0;overflow:hidden}
.ps-hero-cover{background-size:cover;background-position:center;min-height:min(82vh,760px);display:flex;align-items:center}
.ps-hero-cover>.ps-in{width:100%}.ps-hero-cover .ps-hero-copy{max-width:720px}
.ps-row{display:grid;gap:40px;align-items:center}
@media (min-width:900px){.ps-row{grid-template-columns:1fr 1fr;gap:72px}.ps-row-flip .ps-row-img{order:-1}.ps-row-solo{grid-template-columns:1fr}.ps-row-solo .ps-row-copy:has(.ps-checks){display:grid;grid-template-columns:1fr 1fr;column-gap:72px}.ps-row-solo .ps-row-copy>*{grid-column:1}.ps-row-solo .ps-row-copy>.ps-eyebrow{justify-self:start}.ps-row-solo .ps-row-copy>.ps-checks{grid-column:2;grid-row:1/span 9;align-content:center;margin:0}}
.ps-row-solo .ps-row-copy:not(:has(.ps-checks)){max-width:720px;margin:0 auto;text-align:center}
.ps-row-img{width:100%;aspect-ratio:5/4;object-fit:cover;border-radius:22px;box-shadow:0 30px 60px -32px rgba(15,23,42,.4)}
.ps-checks{list-style:none;padding:0;margin:20px 0 0;display:grid;gap:12px}
.ps-checks li{display:flex;gap:12px;align-items:flex-start;line-height:1.5}
.ps-checks .ps-icon{color:var(--colour-primary);margin-top:2px;width:20px;height:20px}
.ps-tone-brand .ps-checks .ps-icon,.ps-tone-dark .ps-checks .ps-icon{color:inherit}
.ps-quote{margin:0;display:flex;flex-direction:column;justify-content:space-between;gap:22px}
.ps-quote blockquote{margin:0;font-size:1.0625rem;line-height:1.65}
.ps-quote blockquote::before{content:"“";display:block;font-size:3rem;line-height:.6;color:var(--colour-primary);margin-bottom:8px}
.ps-quote figcaption{display:flex;align-items:center;gap:12px}
.ps-quote figcaption img,.ps-initial{width:44px;height:44px;border-radius:50%;object-fit:cover;flex:none}
.ps-initial{display:inline-flex;align-items:center;justify-content:center;background:color-mix(in srgb,var(--colour-primary) 14%,transparent);color:var(--colour-primary);font-weight:700}
.ps-quote figcaption span{display:flex;flex-direction:column}.ps-quote small{opacity:.65}
.ps-stats{display:grid;gap:28px;grid-template-columns:repeat(2,1fr);text-align:center}
@media (min-width:900px){.ps-stats{grid-template-columns:repeat(4,1fr)}}
.ps-stat strong{display:block;font-size:clamp(2rem,4vw,3rem);font-weight:750;letter-spacing:-.02em;color:var(--colour-primary)}
.ps-tone-brand .ps-stat strong,.ps-tone-dark .ps-stat strong{color:inherit}
.ps-stat span{opacity:.75}
.ps-logos-title{text-align:center;opacity:.65;font-size:.95rem;margin:0 0 20px}
.ps-logos{display:flex;flex-wrap:wrap;justify-content:center;align-items:center;gap:20px 44px}
.ps-logo img{height:32px;width:auto;filter:grayscale(1);opacity:.7}.ps-logo span{font-weight:700;opacity:.55;font-size:1.1rem}
.ps-steps{list-style:none;padding:0;margin:0;display:grid;gap:28px;grid-template-columns:1fr;counter-reset:s}
@media (min-width:900px){.ps-steps{grid-template-columns:repeat(3,1fr)}}
.ps-step-n{display:inline-flex;align-items:center;justify-content:center;width:44px;height:44px;border-radius:50%;background:var(--colour-primary);color:var(--colour-button-text);font-weight:700;margin-bottom:16px}
.ps-faq-list{max-width:820px;margin:0 auto}
.ps-qa{border-bottom:1px solid color-mix(in srgb,currentColor 14%,transparent);padding:20px 0}
.ps-qa summary{cursor:pointer;list-style:none;font-weight:650;font-size:1.1rem;display:flex;justify-content:space-between;gap:16px}
.ps-qa summary::-webkit-details-marker{display:none}
.ps-qa summary::after{content:"+";font-size:1.5rem;line-height:1;color:var(--colour-primary)}
.ps-qa[open] summary::after{content:"−"}.ps-qa p{margin-top:12px}
.ps-cols-1{max-width:480px;margin-left:auto;margin-right:auto}
.ps-plan{display:flex;flex-direction:column;gap:6px;position:relative}
.ps-plan .ps-btn{margin-top:auto}.ps-plan .ps-checks{margin-bottom:24px}
.ps-plan-featured{border:2px solid var(--colour-primary);box-shadow:0 30px 60px -30px color-mix(in srgb,var(--colour-primary) 60%,transparent)}
.ps-badge{position:absolute;top:-13px;inset-inline-start:24px;background:var(--colour-primary);color:var(--colour-button-text);font-size:.8rem;font-weight:700;padding:4px 12px;border-radius:999px}
.ps-price{margin:4px 0 8px}.ps-price strong{font-size:2.4rem;letter-spacing:-.02em}.ps-price span{opacity:.65}
.ps-guarantee{display:flex;flex-direction:column;gap:20px;align-items:flex-start;max-width:860px;margin:0 auto}
@media (min-width:700px){.ps-guarantee{flex-direction:row;align-items:center;gap:32px}}
.ps-seal{display:inline-flex;flex-direction:column;align-items:center;justify-content:center;gap:4px;min-width:112px;height:112px;border-radius:50%;background:color-mix(in srgb,var(--colour-primary) 12%,transparent);color:var(--colour-primary);font-weight:700;font-size:.85rem;text-align:center;padding:12px}
.ps-seal .ps-icon{width:34px;height:34px}
.ps-cta-box{max-width:760px}
.ps-b-footer{padding:56px 20px}
.ps-b-footer>.ps-in{display:grid;gap:24px}
@media (min-width:800px){.ps-b-footer>.ps-in{grid-template-columns:2fr 1fr}}
.ps-b-footer nav{display:flex;flex-wrap:wrap;gap:18px}.ps-b-footer a{color:inherit;opacity:.8;text-decoration:none}
.ps-b-footer .ps-note{grid-column:1/-1;border-top:1px solid rgba(255,255,255,.12);padding-top:20px}
@media (max-width:640px){.ps-actions .ps-btn{width:100%}.ps-card{padding:22px}}
`;
