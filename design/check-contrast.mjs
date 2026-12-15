#!/usr/bin/env node

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const MIN = { text: 4.5, large: 3, ui: 3 };
const THEMES = ['light', 'dark'];

const PAIRS = [
  ['text', 'glass/surface', 'text', 'Menu and panel text on glass over a white page'],
  ['text', 'glass/text', 'text', 'Menu and panel text on glass over the darkest thing a page shows'],
  ['text', 'glass/accent', 'text', 'Menu and panel text on glass over a primary button'],
  ['text-secondary', 'glass/surface', 'text', 'Secondary text on glass over a white page'],
  ['text-secondary', 'glass/text', 'text', 'Secondary text on glass over the darkest thing a page shows'],
  ['text-secondary', 'glass/accent', 'text', 'Secondary text on glass over a primary button'],
  ['text-muted', 'glass/surface', 'text', 'Muted text (shortcuts, hints) on glass over a white page'],
  ['text-muted', 'glass/text', 'text', 'Muted text on glass over the darkest thing a page shows'],
  ['text-muted', 'glass/accent', 'text', 'Muted text on glass over a primary button'],
  ['text', 'bg', 'text', 'Page titles and text on the page'],
  ['text', 'surface', 'text', 'Tables, cards and inputs'],
  ['text', 'sidebar', 'text', 'Product name in the main menu', 'menu'],
  ['text', 'surface-subtle', 'text', 'Usage figures and date boxes'],
  ['text', 'selected', 'text', 'Current nav item, open conversation'],
  ['text', 'hover', 'text', 'Hovered rows and nav items'],
  ['text', 'accent-soft', 'text', 'Bulk-action bar and selected rows'],
  ['text', 'bubble-in', 'text', 'Received messages'],
  ['text', 'bubble-ai', 'text', 'Messages written by AI'],

  ['text-secondary', 'bg', 'text', 'Ghost buttons and filter chips'],
  ['text-secondary', 'surface', 'text', 'Emails, owners and activity'],
  ['text-secondary', 'sidebar', 'text', 'Main menu items', 'menu'],
  ['text-secondary', 'surface-subtle', 'text', 'Sorted column header'],
  ['text-secondary', 'chip', 'text', 'Tags and tab labels'],
  ['text-secondary', 'accent-soft', 'text', 'Emails and owners in selected rows'],
  ['text-secondary', 'hover', 'text', 'Hovered nav items'],

  ['text-muted', 'bg', 'text', 'Subtitles, times and labels on the page'],
  ['text-muted', 'surface', 'text', 'Labels, meta lines and timestamps'],
  ['text-muted', 'sidebar', 'text', 'Main menu group labels', 'menu'],
  ['text-muted', 'surface-subtle', 'text', 'Column headers and usage labels'],
  ['text-muted', 'selected', 'text', 'Counts in the active segment'],
  ['text-muted', 'hover', 'text', 'Meta lines in hovered rows'],
  ['text-muted', 'accent-soft', 'text', 'Dates in selected rows'],
  ['text-muted', 'kbd', 'text', 'Keyboard hints'],
  ['text-placeholder', 'surface', 'text', 'Placeholder text in inputs'],

  ['text-accent', 'bg', 'text', 'Links'],
  ['text-accent', 'surface', 'text', 'Tab counts and the Ask AI icon'],
  ['text-accent', 'sidebar', 'text', 'Counts in the main menu', 'menu'],
  ['text-accent', 'selected', 'text', 'Count on the current item of a menu inside a page'],
  ['sidebar-selected-text', 'sidebar-selected', 'text', 'Current item in the main menu', 'menu'],
  ['text-accent', 'accent-soft', 'text', 'AI label, Clear link, timeline icons'],

  ['accent-text', 'accent', 'text', 'Primary buttons and their key hints'],
  ['bubble-out-text', 'bubble-out', 'text', 'Sent messages'],

  ['danger', 'surface', 'text', 'Needs attention icon, counts in tables'],
  ['danger', 'danger-soft', 'text', 'Count badges, most urgent item'],
  ['danger', 'accent-soft', 'text', 'Delete in the bulk-action bar'],
  ['warning', 'surface', 'text', 'Warning text'],
  ['warning', 'warning-soft', 'text', 'Warning badges'],
  ['success', 'surface', 'text', 'Success text'],
  ['success', 'success-soft', 'text', 'Success badges'],

  ['bg', 'text', 'text', 'Default logo mark'],
  ['surface', 'text', 'text', 'Account mark in the switcher'],
  ['avatar.1.text', 'avatar.1.bg', 'text', 'Avatar initials, slot 1'],
  ['avatar.2.text', 'avatar.2.bg', 'text', 'Avatar initials, slot 2'],
  ['avatar.3.text', 'avatar.3.bg', 'text', 'Avatar initials, slot 3'],
  ['avatar.4.text', 'avatar.4.bg', 'text', 'Avatar initials, slot 4'],
  ['avatar.5.text', 'avatar.5.bg', 'text', 'Avatar initials, slot 5'],
  ['avatar.6.text', 'avatar.6.bg', 'text', 'Avatar initials, slot 6'],

  ['border-control', 'surface', 'ui', 'Unchecked checkboxes'],
  ['border-control', 'bg', 'ui', 'Dashed Add filter and Add tag'],
  ['accent', 'surface', 'ui', 'Checked boxes, bars, notification dot'],
  ['accent', 'bg', 'ui', 'Unread dots'],
  ['accent', 'accent-soft', 'ui', 'Checked boxes in selected rows'],
  ['surface', 'text-muted', 'ui', 'Tick in a done task'],
  ['focus', 'bg', 'ui', 'Focus ring on the page'],
  ['focus', 'surface', 'ui', 'Focus ring in cards and tables'],
  ['focus', 'sidebar', 'ui', 'Focus ring in the main menu', 'menu'],
  ['sidebar-mark', 'sidebar', 'ui', "Bar on the current main menu item's leading edge, which marks it", 'menu'],
  ['focus', 'accent-soft', 'ui', 'Focus ring in the bulk-action bar'],

  ['chart-1', 'surface', 'ui', 'Chart series 1 on a card'],
  ['chart-1', 'bg', 'ui', 'Chart series 1 on the page'],
  ['chart-2', 'surface', 'ui', 'Chart series 2 on a card'],
  ['chart-2', 'bg', 'ui', 'Chart series 2 on the page'],
  ['chart-3', 'surface', 'ui', 'Chart series 3 on a card'],
  ['chart-3', 'bg', 'ui', 'Chart series 3 on the page'],
  ['chart-4', 'surface', 'ui', 'Chart series 4 on a card'],
  ['chart-4', 'bg', 'ui', 'Chart series 4 on the page'],
  ['chart-5', 'surface', 'ui', 'Chart series 5 on a card'],
  ['chart-5', 'bg', 'ui', 'Chart series 5 on the page'],
];

