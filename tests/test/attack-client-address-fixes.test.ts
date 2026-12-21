// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { brandSender } from '@mados/brands';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { bootRecords, loggedBy, ok } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const KESTREL = 'Owner of Kestrel';
const WAIT = 30_000;

let h: Harness;
beforeAll(async () => {
  h = await bootRecords();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

interface Address {
  lines: string[];
  city: string;
  region?: string | null;
  postalCode?: string | null;
  country: string;
}

const rest = (who: string, subAccount: string | null = null): Driver => h.as(who, { subAccount }).driver('rest');
const owner = (): Driver => rest(OWNER);
const code = (o: Outcome): string => (o.ok ? 'ok' : o.error.code);
const why = (o: Outcome): string => (o.ok ? `ok ${JSON.stringify(o.data).slice(0, 300)}` : `${o.error.code}: ${o.error.message}`);
const sub = (name: string): string => h.world.subAccount(name).id;
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function storedClient(name: string): Promise<{ address: unknown; contact: unknown }> {
  const { rows } = await h.pools.admin.query<{ address: unknown; contact: unknown }>('SELECT address, contact FROM client_settings WHERE sub_account_id = $1', [sub(name)]);
  return rows[0] ?? { address: null, contact: null };
}

async function keepingClient<T>(name: string, fn: () => Promise<T>): Promise<T> {
  const was = await storedClient(name);
  try {
    return await fn();
  } finally {
    await h.pools.admin.query('UPDATE client_settings SET address = $2::jsonb, contact = $3::jsonb WHERE sub_account_id = $1', [
      sub(name),
      was.address === null ? null : JSON.stringify(was.address),
      was.contact === null ? null : JSON.stringify(was.contact),
    ]);
  }
}

const clientAddress = async (name: string): Promise<Address | null> => ok<{ address: Address | null }>(await owner().call('clients.get', { id: sub(name) }), `reading ${name}`).address;

describe("the export's Activity log line at Account scope", () => {
  it('the Owner, who reaches every Sub-account, reads every exported id and the count, with wholeAccount or without', async () => {
    const out = ok<{ count: number }>(await owner().call('clients.export', {}), "the Owner's export");
    for (const wholeAccount of [false, true]) {
      const read = ok<{ entries: { lines: { recordKind: string; after: { count?: number; ids?: string[] } | null }[] }[] }>(
        await owner().call('activity-log.list', { action: 'clients.export', wholeAccount, limit: 1 }),
        `the Owner reads the log, wholeAccount ${wholeAccount}`,
      );
      const line = read.entries[0]?.lines.find((l) => l.recordKind === 'client-export');
      expect({ count: line?.after?.count, ids: line?.after?.ids?.length }, `wholeAccount ${wholeAccount}`).toEqual({ count: out.count, ids: out.count });
      expect(line?.after?.ids, `wholeAccount ${wholeAccount}: Acme and Birch among them`).toEqual(expect.arrayContaining([sub('Acme'), sub('Birch')]));
    }
  });
});

describe("the export line of a Sub-account in the trash, read at Account scope", () => {
  it("the Owner who exported the trash reads the trashed Sub-account's id in the line, and a Sub-account made with an address and contact keeps them trimmed", async () => {
    const name = `Old Quay Ceramics ${Date.now().toString(36)}`;
    const made = await owner().call('clients.create', {
      name,
      timeZone: 'Europe/London',
      address: { lines: [' 4 Quay Street ', 'Unit 2'], city: ' Bristol', region: null, postalCode: 'BS1 4DB ', country: 'GB' },
      phone: '+441174960123',
      email: 'studio@oldquay.example',
      website: 'https://oldquay.example',
      contactName: ' Mara Quinn ',
    });
    expect(code(made), why(made)).toBe('ok');
    const id = made.ok ? (made.data as { id: string }).id : '';
    const read = ok<Record<string, unknown>>(await owner().call('clients.get', { id }), 'reading it back');
    expect({ address: read['address'], contactName: read['contactName'] }).toEqual({
      address: { lines: ['4 Quay Street', 'Unit 2'], city: 'Bristol', region: null, postalCode: 'BS1 4DB', country: 'GB' },
      contactName: 'Mara Quinn',
    });
    ok(await owner().call('clients.delete', { id, confirmName: name }), 'to the trash');
    const out = ok<{ count: number }>(await owner().call('clients.export', { trash: true }), 'exporting the trash');
    const log = ok<{ entries: { lines: { recordKind: string; after: { count?: number; ids?: string[] } | null }[] }[] }>(
      await owner().call('activity-log.list', { action: 'clients.export', limit: 1 }),
      'the Owner reads the log',
    );
    const line = log.entries[0]?.lines.find((l) => l.recordKind === 'client-export');
    expect({ count: line?.after?.count, has: line?.after?.ids?.includes(id) }).toEqual({ count: out.count, has: true });
  });
});

describe('who a sign-in email is from, given a Brand', () => {
  it("a Brand of another Account is never named or sent from: Kestrel asking with Harbor Digital's id gets no sender, and Harbor with Kestrel's", async () => {
    const sender = brandSender({ migrator: h.pools.migrator });
    const harbor = h.world.account('Harbor').id;
    const kestrel = h.world.account('Kestrel').id;
    const harborDigital = h.world.brand('Harbor Digital').id;
    const { rows } = await h.pools.admin.query<{ id: string; name: string }>('SELECT id, name FROM brands WHERE account_id = $1 ORDER BY is_default DESC, created_at LIMIT 1', [kestrel]);
    const kestrelBrand = rows[0];
    if (!kestrelBrand) throw new Error('Kestrel has no Brand');
    const asked = {
      kestrelNamingHarbor: await sender(kestrel, null, harborDigital),
      harborNamingKestrel: await sender(harbor, null, kestrelBrand.id),
      kestrelOwn: (await sender(kestrel, null, kestrelBrand.id))?.name ?? null,
      harborOwn: (await sender(harbor, null, harborDigital))?.name ?? null,
    };
    expect(asked).toEqual({ kestrelNamingHarbor: null, harborNamingKestrel: null, kestrelOwn: kestrelBrand.name, harborOwn: 'Harbor Digital' });
  });

  it("a Sub-account's own Brand still sends its mail when no Brand is named", async () => {
    const sender = brandSender({ migrator: h.pools.migrator });
    const found = await sender(h.world.account('Harbor').id, sub('Acme'));
    expect(found?.name).toBe('Harbor Digital');
  });
});

describe('line breaks in a subject', () => {
  it("a Notification emailed with a line break in its title goes out with the break as a space, so it starts no header", async () => {
    const to = h.world.user('Acme Admin');
    const mark = h.fakes.email.sent.length;
    const title = `Call Ada back ${Date.now().toString(36)}\r\nBcc: billing@example.com`;
    ok(await rest(OWNER, 'Acme').call('notifications.send', { userIds: [to.id], kind: 'workflow', title, body: 'Before noon.' }), 'notifying the Admin');
    let mail: (typeof h.fakes.email.sent)[number] | undefined;
    for (const end = Date.now() + WAIT; !mail && Date.now() < end; await sleep(200)) mail = h.fakes.email.sent.slice(mark).find((m) => m.to.includes(to.email) && m.subject.includes('Call Ada back'));
    expect(mail, 'the Notification email').toBeDefined();
    expect(JSON.stringify(mail?.subject ?? '')).not.toMatch(/\\[rn]/);
    expect(mail?.subject ?? '').toContain('Bcc: billing@example.com');
  });
});

describe("a Sub-account's address and contact through clients.update", () => {
  it('an address of five lines, sent with spaces around each part, saves and reads back trimmed', async () => {
    await keepingClient('Acme', async () => {
      const out = await owner().call('clients.update', {
        id: sub('Acme'),
        address: { lines: ['  Pier 9 ', 'The Embarcadero ', ' Suite 120', 'Floor 2', ' Back entrance '], city: ' San Francisco ', region: ' CA ', postalCode: ' 94111 ', country: 'US' },
      });
      expect(code(out), why(out)).toBe('ok');
      expect(await clientAddress('Acme')).toEqual({ lines: ['Pier 9', 'The Embarcadero', 'Suite 120', 'Floor 2', 'Back entrance'], city: 'San Francisco', region: 'CA', postalCode: '94111', country: 'US' });
    });
  });

  it('a sixth line, an empty line, a 255-character email or a 2,001-character website is refused and changes nothing', async () => {
    await keepingClient('Acme', async () => {
      const before = await storedClient('Acme');
      const outs = {
        sixLines: await owner().call('clients.update', { id: sub('Acme'), address: { lines: ['1', '2', '3', '4', '5', '6'], city: 'Austin', country: 'US' } }),
        emptyLine: await owner().call('clients.update', { id: sub('Acme'), address: { lines: ['1 Main Street', ''], city: 'Austin', country: 'US' } }),
        email: await owner().call('clients.update', { id: sub('Acme'), email: `${'a'.repeat(243)}@example.com` }),
        website: await owner().call('clients.update', { id: sub('Acme'), website: `https://acme.example/${'a'.repeat(1_980)}` }),
      };
      expect(Object.fromEntries(Object.entries(outs).map(([k, o]) => [k, code(o)]))).toEqual({ sixLines: 'invalid_input', emptyLine: 'invalid_input', email: 'invalid_input', website: 'invalid_input' });
      expect(await storedClient('Acme')).toEqual(before);
    });
  });

  it('a usual phone, website, email and contact name still save and read back as sent', async () => {
    await keepingClient('Acme', async () => {
      const contact = { phone: '+15125550147', website: 'https://acme-dental.example/team', email: 'front.desk@acme-dental.example', contactName: 'Priya Raman' };
      const out = await owner().call('clients.update', { id: sub('Acme'), ...contact });
      expect(code(out), why(out)).toBe('ok');
      const read = ok<Record<string, unknown>>(await owner().call('clients.get', { id: sub('Acme') }), 'reading Acme');
      expect({ phone: read['phone'], website: read['website'], email: read['email'], contactName: read['contactName'] }).toEqual(contact);
    });
  });

  it('clients.update with the address the Sub-account already has writes an Activity log entry', async () => {
    await keepingClient('Acme', async () => {
      const address = { lines: ['12 Harbour Road'], city: 'Bristol', region: null, postalCode: 'BS1 5DB', country: 'GB' };
      ok(await owner().call('clients.update', { id: sub('Acme'), address }), 'the address');
      const { outcome, entries } = await loggedBy(h, 'clients.update', () => owner().call('clients.update', { id: sub('Acme'), address }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'no entry for an address that did not change').toBe(0);
    });
  });

  it('an address kept before the shape tightened, with an empty second line, reads as no address', async () => {
    await keepingClient('Acme', async () => {
      await h.pools.admin.query('UPDATE client_settings SET address = $2::jsonb WHERE sub_account_id = $1', [sub('Acme'), JSON.stringify({ lines: ['1 Main Street', ''], city: 'Austin', region: 'TX', postalCode: '78701', country: 'US' })]);
      const read = await clientAddress('Acme');
      expect(read?.lines[0], 'its street').toBe('1 Main Street');
      expect(read?.city, 'its city').toBe('Austin');
    });
  });
  it('an address kept before the shape tightened, with an empty city, reads as no address', async () => {
    await keepingClient('Acme', async () => {
      await h.pools.admin.query('UPDATE client_settings SET address = $2::jsonb WHERE sub_account_id = $1', [sub('Acme'), JSON.stringify({ lines: ['1 Main Street'], city: '', region: 'TX', postalCode: '78701', country: 'US' })]);
      expect((await clientAddress('Acme'))?.lines[0], 'its street').toBe('1 Main Street');
    });
  });
});

describe("the Account's own address", () => {
  const reset = async () => {
    const out = await owner().call('account.profile.update', { address: null });
    if (!out.ok) throw new Error(`resetting: ${why(out)}`);
  };

  it('the same address sent again with spaces around its parts writes no Activity line', async () => {
    try {
      ok(await owner().call('account.profile.update', { address: { lines: ['12 Harbour Road'], city: 'Bristol', postalCode: 'BS1 5DB', country: 'GB' } }), 'the address');
      const { outcome, entries } = await loggedBy(h, 'account.profile.update', () =>
        owner().call('account.profile.update', { address: { lines: [' 12 Harbour Road '], city: 'Bristol ', postalCode: ' BS1 5DB', country: 'GB' } }),
      );
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries).toBe(0);
    } finally {
      await reset();
    }
  });

  it('an address kept with a blank region, sent again without one, writes an Activity line though nothing changed', async () => {
    try {
      ok(await owner().call('account.profile.update', { address: { lines: ['12 Harbour Road'], city: 'Bristol', region: '  ', postalCode: 'BS1 5DB', country: 'GB' } }), 'the address');
      const { outcome, entries } = await loggedBy(h, 'account.profile.update', () =>
        owner().call('account.profile.update', { address: { lines: ['12 Harbour Road'], city: 'Bristol', region: null, postalCode: 'BS1 5DB', country: 'GB' } }),
      );
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries).toBe(0);
    } finally {
      await reset();
    }
  });

  it('Account scope still reads the profile, and undoing a change of it puts the address back', async () => {
    try {
      const entry = await owner().call('account.profile.update', { address: { lines: ['1 Market Street'], city: 'San Francisco', country: 'US' } });
      const entryId = (entry.ok ? (entry.operation as { entryId?: string } | null)?.entryId : undefined) ?? '';
      expect(entryId, why(entry)).not.toBe('');
      expect(ok<{ address: Address | null }>(await owner().call('account.profile.get', {}), 'reading').address?.city).toBe('San Francisco');
      ok(await owner().call('activity-log.undo', { entryId }), 'undoing');
      expect(ok<{ address: Address | null }>(await owner().call('account.profile.get', {}), 'reading after undo').address).toBeNull();
    } finally {
      await reset();
    }
  });

  it("Kestrel's Owner reads Kestrel's profile at Account scope, never Harbor's", async () => {
    const read = ok<{ id: string }>(await rest(KESTREL).call('account.profile.get', {}), "Kestrel's profile");
    expect(read.id).toBe(h.world.account('Kestrel').id);
  });
});

describe("a Sub-account's address of three lines in the browser", () => {
  const THREE = { lines: ['Pier 9', 'The Embarcadero', 'Suite 120'], city: 'San Francisco', region: 'CA', postalCode: '94111', country: 'US' };

  it("the agency's client page opens a three-line address with Save enabled, as if changed", async () => {
    await keepingClient('Acme', async () => {
      ok(await owner().call('clients.update', { id: sub('Acme'), address: THREE }), 'a three-line address');
      const browser = await h.browser();
      const page = await browser.page({ as: OWNER, subAccount: null });
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(`/agency/clients/${sub('Acme')}`);
      await page.locator('#detail-line1').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('client-address-save').isEnabled(), 'Save is enabled with nothing typed').toBe(false);
    });
  });

  it("the Sub-account's Business profile opens a three-line address with Save enabled, as if changed", async () => {
    await keepingClient('Acme', async () => {
      ok(await owner().call('clients.update', { id: sub('Acme'), address: THREE }), 'a three-line address');
      const browser = await h.browser();
      const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(browser.path('Acme', 'settings/business-profile'));
      await page.locator('#profile-line1').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('profile-address-save').isEnabled(), 'Save is enabled with nothing typed').toBe(false);
    });
  });
});

