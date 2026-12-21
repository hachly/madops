// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { slug } from '@mados/record-core';
import { canonicalSystemEmails, routable, type SystemEmailOverrides } from '@mados/shared';
import { signClaims } from '@mados/tools';
import type { Pool } from 'pg';
import type { Colours, Image, Layout } from './shapes.ts';

export interface BrandHosts {
  neutralDomain: string;
  imageOrigin: string;
  key: Buffer;
}

export interface BrandState {
  name: string;
  isDefault: boolean;
  logo: Image | null;
  favicon: Image | null;
  colours: Colours;
  defaultLocale: string;
  helpUrl: string | null;
  termsUrl: string | null;
  privacyUrl: string | null;
  neutralHost: string;
  linkHost: string | null;
  emailDomain: string | null;
  emailFromName: string | null;
  layout: Layout;
  paymentAccountId: string | null;
  css: string;
  words: Record<string, Record<string, string>>;
  systemEmails: SystemEmailOverrides;
}

export interface BrandRow extends BrandState {
  id: string;
  version: number;
  stored: boolean;
  available: boolean;
  fullBranding: boolean;
  ownDomains: boolean;
  createdAt: Date;
}

interface DbRow {
  id: string;
  name: string;
  is_default: boolean;
  available: boolean;
  full_branding: boolean;
  own_domains: boolean;
  created_at: Date;
  logo: Image | null;
  favicon: Image | null;
  colours: Colours | null;
  default_locale: string | null;
  help_url: string | null;
  terms_url: string | null;
  privacy_url: string | null;
  neutral_host: string | null;
  link_host: string | null;
  email_domain: string | null;
  email_from_name: string | null;
  layout: Layout | null;
  payment_account_id: string | null;
  css: string | null;
  words: Record<string, Record<string, string>> | null;
  system_emails: unknown;
  version: string | null;
}

export const DEFAULT_COLOURS: Colours = { primary: '#1f6feb' };
export const DEFAULT_LAYOUT: Layout = { kind: 'side', collapsed: false };

export function neutralHostFor(hosts: Pick<BrandHosts, 'neutralDomain'>, id: string, name: string): string {
  const base = (slug(name) || 'brand').slice(0, 40).replace(/-$/, '');
  return `${base}-${id.replace(/-/g, '').slice(-8)}.${hosts.neutralDomain}`;
}

const BRAND_COLUMNS = `b.id, b.name, b.is_default, b.created_at, p.available, p.full_branding, p.own_domains, s.logo, s.favicon, s.colours, s.default_locale, s.help_url, s.terms_url, s.privacy_url, s.neutral_host,
       s.link_host, s.email_domain, s.email_from_name, s.layout, s.payment_account_id, s.css, s.words, s.system_emails, s.version::text AS version`;
const BRAND_FROM = `FROM brands b JOIN brand_plan_access p ON p.account_id = b.account_id AND p.brand_id = b.id
  LEFT JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id`;

function toRow(hosts: Pick<BrandHosts, 'neutralDomain'>, r: DbRow): BrandRow {
  return {
    id: r.id,
    name: r.name,
    isDefault: r.is_default,
    available: r.available,
    fullBranding: r.full_branding,
    ownDomains: r.own_domains,
    createdAt: r.created_at,
    logo: r.logo,
    favicon: r.favicon,
    colours: r.colours ?? DEFAULT_COLOURS,
    defaultLocale: r.default_locale ?? 'en',
    helpUrl: r.help_url,
    termsUrl: r.terms_url,
    privacyUrl: r.privacy_url,
    neutralHost: r.neutral_host ?? neutralHostFor(hosts, r.id, r.name),
    linkHost: r.link_host,
    emailDomain: r.email_domain,
    emailFromName: r.email_from_name,
    layout: r.layout ?? DEFAULT_LAYOUT,
    paymentAccountId: r.payment_account_id,
    css: r.css ?? '',
    words: r.words ?? {},
    systemEmails: canonicalSystemEmails(r.system_emails),
    version: r.version === null ? 0 : Number(r.version),
    stored: r.version !== null,
  };
}

export function emailOf(b: Pick<BrandRow, 'emailDomain' | 'emailFromName' | 'neutralHost' | 'name'>): { domain: string; fromName: string; neutral: boolean } {
  return { domain: b.emailDomain ?? b.neutralHost, fromName: b.emailFromName ?? b.name, neutral: b.emailDomain === null };
}

export interface SystemSender {
  name: string;
  address: string;
  brand?: string;
  logoUrl?: string | null;
  colour?: string;
}

const MAIL_LOGO_TYPES: ReadonlySet<string> = new Set(['image/png', 'image/jpeg']);

export async function systemSender(migrator: Pool, hosts: Pick<BrandHosts, 'neutralDomain'> & Partial<Pick<BrandHosts, 'imageOrigin' | 'key'>>, accountId: string, subAccountId: string | null, brandId?: string): Promise<SystemSender | null> {
  const { rows: found } = await migrator.query<DbRow>(
    `SELECT ${BRAND_COLUMNS} ${BRAND_FROM} AND s.deleted_at IS NULL
      WHERE b.account_id = $1
        AND b.id = coalesce($3::uuid, (SELECT brand_id FROM sub_accounts WHERE account_id = $1 AND id = $2),
                            (SELECT id FROM brands WHERE account_id = $1 ORDER BY is_default DESC, created_at, id LIMIT 1))`,
    [accountId, subAccountId, brandId ?? null],
  );
  const row = found[0];
  if (!row) return null;
  const brand = servedSettings(toRow(hosts, row));
  const email = emailOf(brand);
  if (!routable(email.domain)) return null;
  const logoUrl = brand.logo && MAIL_LOGO_TYPES.has(brand.logo.contentType) && hosts.key && hosts.imageOrigin ? imageLink({ ...hosts, key: hosts.key, imageOrigin: hosts.imageOrigin }, accountId, brand.id, 'logo') : null;
  return { name: email.fromName, address: `no-reply@${email.domain}`, brand: brand.name, logoUrl, colour: brand.colours.primary };
}

export function servedSettings(brand: BrandRow): BrandRow {
  return {
    ...brand,
    css: brand.fullBranding ? brand.css : '',
    words: brand.fullBranding ? brand.words : {},
    systemEmails: brand.fullBranding ? brand.systemEmails : {},
    emailDomain: brand.ownDomains ? brand.emailDomain : null,
    linkHost: brand.ownDomains ? brand.linkHost : null,
  };
}

export function imageLink(hosts: BrandHosts, accountId: string, brandId: string, which: 'logo' | 'favicon'): string {
  return `${hosts.imageOrigin}/brand-images/${signClaims(hosts.key, { a: accountId, b: brandId, w: which })}`;
}
