// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { slug } from './state.mjs';

const PREFERENCES_KEY = 'madops.preferences';
const VIEWPORT = { width: 1280, height: 800 };
const SCRIPTS_DOMAIN = 'scripts.harness.example';

/** @typedef {'light' | 'dark'} Theme */
/** @typedef {{ claim: string, ok: boolean, detail: string | null }} Claim */
/** @typedef {{ command: string, code: number | null, stdout: string, stderr: string, ms: number }} CommandRecord */
/** @typedef {{ name: string, url: string, files: { theme: Theme, file: string }[] }} ScreenRecord */
/** @typedef {{ label: string, sql: string, params: unknown[], rows: Record<string, unknown>[] }} RowsRecord */
/**
 * @typedef {object} ActivityLine
 * @property {string} recordKind
 * @property {string} recordId
 * @property {number | null} versionBefore
 * @property {number} versionAfter
 * @property {unknown} before
 * @property {unknown} after
 */
/**
 * @typedef {object} ActivityEntry
 * @property {string} id
 * @property {string} at
 * @property {string | null} subAccount
 * @property {string} principal
 * @property {string} principalId
 * @property {string | null} onBehalfOf
 * @property {string} action
 * @property {string} actionClass
 * @property {string | null} undoOf
 * @property {ActivityLine[]} lines
 */
/**
 * @typedef {object} Captured
 * @property {Record<string, unknown>[]} sms
 * @property {Record<string, unknown>[]} email
 * @property {Record<string, unknown>[]} charges
 * @property {Record<string, unknown>[]} refunds
 */
/**
 * @typedef {object} World
 * @property {{ id: string, name: string, kind: string }[]} accounts
 * @property {{ id: string, name: string, accountId: string, host: string }[]} brands
 * @property {{ id: string, name: string, accountId: string, brandId: string }[]} subAccounts
 * @property {{ id: string, name: string, accountId: string, reaches: string[] }[]} users
 */
/**
 * @typedef {object} Evidence
 * @property {string} run
 * @property {string} script
 * @property {string} title
 * @property {string} startedAt
 * @property {number} ms
 * @property {string} commit
 * @property {boolean} dirty
 * @property {{ api: string, fakes: string, web: string, database: string }} app
 * @property {Claim[]} claims
 * @property {CommandRecord[]} commands
 * @property {ScreenRecord[]} screens
 * @property {RowsRecord[]} rows
 * @property {ActivityEntry[]} activity
 * @property {Captured} captured
 * @property {string[]} browserErrors
 * @property {string[]} notes
 * @property {string | null} error
 */
/** @typedef {'PASS' | 'FAIL' | 'NO CLAIMS'} Verdict */

/** @param {string} arg */
const shellQuote = (arg) => (/^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replaceAll("'", `'\\''`)}'`);

const IDENTIFIER = /^[a-z_][a-z0-9_]*(\.[a-z_][a-z0-9_]*)?$/;

const plain = (/** @type {unknown} */ value) =>
  JSON.parse(JSON.stringify(value, (_key, item) => (typeof item === 'bigint' ? item.toString() : item)));

export class Verify {
  /** @type {import('./state.mjs').UpState} */
  #state;
  #root;
  #runDir;
  /** @type {Evidence} */
  #evidence;
  #started = Date.now();
  #since = '';
  /** @type {Set<string>} */
  #capturedBefore = new Set();
  /** @type {import('pg').Pool | null} */
  #pool = null;
  /** @type {import('@playwright/test').Browser | null} */
  #browser = null;
  /** @type {World} */
  world = { accounts: [], brands: [], subAccounts: [], users: [] };

