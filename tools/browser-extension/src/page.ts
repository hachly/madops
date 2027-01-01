// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Place } from './messages.ts';

export function byId<T extends HTMLElement = HTMLElement>(id: string): T {
  const found = document.getElementById(id);
  if (!found) throw new Error(`There is no #${id}.`);
  return found as T;
}

export function make<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, ...inside: (Node | string)[]): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  element.className = className;
  element.append(...inside);
  return element;
}

export function icon(name: string): SVGSVGElement {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('aria-hidden', 'true');
  svg.classList.add('icon');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.append(use);
  return svg;
}

export function initials(name: string): string {
  const words = name.trim().split(/\s+/).filter((word) => /^\p{L}/u.test(word));
  const [first, last] = [words[0], words.length > 1 ? words.at(-1) : undefined];
  return [first, last].map((word) => (word ? [...word][0] : '')).join('').toLocaleUpperCase();
}

export function toneOf(name: string): string {
  let sum = 0;
  for (let i = 0; i < name.length; i++) sum += name.charCodeAt(i);
  return String((sum % 6) + 1);
}

export function wear(place: Place): void {
  if (!place.accent) return;
  const [r, g, b] = [1, 3, 5].map((at) => {
    const channel = parseInt(place.accent?.slice(at, at + 2) ?? '0', 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  const light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  document.documentElement.style.setProperty('--primary', place.accent);
  document.documentElement.style.setProperty('--primary-text', 1.05 / (light + 0.05) >= 4.5 ? '#ffffff' : '#141414');
}

export async function shortcut(): Promise<string> {
  const all = await chrome.commands.getAll();
  return all.find((command) => command.name === '_execute_action')?.shortcut ?? '';
}

export function keysIn(shown: HTMLElement, keys: string): void {
  shown.replaceChildren(...keys.split('+').map((key) => make('kbd', '', key)));
}