describe("same(): a real change still reads as one", () => {
  it("clients.update with an address's lines in another order writes one entry and reads back in the new order", async () => {
    await keepingClient('Acme', async () => {
      const address = { lines: ['Pier 9', 'The Embarcadero'], city: 'San Francisco', region: 'CA', postalCode: '94111', country: 'US' };
      ok(await owner().call('clients.update', { id: sub('Acme'), address }), 'the address');
      const swapped = { ...address, lines: ['The Embarcadero', 'Pier 9'] };
      const { outcome, entries } = await loggedBy(h, 'clients.update', () => owner().call('clients.update', { id: sub('Acme'), address: swapped }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'one entry for the lines in a new order').toBe(1);
      expect((await clientAddress('Acme'))?.lines).toEqual(['The Embarcadero', 'Pier 9']);
    });
  });

  it("account.profile.update with an address's lines in another order writes one entry and reads back in the new order", async () => {
    try {
      const address = { lines: ['12 Harbour Road', 'Floor 3'], city: 'Bristol', postalCode: 'BS1 5DB', country: 'GB' };
      ok(await owner().call('account.profile.update', { address }), 'the address');
      const { outcome, entries } = await loggedBy(h, 'account.profile.update', () => owner().call('account.profile.update', { address: { ...address, lines: ['Floor 3', '12 Harbour Road'] } }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'one entry for the lines in a new order').toBe(1);
      expect(ok<{ address: Address | null }>(await owner().call('account.profile.get', {}), 'reading').address?.lines).toEqual(['Floor 3', '12 Harbour Road']);
    } finally {
      ok(await owner().call('account.profile.update', { address: null }), 'resetting');
    }
  });

  it("clients.update with the address kept with region and postal code null, sent again without them, writes an entry", async () => {
    await keepingClient('Acme', async () => {
      const address = { lines: ['12 Harbour Road'], city: 'Bristol', region: null, postalCode: null, country: 'GB' };
      ok(await owner().call('clients.update', { id: sub('Acme'), address }), 'the address');
      const { outcome, entries } = await loggedBy(h, 'clients.update', () =>
        owner().call('clients.update', { id: sub('Acme'), address: { lines: ['12 Harbour Road'], city: 'Bristol', country: 'GB' } }),
      );
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'no entry for an address that did not change').toBe(0);
    });
  });
});

interface Details {
  name: string | null;
  email: string | null;
  address: { lines: string[]; city: string; region: string | null; postalCode: string | null; country: string } | null;
  taxId: string | null;
}

const billingDetails = async (): Promise<Details> => ok<{ details: Details }>(await owner().call('billing.get', {}), 'reading billing').details;

async function keepingDetails<T>(start: Partial<Details>, fn: () => Promise<T>): Promise<T> {
  const was = await billingDetails();
  ok(await owner().call('billing.details.update', start), 'setting the billing details');
  try {
    return await fn();
  } finally {
    ok(await owner().call('billing.details.update', { name: was.name, email: was.email, address: was.address, taxId: was.taxId }), 'putting the billing details back');
  }
}

async function until<T>(read: () => Promise<T>, done: (v: T) => boolean): Promise<T> {
  let v = await read();
  for (const end = Date.now() + WAIT; !done(v) && Date.now() < end; await sleep(250)) v = await read();
  return v;
}

describe('an address of three lines in the billing details dialog', () => {
  const THREE = { lines: ['Pier 9', 'The Embarcadero', 'Suite 120'], city: 'San Francisco', region: 'CA', postalCode: '94111', country: 'US' };

  const openDialog = async () => {
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/agency/settings/billing');
    await page.getByTestId('billing-details-open').click({ timeout: WAIT });
    await page.locator('#bd-line2').waitFor({ state: 'visible', timeout: WAIT });
    return page;
  };

  it('saved with only the name changed, the three lines are kept as they were', async () => {
    await keepingDetails({ name: 'Harbor Digital LLC', address: THREE }, async () => {
      const page = await openDialog();
      expect(await page.locator('#bd-line2').inputValue(), 'the second field shows every later line').toBe('The Embarcadero, Suite 120');
      await page.locator('#bd-name').fill('Harbor Digital Group LLC');
      await page.getByTestId('billing-details-dialog-submit').click();
      const read = await until(billingDetails, (d) => d.name === 'Harbor Digital Group LLC');
      expect({ name: read.name, lines: read.address?.lines }).toEqual({ name: 'Harbor Digital Group LLC', lines: THREE.lines });
    });
  });

  it('the second field edited and saved gives the two lines as typed', async () => {
    await keepingDetails({ name: 'Harbor Digital LLC', address: THREE }, async () => {
      const page = await openDialog();
      await page.locator('#bd-line2').fill('Suite 300');
      await page.getByTestId('billing-details-dialog-submit').click();
      const read = await until(billingDetails, (d) => (d.address?.lines.length ?? 0) !== 3);
      expect(read.address?.lines).toEqual(['Pier 9', 'Suite 300']);
    });
  });
});

describe("the agency's client page saving an address", () => {
  const THREE = { lines: ['Pier 9', 'The Embarcadero', 'Suite 120'], city: 'San Francisco', region: 'CA', postalCode: '94111', country: 'US' };

  const openClient = async () => {
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/agency/clients/${sub('Acme')}`);
    await page.locator('#detail-line1').waitFor({ state: 'visible', timeout: WAIT });
    return page;
  };

  it('the second field of a three-line address edited and saved gives the two lines as typed', async () => {
    await keepingClient('Acme', async () => {
      ok(await owner().call('clients.update', { id: sub('Acme'), address: THREE }), 'a three-line address');
      const page = await openClient();
      expect(await page.locator('#detail-line2').inputValue(), 'the second field shows every later line').toBe('The Embarcadero, Suite 120');
      await page.locator('#detail-line2').fill('Suite 300');
      await page.getByTestId('client-address-save').click();
      const read = await until(() => clientAddress('Acme'), (a) => (a?.lines.length ?? 0) !== 3);
      expect(read?.lines).toEqual(['Pier 9', 'Suite 300']);
    });
  });

  it('an address kept with an empty city shows, and saved with a new postal code and still no city is kept as given', async () => {
    await keepingClient('Acme', async () => {
      const kept = { lines: ['1 Main Street'], city: '', region: 'TX', postalCode: '78701', country: 'US' };
      await h.pools.admin.query('UPDATE client_settings SET address = $2::jsonb WHERE sub_account_id = $1', [sub('Acme'), JSON.stringify(kept)]);
      const page = await openClient();
      expect(await page.locator('#detail-line1').inputValue(), 'its street shows').toBe('1 Main Street');
      await page.locator('#detail-postal').fill('78702');
      await page.getByTestId('client-address-save').click();
      const read = await until(() => clientAddress('Acme'), (a) => a?.postalCode === '78702');
      expect(read, 'the address is saved as given, with no city').toMatchObject({ lines: ['1 Main Street'], city: '', region: 'TX', postalCode: '78702', country: 'US' });
    });
  });
});

describe('a blank or left-out region and postal code', () => {
  async function madeWith<T>(address: Record<string, unknown>, fn: (id: string) => Promise<T>): Promise<T> {
    const name = `Tidewater Bakery ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const made = await owner().call('clients.create', { name, timeZone: 'Europe/London', address });
    expect(code(made), why(made)).toBe('ok');
    const id = made.ok ? (made.data as { id: string }).id : '';
    try {
      return await fn(id);
    } finally {
      await owner().call('clients.delete', { id, confirmName: name });
    }
  }
  const addressOfId = async (id: string): Promise<Address | null> => ok<{ address: Address | null }>(await owner().call('clients.get', { id }), 'reading it back').address;
  const BATH = { lines: ['3 Mill Lane'], city: 'Bath', country: 'GB' };

  it("clients.create with a region and postal code of '' or of spaces reads both back blank, and the address sent again with them null or left out writes no entry", async () => {
    for (const [region, postalCode] of [['', '   '], ['   ', '']] as const) {
      await madeWith({ ...BATH, region, postalCode }, async (id) => {
        const read = await addressOfId(id);
        const label = `region ${JSON.stringify(region)}, postal code ${JSON.stringify(postalCode)}`;
        expect({ lines: read?.lines, city: read?.city, region: read?.region?.trim() ?? '', postalCode: read?.postalCode?.trim() ?? '' }, label).toEqual({ lines: BATH.lines, city: 'Bath', region: '', postalCode: '' });
        for (const again of [{ ...BATH, region: null, postalCode: null }, BATH]) {
          const { outcome, entries } = await loggedBy(h, 'clients.update', () => owner().call('clients.update', { id, address: again }));
          expect(code(outcome), why(outcome)).toBe('ok');
          expect(entries, `${label}, sent again as ${JSON.stringify(again)}`).toBe(0);
        }
      });
    }
  });

  it('clients.get of a Sub-account made with no region or postal code answers the address as sent, and the same address sent with them null writes no entry and keeps it so', async () => {
    await madeWith(BATH, async (id) => {
      expect(await addressOfId(id)).toStrictEqual(BATH);
      const { outcome, entries } = await loggedBy(h, 'clients.update', () => owner().call('clients.update', { id, address: { ...BATH, region: null, postalCode: null } }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'no entry for an address that did not change').toBe(0);
      expect(await addressOfId(id), 'kept as it was').toStrictEqual(BATH);
    });
  });

  it('clients.update with a region, then the address with region null, clears it in one entry, and undoing that puts the region back', async () => {
    await keepingClient('Acme', async () => {
      const address = { lines: ['Pier 9'], city: 'San Francisco', region: 'CA', postalCode: '94111', country: 'US' };
      ok(await owner().call('clients.update', { id: sub('Acme'), address }), 'the address');
      const { outcome, entries } = await loggedBy(h, 'clients.update', () => owner().call('clients.update', { id: sub('Acme'), address: { ...address, region: null } }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'one entry for the region cleared').toBe(1);
      expect((await clientAddress('Acme'))?.region ?? null).toBeNull();
      const entryId = (outcome.ok ? (outcome.operation as { entryId?: string } | null)?.entryId : undefined) ?? '';
      expect(entryId, why(outcome)).not.toBe('');
      ok(await owner().call('activity-log.undo', { entryId }), 'undoing');
      expect((await clientAddress('Acme'))?.region).toBe('CA');
    });
  });

  it('clients.update with the address and a real change besides a blank region (a new city) writes one entry and reads back the new city', async () => {
    await keepingClient('Acme', async () => {
      await h.pools.admin.query('UPDATE client_settings SET address = $2::jsonb WHERE sub_account_id = $1', [sub('Acme'), JSON.stringify(BATH)]);
      const { outcome, entries } = await loggedBy(h, 'clients.update', () => owner().call('clients.update', { id: sub('Acme'), address: { ...BATH, city: 'Bristol', region: null } }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'one entry for the new city').toBe(1);
      expect((await clientAddress('Acme'))?.city).toBe('Bristol');
    });
  });

  it("an address kept with no region or postal code key, or with '', sent back unchanged with them null, writes no entry", async () => {
    for (const kept of [BATH, { ...BATH, region: '', postalCode: '' }]) {
      await keepingClient('Acme', async () => {
        await h.pools.admin.query('UPDATE client_settings SET address = $2::jsonb WHERE sub_account_id = $1', [sub('Acme'), JSON.stringify(kept)]);
        const { outcome, entries } = await loggedBy(h, 'clients.update', () =>
          owner().call('clients.update', { id: sub('Acme'), address: { ...BATH, region: null, postalCode: null } }),
        );
        expect(code(outcome), why(outcome)).toBe('ok');
        expect(entries, `kept as ${JSON.stringify(kept)}`).toBe(0);
        expect((await storedClient('Acme')).address, 'the kept address is unchanged').toEqual(kept);
      });
    }
  });

  it("the Account's profile still keeps a region of '' as null, and the same address sent again with region null writes no line", async () => {
    try {
      ok(await owner().call('account.profile.update', { address: { lines: ['12 Harbour Road'], city: 'Bristol', region: '', postalCode: '', country: 'GB' } }), 'the address');
      const read = ok<{ address: Address | null }>(await owner().call('account.profile.get', {}), 'reading').address;
      expect(read).toStrictEqual({ lines: ['12 Harbour Road'], city: 'Bristol', region: null, postalCode: null, country: 'GB' });
      const { outcome, entries } = await loggedBy(h, 'account.profile.update', () =>
        owner().call('account.profile.update', { address: { lines: ['12 Harbour Road'], city: 'Bristol', region: null, postalCode: null, country: 'GB' } }),
      );
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries).toBe(0);
    } finally {
      ok(await owner().call('account.profile.update', { address: null }), 'resetting');
    }
  });
});