let tokens;
try {
  tokens = JSON.parse(readFileSync(fileURLToPath(new URL('./tokens.json', import.meta.url)), 'utf8'));
} catch (err) {
  console.error(`Can't read design/tokens.json: ${err.message}`);
  process.exit(2);
}

function token(path) {
  let node = tokens;
  for (const key of path.split('.')) {
    node = node?.[key];
    if (node === undefined) throw new Error(`No token at ${path}`);
  }
  if (!('$value' in node)) throw new Error(`${path} is a group, not a token`);
  return node;
}

function resolve(path, seen = []) {
  if (seen.includes(path)) throw new Error(`Alias loop: ${[...seen, path].join(' -> ')}`);
  const value = token(path).$value;
  const alias = typeof value === 'string' && value.match(/^\{([^{}]+)\}$/);
  return alias ? resolve(alias[1], [...seen, path]) : value;
}

function parseHex(hex, path) {
  const h = hex.replace(/^#/, '');
  const full = h.length <= 4 ? [...h].map((c) => c + c).join('') : h;
  if (!/^([0-9a-f]{6}|[0-9a-f]{8})$/i.test(full)) throw new Error(`${path}: bad hex ${hex}`);
  const n = (i) => parseInt(full.slice(i, i + 2), 16) / 255;
  return { r: n(0), g: n(2), b: n(4), a: full.length === 8 ? n(6) : 1 };
}

function rgba(path) {
  const v = resolve(path);
  if (typeof v === 'string') return parseHex(v, path);
  if (v?.colorSpace !== 'srgb') throw new Error(`${path}: only srgb colours are supported`);
  const [r, g, b] = v.components;
  if (v.hex) {
    const h = parseHex(v.hex, path);
    const off = [h.r - r, h.g - g, h.b - b].some((d) => Math.abs(d) > 0.5 / 255);
    if (off) throw new Error(`${path}: hex ${v.hex} does not match components [${v.components}]`);
  }
  return { r, g, b, a: v.alpha ?? 1 };
}

function over(fg, bg) {
  const mix = (f, b) => f * fg.a + b * (1 - fg.a);
  return { r: mix(fg.r, bg.r), g: mix(fg.g, bg.g), b: mix(fg.b, bg.b), a: 1 };
}

function luminance({ r, g, b }) {
  const lin = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function ratio(fg, bg) {
  const [hi, lo] = [luminance(fg), luminance(bg)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

const pad = (s, n) => String(s).padEnd(n);
let checked = 0;
const failures = [];

console.log('madOps contrast check, WCAG 2.2: text 4.5:1, large text and meaningful marks 3:1\n');

try {
  for (const theme of THEMES) {
    console.log(theme);
    for (const [fgName, bgName, kind, where, scope] of PAIRS) {
      const [top, under] = bgName.split('/');
      const bg = under ? over(rgba(`color.${theme}.${top}`), rgba(`color.${theme}.${under}`)) : rgba(`color.${theme}.${bgName}`);
      if (bg.a !== 1) throw new Error(`color.${theme}.${bgName}: a background must be opaque`);
      const fg = over(rgba(`color.${theme}.${fgName}`), bg);
      const r = ratio(fg, bg);
      const ok = r >= MIN[kind];
      const shown = (Math.floor(r * 100) / 100).toFixed(2) + ':1';
      const pair = `${fgName} on ${bgName}`;
      console.log(`  ${ok ? 'pass' : 'FAIL'}  ${shown.padStart(7)}  min ${pad(MIN[kind], 3)}  ${pad(pair, 34)} ${where}`);
      checked++;
      if (!ok) failures.push(`${theme}: ${pair} is ${shown}, needs ${MIN[kind]}:1`);
    }
    console.log('');
  }
} catch (err) {
  console.error(`Error: ${err.message}`);
  process.exit(2);
}

const used = new Set(PAIRS.flatMap(([fg, bg]) => [fg, ...bg.split('/')]).map((n) => n.split('.')[0]));
const unchecked = Object.keys(tokens.color.light).filter((n) => !n.startsWith('$') && !used.has(n));
if (unchecked.length) console.log(`Not checked, no pair uses them: ${unchecked.join(', ')}`);

if (failures.length) {
  console.log(`\n${checked} pairs checked, ${failures.length} below the minimum:`);
  for (const f of failures) console.log(`  ${f}`);
  process.exit(1);
}
console.log(`\n${checked} pairs checked, all at or above the minimum.`);
