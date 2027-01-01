// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Mark, Seen } from '../read-page.ts';

export interface Profile {
  site: string;
  handle: { channel: string; value: string };
  link: string;
}

export interface Told {
  name: string;
  business: boolean;
  unsure?: boolean;
  jobTitle?: string;
  company?: string;
  emails?: string[];
  phones?: string[];
  website?: string;
  city?: string;
}

export interface Site {
  name: string;
  looks: Record<string, string>;
  profile(address: URL): Profile | null;
  read(seen: Seen, profile: Profile): Told | null;
}

export const first = (seen: Seen, name: string): Mark | undefined => seen.marks[name]?.[0];

export const textOf = (seen: Seen, name: string): string => first(seen, name)?.text ?? '';

export function pathOf({ pathname }: URL): string[] {
  return pathname.split('/').filter(Boolean).map((part) => {
    try {
      return decodeURIComponent(part);
    } catch {
      return part;
    }
  });
}

export const isOn = ({ hostname }: URL, ...domains: string[]): boolean => domains.some((domain) => hostname === domain || hostname.endsWith(`.${domain}`));

export const titleOf = ({ title }: Seen): string => title.replace(/^\(\d+\+?\)\s*/, '');

export function goesTo(link: string, parameter: string): string {
  if (!link) return '';
  try {
    const address = new URL(link);
    return address.searchParams.get(parameter) ?? link;
  } catch {
    return '';
  }
}

export type Node = Record<string, unknown>;

const isNode = (value: unknown): value is Node => typeof value === 'object' && value !== null && !Array.isArray(value);
const listed = (value: unknown): unknown[] => (Array.isArray(value) ? (value as unknown[]) : [value]);

export function nodesIn({ told }: Seen): Node[] {
  return told.flatMap((text) => {
    try {
      return listed(JSON.parse(text))
        .filter(isNode)
        .flatMap((node) => ('@graph' in node ? listed(node['@graph']).filter(isNode) : [node]));
    } catch {
      return [];
    }
  });
}

export const typesOf = (node: Node): string[] => listed(node['@type']).filter((type) => typeof type === 'string').map((type) => type.replace(/^.*[/:]/, ''));

export const nodeIn = (node: Node, name: string): Node | undefined => listed(node[name]).find(isNode);

export function saidIn(node: Node | undefined, name: string): string {
  const [value] = listed(node?.[name]);
  if (typeof value === 'string') return value;
  return isNode(value) && typeof value['name'] === 'string' ? value['name'] : '';
}

export function written(about: string): { emails: string[]; phones: string[] } {
  return { emails: about.match(/[^\s<>()|,;:]+@[^\s<>()|,;:]+\.[^\s<>()|,;:]+/g) ?? [], phones: about.match(/\+\d(?:[ .-]?\(?\d\)?){7,14}/g) ?? [] };
}