  /**
   * @param {{ root: string, state: import('./state.mjs').UpState, runDir: string, run: string, script: string, title: string }} options
   */
  constructor({ root, state, runDir, run, script, title }) {
    this.#root = root;
    this.#state = state;
    this.#runDir = runDir;
    const commit = tryRun('git', ['rev-parse', '--short', 'HEAD'], root) ?? 'unknown';
    const dirty = (tryRun('git', ['status', '--porcelain'], root) ?? '') !== '';
    this.#evidence = {
      run,
      script,
      title,
      startedAt: new Date().toISOString(),
      ms: 0,
      commit,
      dirty,
      app: { api: state.api, fakes: state.fakes, web: state.web, database: state.database },
      claims: [],
      commands: [],
      screens: [],
      rows: [],
      activity: [],
      captured: { sms: [], email: [], charges: [], refunds: [] },
      browserErrors: [],
      notes: [],
      error: null,
    };
  }

  async start() {
    mkdirSync(this.#runDir, { recursive: true });
    this.world = /** @type {World} */ (await (await fetch(`${this.#state.fakes}/world`)).json());
    const { rows } = await (await this.#db()).query('SELECT clock_timestamp()::text AS now');
    this.#since = String(rows[0]?.now);
    for (const items of Object.values(await this.#capturedAll())) for (const item of items) this.#capturedBefore.add(String(item['id']));
  }

  user(/** @type {string} */ name) {
    const found = this.world.users.find((user) => user.name === name);
    if (!found) throw new Error(`No seeded User called ${name}. Seeded: ${this.world.users.map((u) => u.name).join(', ')}`);
    return found;
  }

  subAccount(/** @type {string} */ name) {
    const found = this.world.subAccounts.find((sub) => sub.name === name);
    if (!found) throw new Error(`No seeded Sub-account called ${name}`);
    return found;
  }

  /**
   * @param {{ as: string, in?: string }} who
   * @param {string[]} args
   * @returns {Promise<{ code: number | null, stdout: string, stderr: string, json: any }>}
   */
  async cli(who, args) {
    const full = ['--as', who.as, ...(who.in ? ['--in', who.in] : []), ...args];
    const started = Date.now();
    const env = { ...process.env, PORT_API: new URL(this.#state.api).port, PORT_FAKES: new URL(this.#state.fakes).port };
    const child = spawn(process.execPath, [path.join(this.#root, 'tests/src/cli/cli.ts'), ...full], { cwd: this.#root, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (/** @type {Buffer} */ chunk) => (stdout += chunk.toString()));
    child.stderr.on('data', (/** @type {Buffer} */ chunk) => (stderr += chunk.toString()));
    /** @type {number | null} */
    const code = await new Promise((resolve) => child.once('close', (exit) => resolve(exit)));
    const record = { command: `pnpm e2e:cli ${full.map(shellQuote).join(' ')}`, code, stdout: stdout.trimEnd(), stderr: stderr.trimEnd(), ms: Date.now() - started };
    this.#evidence.commands.push(record);
    /** @type {any} */
    let json = null;
    try {
      json = JSON.parse(stdout);
    } catch {
    }
    return { code, stdout: record.stdout, stderr: record.stderr, json };
  }

  /** @param {{ theme?: Theme, preferences?: Record<string, string>, as?: string }} [options] */
  async page({ theme = 'light', preferences = {}, as } = {}) {
    if (!this.#browser) {
      const { chromium } = await import('@playwright/test');
      const api = new URL(this.#state.api).port;
      const channel = process.env['PLAYWRIGHT_CHANNEL'] ?? (process.platform === 'darwin' ? 'chrome' : undefined);
      this.#browser = await chromium.launch({
        ...(channel ? { channel } : {}),
        args: [`--host-resolver-rules=MAP *.${SCRIPTS_DOMAIN} 127.0.0.1:${api}`, '--site-per-process'],
      });
    }
    const context = await this.#browser.newContext({
      baseURL: this.#state.web,
      viewport: VIEWPORT,
      colorScheme: theme,
      locale: 'en-GB',
      timezoneId: 'Europe/London',
      reducedMotion: 'reduce',
    });
    const saved = JSON.stringify({ timeZone: 'Europe/London', ...preferences, theme });
    await context.addInitScript({ content: `window.localStorage.setItem(${JSON.stringify(PREFERENCES_KEY)}, ${JSON.stringify(saved)});` });
    const page = await context.newPage();
    page.on('pageerror', (error) => this.#evidence.browserErrors.push(`${page.url()}: ${error.message}`));
    page.on('console', (message) => {
      if (message.type() === 'error' && !message.text().startsWith('Failed to load resource')) this.#evidence.browserErrors.push(`${page.url()}: ${message.text()}`);
    });
    page.on('response', (response) => {
      if (response.status() >= 400) this.#evidence.browserErrors.push(`${page.url()}: ${response.status()} for ${response.url()}`);
    });
    page.on('requestfailed', (request) => this.#evidence.browserErrors.push(`${page.url()}: ${request.failure()?.errorText ?? 'failed'} for ${request.url()}`));
    if (as !== undefined) {
      await page.goto('/sign-in');
      await page.locator(`[data-user=${JSON.stringify(as)}]`).click();
      await page.waitForURL((url) => !url.pathname.startsWith('/sign-in'));
    }
    return page;
  }

  /**
   * @param {import('@playwright/test').Page} page
   * @param {string} name
   */
  async screenshot(page, name) {
    await page.evaluate('document.fonts.ready');
    const file = `${slug(name)}.png`;
    await page.screenshot({ path: path.join(this.#runDir, file), fullPage: true, animations: 'disabled', caret: 'hide' });
    return file;
  }

  /**
   * @param {string} name
   * @param {string} urlPath
   * @param {{ as?: string, waitFor?: string, act?: (page: import('@playwright/test').Page) => Promise<void> }} [options]
   */
  async screens(name, urlPath, { as, waitFor, act } = {}) {
    /** @type {ScreenRecord} */
    const record = { name, url: `${this.#state.web}${urlPath}`, files: [] };
    for (const theme of /** @type {const} */ (['light', 'dark'])) {
      const page = await this.page({ theme, ...(as === undefined ? {} : { as }) });
      try {
        await page.goto(urlPath);
        if (waitFor) await page.locator(waitFor).first().waitFor();
        else await page.waitForLoadState('networkidle');
        if (act) await act(page);
        record.files.push({ theme, file: await this.screenshot(page, `${name}-${theme}`) });
      } finally {
        await page.context().close();
      }
    }
    this.#evidence.screens.push(record);
    return record;
  }

  /**
   * @param {string} label
   * @param {string} sql
   * @param {unknown[]} [params]
   * @returns {Promise<Record<string, any>[]>}
   */
  async rows(label, sql, params = []) {
    const { rows } = await (await this.#db()).query(sql, params);
    const copy = /** @type {Record<string, unknown>[]} */ (plain(rows));
    this.#evidence.rows.push({ label, sql, params, rows: copy });
    return copy;
  }

  /**
   * @param {string} table
   * @param {Record<string, unknown>} [where]
   */
  table(table, where = {}) {
    if (!IDENTIFIER.test(table)) throw new Error(`Not a table name: ${table}`);
    const keys = Object.keys(where);
    for (const key of keys) if (!IDENTIFIER.test(key)) throw new Error(`Not a column name: ${key}`);
    const clause = keys.length ? ` WHERE ${keys.map((key, i) => `${key} = $${i + 1}`).join(' AND ')}` : '';
    const label = `${table}${keys.length ? ` where ${keys.map((key) => `${key} = ${String(where[key])}`).join(' and ')}` : ''}`;
    return this.rows(label, `SELECT * FROM ${table}${clause}`, keys.map((key) => where[key]));
  }

  /**
   * @param {{ recordId?: string, action?: string }} [filter]
   * @returns {Promise<ActivityEntry[]>}
   */
  async activity({ recordId, action } = {}) {
    const { rows } = await (await this.#db()).query(
      `SELECT a.id, a.at, a.sub_account_id, a.principal_kind, a.principal_id, a.on_behalf_of, a.action, a.action_class, a.undo_of,
              COALESCE(json_agg(json_build_object(
                'recordKind', l.record_kind, 'recordId', l.record_id, 'versionBefore', l.version_before,
                'versionAfter', l.version_after, 'before', l.before, 'after', l.after) ORDER BY l.line)
                FILTER (WHERE l.line IS NOT NULL), '[]') AS lines
         FROM activity_log a
         LEFT JOIN activity_log_lines l ON l.account_id = a.account_id AND l.entry_id = a.id
        WHERE a.at >= $1::timestamptz
        GROUP BY a.account_id, a.id
        ORDER BY a.at, a.id`,
      [this.#since],
    );
    const nameOf = (/** @type {string} */ kind, /** @type {string} */ id) =>
      `${kind} ${(kind === 'user' && this.world.users.find((user) => user.id === id)?.name) || id}`;
    /** @type {ActivityEntry[]} */
    const entries = rows.map((row) => ({
      id: row.id,
      at: new Date(row.at).toISOString(),
      subAccount: row.sub_account_id ? (this.world.subAccounts.find((sub) => sub.id === row.sub_account_id)?.name ?? row.sub_account_id) : null,
      principal: nameOf(row.principal_kind, row.principal_id),
      principalId: row.principal_id,
      onBehalfOf: row.on_behalf_of,
      action: row.action,
      actionClass: row.action_class,
      undoOf: row.undo_of,
      lines: plain(row.lines),
    }));
    return entries.filter((entry) => (!action || entry.action === action) && (!recordId || entry.lines.some((line) => line.recordId === recordId)));
  }

  /**
   * @param {string} route
   * @param {Record<string, unknown>} [body]
   */
  async outside(route, body) {
    const response = await fetch(`${this.#state.fakes}${route}`, body === undefined ? {} : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
    const answer = await response.json().catch(() => null);
    if (!response.ok) throw new Error(`${route} answered ${response.status}: ${JSON.stringify(answer)}`);
    return answer;
  }

  async captured() {
    const all = await this.#capturedAll();
    const fresh = (/** @type {Record<string, unknown>[]} */ items) => items.filter((item) => !this.#capturedBefore.has(String(item['id'])));
    return { sms: fresh(all.sms), email: fresh(all.email), charges: fresh(all.charges), refunds: fresh(all.refunds) };
  }

  /**
   * @param {string} claim
   * @param {boolean} ok
   * @param {unknown} [detail]
   */
  check(claim, ok, detail) {
    const text = detail === undefined ? null : typeof detail === 'string' ? detail : JSON.stringify(detail);
    this.#evidence.claims.push({ claim, ok, detail: text });
    console.log(`${ok ? 'PASS' : 'FAIL'} ${claim}`);
    return ok;
  }

  note(/** @type {string} */ text) {
    this.#evidence.notes.push(text);
  }

  /**
   * @param {unknown} error
   * @returns {Promise<{ verdict: Verdict, evidence: Evidence, file: string }>}
   */
  async finish(error) {
    const evidence = this.#evidence;
    if (error) evidence.error = error instanceof Error ? (error.stack ?? error.message) : JSON.stringify(error) ?? 'unknown error';
    try {
      evidence.activity = await this.activity();
      evidence.captured = await this.captured();
    } catch (collectError) {
      evidence.error ??= `Could not collect the run's evidence: ${String(collectError)}`;
    }
    await this.#browser?.close();
    await this.#pool?.end();
    evidence.ms = Date.now() - this.#started;
    const verdict = verdictOf(evidence);
    writeFileSync(path.join(this.#runDir, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
    const file = path.join(this.#runDir, 'evidence.md');
    writeFileSync(file, renderEvidence(evidence, verdict));
    return { verdict, evidence, file };
  }

  async #db() {
    if (!this.#pool) {
      const { default: pg } = await import('pg');
      this.#pool = new pg.Pool({ connectionString: this.#state.databaseUrl, max: 2 });
    }
    return this.#pool;
  }

  /** @returns {Promise<Captured>} */
  async #capturedAll() {
    return /** @type {Captured} */ (await (await fetch(`${this.#state.fakes}/captured`)).json());
  }
}

/**
 * @param {string} command
 * @param {string[]} args
 * @param {string} cwd
 */
function tryRun(command, args, cwd) {
  try {
    return execFileSync(command, args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  } catch {
    return null;
  }
}

/**
 * @param {Evidence} evidence
 * @returns {Verdict}
 */
export function verdictOf(evidence) {
  if (evidence.error || evidence.claims.some((claim) => !claim.ok)) return 'FAIL';
  return evidence.claims.length ? 'PASS' : 'NO CLAIMS';
}

const MAX_OUTPUT_LINES = 40;
const MAX_CELL = 200;

/** @param {string} text */
function clip(text) {
  const lines = text.split('\n');
  if (lines.length <= MAX_OUTPUT_LINES) return text;
  return `${lines.slice(0, MAX_OUTPUT_LINES).join('\n')}\n… ${lines.length - MAX_OUTPUT_LINES} more lines in evidence.json`;
}

/** @param {unknown} value */
function cell(value) {
  const text = value === null || value === undefined ? '' : typeof value === 'string' ? value : JSON.stringify(value);
  const short = text.length > MAX_CELL ? `${text.slice(0, MAX_CELL - 1)}…` : text;
  return short.replaceAll('|', '\\|').replaceAll('\n', ' ');
}

/** @param {string} text */
const fence = (text, lang = '') => `\`\`\`${lang}\n${text.replaceAll('```', '`\u200b``')}\n\`\`\``;

/** @param {Record<string, unknown>[]} rows */
function table(rows) {
  if (rows.length === 0) return '_No rows._';
  const first = rows[0] ?? {};
  if (rows.length === 1) {
    return ['| Column | Value |', '|---|---|', ...Object.entries(first).map(([key, value]) => `| ${key} | ${cell(value)} |`)].join('\n');
  }
  const keys = Object.keys(first);
  return [`| ${keys.join(' | ')} |`, `|${keys.map(() => '---').join('|')}|`, ...rows.map((row) => `| ${keys.map((key) => cell(row[key])).join(' | ')} |`)].join('\n');
}

/** @param {ActivityLine} line */
function lineSummary(line) {
  const change = line.before === null ? 'created' : line.after === null ? 'deleted' : 'changed';
  return `${line.recordKind} ${line.recordId} ${change} (v${line.versionBefore ?? '–'} → v${line.versionAfter})`;
}

/**
 * @param {Evidence} evidence
 * @param {Verdict} verdict
 */
export function renderEvidence(evidence, verdict) {
  const out = [];
  out.push(`# ${verdict}: ${evidence.title}`, '');
  out.push(
    `Script \`${evidence.script}\` · run \`${evidence.run}\` · commit \`${evidence.commit}\`${evidence.dirty ? ' with uncommitted changes' : ''} · ${(evidence.ms / 1000).toFixed(1)} s`,
    `App: API ${evidence.app.api}, web ${evidence.app.web}, database \`${evidence.app.database}\` (fresh from the seed, fake providers)`,
    '',
  );

  out.push('## Claims', '');
  if (evidence.claims.length === 0) out.push('_No claims were checked, so the run proves nothing._');
  for (const claim of evidence.claims) {
    out.push(`- **${claim.ok ? 'PASS' : 'FAIL'}** ${claim.claim}${claim.detail ? `  \n  ${cell(claim.detail)}` : ''}`);
  }
  if (evidence.error) out.push('', '**The script stopped with an error:**', '', fence(clip(evidence.error)));
  out.push('');

  if (evidence.notes.length) {
    out.push('## Notes', '', ...evidence.notes.map((note) => `- ${note}`), '');
  }

  out.push('## Screenshots', '');
  if (evidence.screens.length === 0) out.push('_None taken._');
  else {
    out.push('| Screen | Light | Dark |', '|---|---|---|');
    for (const screen of evidence.screens) {
      const image = (/** @type {Theme} */ theme) => {
        const file = screen.files.find((entry) => entry.theme === theme)?.file;
        return file ? `![${screen.name} ${theme}](${file})` : '';
      };
      out.push(`| ${cell(screen.name)}<br>\`${cell(screen.url)}\` | ${image('light')} | ${image('dark')} |`);
    }
  }
  if (evidence.browserErrors.length) out.push('', '**Browser errors:**', '', ...evidence.browserErrors.map((error) => `- ${cell(error)}`));
  out.push('');

  out.push('## Database rows', '');
  if (evidence.rows.length === 0) out.push('_None read._', '');
  for (const rows of evidence.rows) out.push(`### ${rows.label} (${rows.rows.length} ${rows.rows.length === 1 ? 'row' : 'rows'})`, '', table(rows.rows), '');

  out.push(`## Activity log (${evidence.activity.length} ${evidence.activity.length === 1 ? 'entry' : 'entries'} written during the run)`, '');
  if (evidence.activity.length === 0) out.push('_None._');
  else {
    out.push('| At | Who | Sub-account | Action | Records |', '|---|---|---|---|---|');
    for (const entry of evidence.activity) {
      const action = `${entry.action} (${entry.actionClass}${entry.undoOf ? `, undoes ${entry.undoOf}` : ''})`;
      out.push(`| ${entry.at} | ${cell(entry.principal)} | ${cell(entry.subAccount ?? 'Account')} | ${cell(action)} | ${entry.lines.map((line) => cell(lineSummary(line))).join('<br>')} |`);
    }
    out.push('', '<details><summary>Each line\'s before and after</summary>', '', fence(JSON.stringify(evidence.activity.map(({ id, action, lines }) => ({ id, action, lines })), null, 2), 'json'), '', '</details>');
  }
  out.push('');

  const captured = evidence.captured;
  const total = captured.sms.length + captured.email.length + captured.charges.length + captured.refunds.length;
  out.push(`## Captured messages (${total})`, '');
  if (total === 0) out.push('_Nothing was sent: no SMS, email, charge or refund reached the fake providers during the run._');
  for (const [kind, items] of /** @type {const} */ ([['SMS', captured.sms], ['Email', captured.email], ['Charges', captured.charges], ['Refunds', captured.refunds]])) {
    if (items.length) out.push(`### ${kind}`, '', table(items), '');
  }
  out.push('');

  out.push(`## Commands (${evidence.commands.length})`, '');
  if (evidence.commands.length === 0) out.push('_None run._');
  for (const command of evidence.commands) {
    out.push(`### \`${command.command}\` → exit ${command.code ?? 'killed'} (${command.ms} ms)`, '');
    if (command.stdout) out.push(fence(clip(command.stdout)), '');
    if (command.stderr) out.push('stderr:', '', fence(clip(command.stderr)), '');
  }
  return `${out.join('\n').replace(/\n{3,}/g, '\n\n').trimEnd()}\n`;
}
