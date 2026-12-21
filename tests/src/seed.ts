// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomInt } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { neutralHostFor, signInRecipient } from '@mados/brands';
import { fakeProvider } from '@mados/payments';
import { newId } from '@mados/shared';
import pg from 'pg';
import { NEUTRAL_DOMAIN } from './modules/brands.ts';

interface SeedFile {
  boot: {
    accounts: { name: string; kind: 'agency' | 'single-business'; subAccounts: string[] }[];
    brands: { name: string; account: string; default?: boolean; subAccounts: string[] }[];
    roles: string[];
    hiddenField: { role: string; field: string };
    roleRights: Record<string, { modules: string[]; actions: string[] }>;
    accountStaff: { name: string; account: string; role: string; reach: string }[];
    users: { name: string; account: string; role: string; reach: string[] }[];
    usersPerRole: string;
    contactsPerSubAccount: number;
  };
}

const BUILT_IN = ['Owner', 'Admin', 'User'] as const;

export function seedFile(root: string = workspaceRoot()): SeedFile {
  return JSON.parse(readFileSync(path.join(root, 'acceptance', 'seed.json'), 'utf8')) as SeedFile;
}

export function seededSenders(root: string = workspaceRoot()): ReadonlyMap<string, string> {
  const cast = (JSON.parse(readFileSync(path.join(root, 'acceptance', 'seed.json'), 'utf8')) as { cast?: { sendingDomains?: { subAccount: string; senders?: string[] }[] } }).cast;
  const out = new Map<string, string>();
  for (const domain of cast?.sendingDomains ?? []) {
    const sender = domain.senders?.[0];
    if (sender !== undefined && !out.has(domain.subAccount)) out.set(domain.subAccount, sender);
  }
  return out;
}

export function slug(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
}

function builtIn(role: string): 'owner' | 'admin' | 'user' {
  const found = BUILT_IN.find((name) => name.toLowerCase() === role.toLowerCase());
  if (!found) throw new Error(`the seed names Role "${role}", which is not built in`);
  return found.toLowerCase() as 'owner' | 'admin' | 'user';
}

const issuedSubjects = new Set<string>();

export function subject(): string {
  for (;;) {
    const digits = Array.from({ length: 18 }, () => randomInt(10).toString()).join('');
    const made = `3${digits}`;
    if (!issuedSubjects.has(made)) {
      issuedSubjects.add(made);
      return made;
    }
  }
}

export const SEEDED_CARD = 'fake_pm_visa_4242';

async function savedCard(): Promise<{ ref: string; card: { brand: string; last4: string; expMonth: number; expYear: number } }> {
  const unused = () => Promise.reject(new Error('saving a card charges nothing'));
  const saved = await fakeProvider({ charge: unused, refund: unused }).saveCard({ providerAccountId: 'platform', card: SEEDED_CARD });
  if (saved.status !== 'saved') throw new Error('the seeded card asks for no bank check');
  return { ref: saved.token, card: { brand: saved.brand, last4: saved.last4, expMonth: saved.expMonth, expYear: saved.expYear } };
}

export async function takeCardOff(migrator: Pick<pg.Pool, 'query'>, accountId: string): Promise<void> {
  await migrator.query('UPDATE billing.accounts SET card = NULL, card_ref = NULL WHERE account_id = $1', [accountId]);
}

export const NEUTRAL_HOST = 'app.madops.example';
export const signupHosts = (empty?: boolean): readonly string[] => empty === true ? [] : [NEUTRAL_HOST];
export function signInConfirmation(migrator: pg.Pool): ReturnType<typeof signInRecipient> {
  const recipient = signInRecipient(migrator, [NEUTRAL_HOST]);
  return async (ask) => {
    const host = ask.origin !== null && URL.canParse(ask.origin) ? new URL(ask.origin).host : '';
    const { rows } = await migrator.query<{ seeded: boolean }>(
      `SELECT EXISTS (SELECT 1 FROM identity.hosts h WHERE h.host = $1 AND h.kind = 'app' AND h.removed_at IS NULL
          AND NOT EXISTS (SELECT 1 FROM public.brand_domains d WHERE d.host = h.host)) AS seeded`,
      [host],
    );
    return rows[0]?.seeded === true ? null : recipient(ask);
  };
}
export const INSTALL_ACCOUNT = 'madOps';

export async function seedInstall(q: (text: string, values: unknown[]) => Promise<unknown>): Promise<void> {
  const account = newId();
  const brand = newId();
  await q(`INSERT INTO accounts (id, name, kind) VALUES ($1, $2, 'install')`, [account, INSTALL_ACCOUNT]);
  await q('INSERT INTO brands (account_id, id, name, is_default) VALUES ($1, $2, $3, true)', [account, brand, INSTALL_ACCOUNT]);
  await q(`INSERT INTO identity.hosts (account_id, brand_id, host, kind) VALUES ($1, $2, $3, 'app')`, [account, brand, NEUTRAL_HOST]);
  await q(
    `INSERT INTO identity.clients (account_id, brand_id, host, surface, client_id, audience) VALUES
       ($1, $2, $3, 'web', $4, $6), ($1, $2, $3, 'cli', $5, $6)`,
    [account, brand, NEUTRAL_HOST, 'mados-install-web', 'mados-install-cli', 'mados-install-staff'],
  );
}

export async function seedEmptyInstall(migratorUrl: string): Promise<void> {
  const client = new pg.Client({ connectionString: migratorUrl });
  await client.connect();
  try {
    await client.query('BEGIN');
    await seedInstall((text, values) => client.query(text, values));
    await client.query('COMMIT');
  } catch (err) {
    await client.query('ROLLBACK');
    throw err;
  } finally {
    await client.end();
  }
}

export async function seedDatabase(migratorUrl: string, seed: SeedFile = seedFile()): Promise<void> {
  const client = new pg.Client({ connectionString: migratorUrl });
  await client.connect();
  const q = (text: string, values: unknown[]) => client.query(text, values);
  try {
    await client.query('BEGIN');
    await seedInstall(q);
    const { boot } = seed;
    const accounts = new Map<string, string>();
    const brands = new Map<string, { id: string; accountId: string }>();
    const subAccounts = new Map<string, { id: string; accountId: string }>();
    const users = new Map<string, { id: string; accountId: string }>();

    for (const account of boot.accounts) {
      const id = newId();
      accounts.set(account.name, id);
      await q('INSERT INTO accounts (id, name, kind) VALUES ($1, $2, $3)', [id, account.name, account.kind]);
    }
    const saved = await savedCard();
    for (const id of accounts.values()) {
      await q('INSERT INTO billing.accounts (account_id, subscription_id, card, card_ref, created_at) VALUES ($1, $2, $3, $4, now())', [id, newId(), JSON.stringify(saved.card), saved.ref]);
    }
    const accountId = (name: string) => accounts.get(name) ?? fail(`the seed names unknown Account "${name}"`);

    const brandRows = [...boot.brands];
    for (const account of boot.accounts) {
      if (!brandRows.some((brand) => brand.account === account.name)) {
        brandRows.push({ name: account.name, account: account.name, default: true, subAccounts: account.subAccounts });
      }
    }
    for (const brand of brandRows) {
      const id = newId();
      const owner = accountId(brand.account);
      brands.set(brand.name, { id, accountId: owner });
      await q('INSERT INTO brands (account_id, id, name, is_default) VALUES ($1, $2, $3, $4)', [owner, id, brand.name, brand.default === true]);
      await q('INSERT INTO brand_settings (account_id, brand_id, neutral_host) VALUES ($1, $2, $3)', [owner, id, neutralHostFor({ neutralDomain: NEUTRAL_DOMAIN }, id, brand.name)]);
      const host = `app.${slug(brand.name)}.example`;
      await q(`INSERT INTO identity.hosts (account_id, brand_id, host, kind) VALUES ($1, $2, $3, 'app')`, [owner, id, host]);
      await q(
        `INSERT INTO identity.clients (account_id, brand_id, host, surface, client_id, audience) VALUES
           ($1, $2, $3, 'web', $4, $6), ($1, $2, $3, 'cli', $5, $6)`,
        [owner, id, host, `${slug(brand.name)}-web`, `${slug(brand.name)}-cli`, `${slug(brand.name)}-staff`],
      );
    }

    for (const account of boot.accounts) {
      const owner = accountId(account.name);
      for (const name of account.subAccounts) {
        const brand =
          brandRows.find((b) => b.account === account.name && b.subAccounts.includes(name)) ??
          brandRows.find((b) => b.account === account.name && b.default === true) ??
          fail(`Sub-account "${name}" has no Brand`);
        const id = newId();
        subAccounts.set(name, { id, accountId: owner });
        await q('INSERT INTO sub_accounts (id, account_id, brand_id, name) VALUES ($1, $2, $3, $4)', [
          id,
          owner,
          brands.get(brand.name)?.id,
          name,
        ]);
        await q(
          `INSERT INTO wallet.billing_card (sub_account_id, account_id, provider, payment_account_id, provider_token, brand, last4, exp_month, exp_year)
           VALUES ($1, $2, 'fake', NULL, $3, $4, $5, $6, $7)`,
          [id, owner, saved.ref, saved.card.brand, saved.card.last4, saved.card.expMonth, saved.card.expYear],
        );
      }
    }
    const subAccount = (name: string) => subAccounts.get(name) ?? fail(`the seed names unknown Sub-account "${name}"`);

    const addUser = async (name: string, account: string, reach: 'all' | 'chosen') => {
      const owner = accountId(account);
      const id = newId();
      users.set(name, { id, accountId: owner });
      await q('INSERT INTO users (account_id, id, email, name, reach) VALUES ($1, $2, $3, $4, $5)', [
        owner,
        id,
        `${slug(name)}@${slug(account)}.example`,
        name,
        reach,
      ]);
      await q('INSERT INTO identity.subjects (account_id, subject, user_id) VALUES ($1, $2, $3)', [owner, subject(), id]);
      return id;
    };
    const reachOne = (userId: string, sub: { id: string; accountId: string }) =>
      q('INSERT INTO user_reach (sub_account_id, account_id, user_id) VALUES ($1, $2, $3)', [sub.id, sub.accountId, userId]);

    for (const staff of boot.accountStaff) {
      const id = await addUser(staff.name, staff.account, 'all');
      await q('INSERT INTO account_user_roles (account_id, user_id, built_in) VALUES ($1, $2, $3)', [
        accountId(staff.account),
        id,
        builtIn(staff.role),
      ]);
    }
    for (const user of boot.users) {
      const id = await addUser(user.name, user.account, 'chosen');
      for (const name of user.reach) await reachOne(id, subAccount(name));
      await q('INSERT INTO account_user_roles (account_id, user_id, built_in) VALUES ($1, $2, $3)', [
        accountId(user.account),
        id,
        builtIn(user.role),
      ]);
    }
    for (const account of boot.accounts) {
      for (const name of account.subAccounts) {
        const sub = subAccount(name);
        for (const role of BUILT_IN) {
          const id = await addUser(`${name} ${role}`, account.name, 'chosen');
          await reachOne(id, sub);
          await q('INSERT INTO sub_account_user_roles (sub_account_id, account_id, user_id, built_in) VALUES ($1, $2, $3, $4)', [
            sub.id,
            sub.accountId,
            id,
            builtIn(role),
          ]);
        }
      }
    }

    const custom = boot.roles.filter((role) => !BUILT_IN.some((name) => name.toLowerCase() === role.toLowerCase()));
    const agency = boot.accounts.find((account) => account.kind === 'agency') ?? fail('the seed has no agency Account');
    for (const role of custom) {
      const hidden = boot.hiddenField.role === role ? [slug(boot.hiddenField.field)] : [];
      const granted = boot.roleRights[role] ?? fail(`the seed gives Role "${role}" no roleRights`);
      await q(
        `INSERT INTO roles (account_id, id, sub_account_id, name, rights, only_assigned, hidden_fields)
         VALUES ($1, $2, NULL, $3, $4, true, $5)`,
        [
          accountId(agency.name),
          newId(),
          role.charAt(0).toUpperCase() + role.slice(1),
          granted.modules.flatMap((module) => granted.actions.map((action) => `${module}:${action}`)),
          hidden,
        ],
      );
    }
    await client.query('COMMIT');
  } catch (err) {
    await client.query('ROLLBACK');
    throw err;
  } finally {
    await client.end();
  }
}

function fail(message: string): never {
  throw new Error(message);
}
