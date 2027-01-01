// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { APP_ROLE } from '../src/urls.ts';
import { migratorPool } from './world.ts';

let db: pg.Pool;

beforeAll(() => {
  db = migratorPool();
});

afterAll(async () => {
  await db.end();
});

interface Fn {
  fn: string;
  name: string;
  definer: boolean;
  trigger: boolean;
  app: boolean;
  args: string;
  src: string;
}

async function functions(q: pg.Pool | pg.PoolClient = db): Promise<Fn[]> {
  const { rows } = await q.query<Fn>(
    `SELECT p.oid::regprocedure::text AS fn, p.proname AS name, p.prosecdef AS definer, p.prorettype = 'trigger'::regtype AS trigger,
            has_function_privilege($1, p.oid, 'EXECUTE') AS app, p.proargtypes::regtype[]::text AS args, p.prosrc AS src
       FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
      WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg_%' AND p.prolang <> (SELECT oid FROM pg_language WHERE lanname = 'c')
      ORDER BY 1`,
    [APP_ROLE],
  );
  return rows;
}

const calls = (src: string, name: string): boolean => new RegExp(`\\b${name}\\s*\\(`).test(src);

const RIGHT_CHECKS = ['caller_may', 'caller_is_account_owner', 'account_caller_owns_here'];

function rightCheckers(all: readonly Fn[], seeds: readonly string[] = RIGHT_CHECKS): Set<string> {
  const checking = new Set<string>(seeds);
  for (let grew = true; grew; ) {
    grew = false;
    for (const f of all) {
      if (!checking.has(f.name) && [...checking].some((name) => calls(f.src, name))) {
        checking.add(f.name);
        grew = true;
      }
    }
  }
  return checking;
}

function callerKinds(src: string): string[] {
  const named = (re: RegExp): string[] => [...src.matchAll(re)].flatMap((m) => (m[1] === undefined ? [] : [m[1]]));
  const tenants = [
    ...named(/\b(\w+)\s*(?:tenancy\.tenant\s*)?:=\s*tenancy\.current\(\)/gi),
    ...named(/\bFROM\s+(?:tenancy\.current\(\)|\(\s*SELECT\s+\(tenancy\.current\(\)\)\.\*\s*\))\s+(?:AS\s+)?(\w+)/gi),
  ];
  const kinds = named(/\b(\w+)\s*(?:text\s*)?:=\s*tenancy\.principal_kind\(\)/gi);
  return [
    String.raw`\btenancy\.principal_kind\(\)`,
    String.raw`\(tenancy\.current\(\)\)\.principal_kind\b`,
    ...tenants.map((t) => String.raw`\b${t}\.principal_kind\b`),
    ...kinds.map((k) => String.raw`\b${k}\b`),
  ];
}

function requiresPrincipal(src: string): boolean {
  return callerKinds(src).some(
    (kind) =>
      new RegExp(String.raw`${kind}\s+(IS DISTINCT FROM|<>)\s*'(provider|system)'`, 'i').test(src) ||
      new RegExp(String.raw`${kind}\s+NOT IN\s*\(\s*'(workflow|provider|system)'`, 'i').test(src),
  );
}

function principalCheckers(all: readonly Fn[]): Set<string> {
  const checking = new Set(all.filter((f) => requiresPrincipal(f.src)).map((f) => f.name));
  for (let grew = true; grew; ) {
    grew = false;
    for (const f of all) {
      if (!checking.has(f.name) && [...checking].some((name) => calls(f.src, name))) {
        checking.add(f.name);
        grew = true;
      }
    }
  }
  return checking;
}

async function appDefiners(q: pg.Pool | pg.PoolClient = db): Promise<{ fn: Fn; checks: boolean }[]> {
  const all = await functions(q);
  const right = rightCheckers(all);
  const principal = principalCheckers(all);
  return all.filter((f) => f.definer && f.app && !f.trigger).map((fn) => ({ fn, checks: right.has(fn.name) || principal.has(fn.name) }));
}

const NO_RIGHT_NEEDED: Readonly<Record<string, string>> = {
  'account_confirmed_email()': "the caller's own sign-in address in their own Account, or its User's for an assistant or Routine, and nothing while it is unconfirmed; reads only (account, handover_by_email)",
  'tenancy.tools_take(text[],text,text)': "answers whether any of the named tools carries a right, from the server's own list of tools (tool_rights); no business's data; reads only (roles 0030)",
  'permissions.caller_reaches_all_of(uuid)': "answers whether the sealed caller's own User reaches every Sub-account one User of the same Account works in, naming none; reads only (roles 0028)",
  'billing.signup_trial(text)': "only the Account this transaction created by a sign-up (tenancy.created_account(), made by 'signup'), at its own scope, on a Plan with a trial, once per Account; status, Plan and trial dates from billing.plans and billing.now() (billing 0013)",
  'billing.signup_free(text)': "only the Account this transaction created by a sign-up (tenancy.created_account(), made by 'signup'), at its own scope, with no Plan yet (status none), on a Plan that costs nothing (billing.plan_is_free: no price, extras or launch price, else refused); status, Plan and period from billing.plans and billing.now(), no card, trial or invoice (billing 0018)",
  'account_room_for_restart(uuid)': "reports capacity for an existing billing-paused business only within the sealed caller’s Account, reachable businesses and active scope. It returns a boolean and reads the current pause and plan capacity without changing either",
  'account_free_client_reserved()': "only reports whether the caller’s own Account at Account scope is a legacy agency on the shipped one-workspace Free plan, with no operating business designated",
  'account_open_operating_business()': "only the active Account Owner at Account scope, with no outside actor, can open an empty Free agency’s own workspace on its default Brand under the Account billing lock; repeated visits return the same workspace, and existing client businesses retain their identity",
  'account_handover_names(uuid[])': 'reads the names on handovers the caller\'s Account is party to',
  'account_plan_role_may(uuid,text,text)': 'answers whether a Client plan\'s set-up Role allows a right; reads only',
  'account_record_signup_payment(uuid)': 'copies the payment the provider\'s signed event already recorded on the sign-up; takes no amount or status',
  'account_set_closed(timestamp with time zone)': 'only the Account\'s built-in Owner, read here from the Roles; the close time is now()',
  'wallet.reversal_ask(uuid,uuid[],text)': "only an Operator (the sealed tenant's principal_kind), whom tenancy.enter lets into a Sub-account only under the customer's live approval naming it, the runtime holding read against change; the usage it asks for is the caller's in reach (tenancy.sub_account_ids()), each charge read from the ledger's lines and the time from now(), so it takes no amount, state or principal (wallet 0032)",
  'account_asks_found_us()': "answers whether the active Account Owner who signed the Account up, at Account scope, still has the question where they found madOps open; reads only",
  'account_found_us_set(text,text)': "only the Owner who signed the caller's own Account up (account_asks_found_us()), once: the answer or its skipping closes the question",
  'cloud_accounts(uuid,uuid,text,integer)': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads customer Account names, active Owner emails, lifecycle and Sub-account counts in pages of 100',
  'cloud_account_sources(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads the source, campaign, first page and where the Owner said they found us of up to 100 Accounts',
  'cloud_sub_accounts(uuid,uuid,integer)': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads live Sub-account IDs and dates in pages of 100, skipping closed and paused customers for stuck searches',
  'cloud_activity(uuid[],boolean,integer)': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads last qualifying User activity and recent count for up to 100 Accounts or Sub-accounts, never actions or payloads',
  'cloud_phone(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads phone setup flags and pendingA2p counts for at most 100 live Sub-accounts',
  'cloud_contacts(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads contacts setup flags for at most 100 live Sub-accounts',
  'cloud_workflows(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads workflows setup flags for at most 100 live Sub-accounts',
  'cloud_calendars(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads calendars setup flags for at most 100 live Sub-accounts',
  'cloud_email(uuid[],integer)': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads email setup flags and failedEmails counts for at most 100 live Sub-accounts',
  'cloud_conversations(uuid[],integer)': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads conversations setup flags and failedMessages counts for at most 100 live Sub-accounts',
  'cloud_marketing(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads marketing setup flags for at most 100 live Sub-accounts',
  'cloud_billing(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads subscription state and Plan for up to 100 customer Accounts, without payment details',
  'cloud_activity_areas(uuid[],boolean,integer)': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads User action counts and last times per area for up to 100 Accounts or Sub-accounts, never payloads or people",
  'cloud_action_failures(uuid[],boolean,integer)': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads failed action names, error codes, counts and last times for up to 100 Accounts or Sub-accounts, never messages or input",
  'cloud_internal_accounts()': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads the IDs of the Accounts staff marked as the install's own",
  'cloud_account_people(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads sign-up country and method, Owners' names and emails, and each User's Role and last sign-in for up to 100 Accounts",
  'cloud_subs_of(uuid[],uuid,integer)': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads the live Sub-account IDs of up to 100 Accounts in pages of 100",
  'cloud_signups(uuid,timestamp with time zone,integer)': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads sign-ups nobody finished in the last 30 days: the step, the method, and the email only once its holder confirmed it",
  'accounts_signup_finished(text)': "forgets the unfinished sign-up of the Account this very transaction created (tenancy.created_account), in the install's own Account (account 0079)",
  'cloud_account_internal_set(uuid,boolean)': "tenancy.require_cloud_operator, then only the Operator itself, never a staff assistant: marks one customer Account as the install's own or takes the mark off, changing nothing in that Account (account 0079)",
  'cloud_billing_detail(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads cancellation, late and suspension dates, failed payments as fixed codes, and Plan, status and interval changes for up to 100 Accounts, never cards or provider words",
  'cloud_email_detail(uuid[],integer)': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates and failed or blocked email counts by fixed reason code for at most 100 live Sub-accounts, never addresses or provider words",
  'cloud_conversations_detail(uuid[],integer)': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates and failed or blocked message counts by channel and fixed reason code for at most 100 live Sub-accounts, never content or provider words",
  'cloud_phone_detail(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates for at most 100 live Sub-accounts",
  'cloud_calendars_detail(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates for at most 100 live Sub-accounts",
  'cloud_marketing_detail(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates for at most 100 live Sub-accounts",
  'cloud_contacts_detail(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates for at most 100 live Sub-accounts",
  'cloud_workflows_detail(uuid[])': "tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads setup start and finish dates for at most 100 live Sub-accounts",
  'cloud_partners(timestamp with time zone,timestamp with time zone,uuid,uuid,integer)': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads partner Account names and status, referral totals and commissions per currency only, including one lookahead partner',
  'cloud_wallet(uuid[])': 'tenancy.require_cloud_operator checks the sealed, undelegated Operator at install Account scope. Reads Wallet balance and net monthly spend in USD micros for up to 100 customer Accounts',
  'accounts_for_operator()': "only an Operator of our staff realm doing its own work (no one it acts for) at the install's own Account scope, read from the sealed tenant; it reads each Account's name, kind, dates and its default Brand's host, and writes nothing (account 0072)",
  'accounts_create_by_operator(text,text,text)': "only an Operator of our staff realm doing its own work (no one it acts for) at the install's own Account scope, read from the sealed tenant; one Account per Owner email under a lock, made through tenancy.account_create, which checks where and who again (account 0028)",
  'accounts_create_by_operator(text,text,text,integer)': "the three-argument accounts_create_by_operator, which checks the caller, then the trial days the Operator chose on the Account it made just now, never one made before (account 0074)",
  'accounts_creation_source(text,text,text)': "records where a sign-up came from on the row of the Account this very transaction created (tenancy.created_account), before its answer is kept, in the install's own Account (account 0076)",
  'accounts_creation_origin(text,text)': "records the country and sign-in method of the Account this very transaction created (tenancy.created_account), before its answer is kept, in the install's own Account (account 0078)",
  'accounts_creation_answer(jsonb)': "keeps the first answer of the Account this very transaction created (tenancy.created_account), once, on its row in the install's own Account (account 0028)",
  'accounts_first_run(text,text)': "only a visitor of the install's own host, and only while the install holds no Account but its own, under a lock, made through tenancy.account_create (account 0028)",
  'accounts_first_run_open()': "whether the install holds no Account but its own; reads only (account 0028)",
  'accounts_signup_start(text,text,text,text,text)': "only a visitor of the install's own host at its Account scope: records a sign-up with its link's SHA-256 and the hash of the address it came from, at most 5 an hour from one address and 5 a day with one exact email on the database's clock, and no link when the email is in use; it creates nothing (account 0029, 0035)",
  'accounts_signup_start(text,text,text,text,text,text)': "the same as the five-argument sign-up (only a visitor of the install's own host, through account_signup_visitor and the five-argument definer it calls), keeping whom the Account is for (agency or single-business) on the sign-up it recorded; it creates nothing (account 0043)",
  'accounts_signup_check(text)': "only a visitor of the install's own host at its Account scope: answers whether the sign-up whose link secret has this SHA-256 is ours, unused, not replaced by a newer one, unexpired and its email not in use (accounts_signup_verify's own test), and nothing else; changes nothing (account 0047)",
  'accounts_signup_verify(text)': "only a visitor of the install's own host at its Account scope holding the secret of its email's newest unused, unexpired sign-up (matched by SHA-256, expiry on the database's clock): creates that one Account through tenancy.account_create under the email's lock (account 0029)",
  'payments.payment_dispute_set(uuid,text,bigint,text,text,timestamp with time zone,text)': "only the provider's own principal, through the live connection of the payment's own Payment account (as payments.card_link_saved); a stage of inquiry, closed, created, won or lost, a closed, won or lost one final, and an amount clamped to the payment's, per dispute id (payments 0106); it writes only payments.payment_disputes (payments 0033)",
  'activity_entry_here(uuid,uuid)': 'reads only, within the caller\'s own scope',
  'activity_log_lines_outside_scope(uuid)': 'reads only, within the caller\'s own scope',
  'activity_without_secrets(text,jsonb)': 'a pure function of its arguments',
  'activity_relation_without_secrets(text,jsonb)': 'a function of its arguments and the bearer columns declared for the relation (secrets.plain_columns); it masks values and reads nothing else',
  'activity_bearer_keys(text)': 'the names (and camelCase names) of the bearer columns declared for the relation (secrets.plain_columns): column names only, no value',
  'brand_host_proven_elsewhere(text)': 'one boolean, whether another Account proved the host, so no two Brands claim it',
  'calendars_users_busy_elsewhere(uuid[],timestamp with time zone,timestamp with time zone)': 'the busy times of the caller\'s own Account\'s Users outside its reach, times only',
  'calendars_recheck_clashes_elsewhere(uuid[],timestamp with time zone,timestamp with time zone)':
    "brings forward to now the job that reads a clash item again, in the caller's own Account's other Sub-accounts that keep one and hold a booking of those Users in that time; it answers nothing (no Sub-account, booking or count) and writes only that job's time on a row that is already there",
  'calendars_page_slug_resolve(text)':
    "only a visitor of a Brand's app host at its Account scope, with no Role to check: the Brand is the one whose live app host its sealed principal names, and it answers only a live, active, published Calendar's page token (already public) and current link name in that Brand, nothing for anything else, and changes nothing (calendars 0020)",
  'calendars_booking_link_lasts(uuid)':
    "called after every write of a booking, by whoever made the write (a visitor's own move through its link too, with no Role to check): it changes only the expiry of that booking's own self-service token (and its visit's one link), in the caller's own Sub-account, and only one that expires already, to a week past the booking's last end as the row now stands (read from the database, never an argument), on the database's clock; it answers nothing (calendars 0028)",
  'calendars_recheck_clashes_trashing(uuid[],timestamp with time zone,timestamp with time zone)':
    "for the Sub-account a call runs in, about to go to the trash: marks with that Sub-account (data's toldOf, never twice) the job that reads a clash item again, in the caller's own Account's other Sub-accounts out of the trash that keep one and hold a booking of those Users in that time, then brings those jobs forward as calendars_recheck_clashes_elsewhere does; it answers nothing and writes only that mark and that time, on rows that are already there (calendars 0014)",
  'calendars_waiting_link_lasts(uuid)':
    "called as someone joins a class's waiting list, by whoever joined (a visitor too, with no Role to check): it changes only the expiry of the page token of that place's own link, in the caller's own Sub-account, and only one that expires already, to a week past the class it is for (read from the database, never an argument), on the database's clock; it answers nothing (calendars 0032)",
  'consent_draft_business(uuid)': 'makes the draft Sending business a Sub-account of the caller\'s Account reads consent through; it holds nothing of value',
  'email_platform_mail_remove(text)': "only an Operator of our staff realm doing its own work (no one it acts for) at the install's own Account scope, read from the sealed tenant; it removes one address from the platform's mail suppressions and its undetermined bounces",
  'email_platform_suppressions(text[])': 'the platform\'s suppressions of the addresses the caller names; reads only',
  'engine.dispatch_step_note(uuid,uuid,text)': "a workflow's own step naming itself, for our operations queue, on a send of its Sub-account it queued; it takes nothing else from the caller and grants nothing",
  'engine.sender_paused(text,uuid,text)': "a module reporting one of the caller's own Sub-account's senders it paused, for our operations queue, which only our Operators read; it grants nothing and touches no other row",
  'engine.sender_resumed(text,uuid)': "takes a paused sender of the caller's own Sub-account off our operations queue; it grants nothing and touches no other row",
  'engine.job_item_finish(uuid,uuid,text,text,jsonb)': "records one Sub-account's outcome on a running job of the caller's own principal, from that step's call, which the permission check let through",
  'engine.job_start(uuid,text,text,text,uuid,text,bigint,text,text,jsonb,uuid[],uuid)': 'starts a job of the caller over Sub-accounts it reaches, from its tool\'s call; it grants nothing, since each step is a call of the same principal, checked as any call when it runs',
  'outbox_continue_entry(uuid,text[])': "adds the caller's lines to an open Activity log entry its own principal wrote at its scope, from a job step's call, which the permission check let through, and the tools that step ran to the entry's reason (outbox 0018)",
  'engine.cancel_events(text)': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.dispatch_enqueue(uuid,text,text,text,double precision,uuid,jsonb,uuid)': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right); the sender and Contact it keeps only narrow what goes, since the dispatcher cancels a send its sender may no longer make and checks consent by that Contact too',
  'engine.end_enrollments(uuid[],jsonb)': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.move_enrollment_records(uuid[],uuid)':
    "the engine's own rows of the caller's scope, as its module's tool writes them: it sets only the Record a run of the caller's Account and Sub-accounts is on (engine.pending.record_id), never its fence, lease or state, in the transaction where the Workflows merge follower or a merge's undo moves the module's own row; no money, ownership or authority (the merge tool checks the right); the Record it names is the caller's word, as engine.enrol_record's is (engine 0044)",
  'engine.withdraw_sends(text,uuid[])':
    "the engine's own rows of the caller's scope, as its module's tool writes them (a bulk send's cancel, which checks the right): it raises the fence and lets go the lease of the caller's Account's and Sub-accounts' queued sends of a module that no provider was handed, so a dispatcher hands none of them over and asks the module again; never their state, due time or outcome, and it only stops sends",
  'engine.move_send_contacts(text,uuid[],uuid)':
    "the engine's own rows of the caller's scope: it sets only the Contact kept for the caller's Account's and Sub-accounts' queued sends of a module (engine.dispatch.contact_id), never their fence, lease or state, in the transaction where Email's merge follower or a merge's undo moves the module's own row; the Contact it names must be a Contact of the caller's Account and Sub-accounts, in the trash or not (NULL, and a Contact of another Sub-account, are refused 42501 and nothing moves), and it moves only sends that keep a Contact, to one of their own Sub-account (a send keeping none still keeps none); and it decides no send: the send gate checks consent by the Contact each module names for the destination it checks (Email and Conversations name their own row's), the kept one only for a recipient none is named for, and a destination that Contact does not hold by the Do Not Disturb of every Contact holding it.",
  'engine.grant_revoked(text)': 'marks the versions of the caller\'s Account published on a revoked Grant, which only takes rights away (engine 0016)',
  'engine.enrol_event(uuid,uuid,uuid,uuid,date,text,jsonb,timestamp with time zone)': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no ownership or authority, and the cause time it carries is listed under TIME_ARGUMENTS (the tool checks the right)',
  'engine.enrol_record(uuid,uuid,uuid)': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.hold_enrollments(uuid[])': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.resume_enrollments(uuid[])': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.retry_enrollments(uuid[])': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.set_trigger_events(uuid,text[])': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.unpublish_workflow(uuid)': 'the engine\'s own rows of the caller\'s scope, as its module\'s tool writes them: no money, ownership or authority (the tool checks the right)',
  'engine.publish_version(uuid,uuid,jsonb,text,jsonb,uuid)': 'publishes under the sealed caller\'s own Role, User and Grant, read here, so it gives the workflow nothing the caller lacks',
  'engine.put_back_version(uuid,uuid,integer,text)': 'puts back one of the workflow\'s own past versions whole, steps and publisher read here and only the type of message given, for a caller who may publish Workflows; one whose Grant was revoked is refused',
  'engine.limited_now()': 'the ids of the Calendars and pipelines of the caller\'s own scope that only some people see, also in Sub-accounts out of the caller\'s reach: no names and nothing in them, for the engine to keep in a version that goes live',
  'engine.put_back_version(uuid,uuid,integer,text,jsonb)': 'the same, with the limits on Calendars and pipelines it runs with given too, which a publish gives in its steps as well',
  'identity.connect_ticket_take(text)': "only a visitor of the ticket's own host and Account, read from the sealed tenant, for a ticket unused and unexpired on the database's clock whose User is still active and allowed in its Brand; marks it used, so it acts once (identity 0006)",
  'identity.host_brand(text)': 'a sign-in lookup made before there is any tenant: the Account, Brand, kind and portal Sub-account an active host belongs to',
  'identity.host_client(text,text)': 'a sign-in lookup made before there is any tenant',
  'identity.subject_user(text,text)': 'a sign-in lookup made before there is any tenant',
  'memberships_member_subject(text,text)': 'a sign-in lookup made before there is any tenant: the Member a live portal host\'s subject is, read only (memberships 0003)',
  'outbox_append_events(uuid,jsonb)': 'the events of an Activity log entry this transaction wrote, in its scope, of no type reserved to another principal (outbox migration 0014)',
  'outbox_record_receipt(text,uuid)': 'a consumer\'s receipt for an event in the caller\'s scope',
  'payments.account_sale_sold(uuid,uuid,bigint,text,text,text,uuid,text,text)': 'books a sale only for a live priced share link of the seller, at its own price, on its ready Payment account (payments 0011)',
  'payments.account_sale_target(uuid)': 'which of the seller\'s Payment accounts takes a purchase, without its provider account id (payments 0011)',
  'permissions.role_holders(uuid)': 'the Users holding a Role of the caller\'s own Account; reads only',
  'phone.carrier_account(uuid,text)': 'reads within the acting User\'s reach',
  'phone.carrier_group(uuid)': 'reads within the acting User\'s reach',
  'phone.reach_number(uuid)': 'reads within the acting User\'s reach',
  'phone.reaches(uuid)': 'reads within the acting User\'s reach',
  'platform_grant_spend_raise_settle(text,uuid,bigint)': "only ever lowers one row, the raise a named approval wrote on a Grant of the sealed tenant's Account, to the amount given and never below nothing, and only when that approval is used and its approvals row names this very principal (kind and id), an agent only on its own Grant; anyone else's call changes nothing, outside a tenant transaction it is refused, and lowering gives no room, so there is no right to ask (platform 0056)",
  'platform_grant_spend_raise(text,uuid)': "raises a Grant's spending cap by an approval this very principal used in this transaction's Account (status used), by the amount that approval showed, once per approval; an agent only its own Grant: the right was the roles check's, and a person approved the call. It runs inside the check, before the runtime claims an agent's Grant, so caller_may_tool would find no right yet (platform 0027)",
  'platform_invitation_dead(uuid,uuid)': "changes nothing; answers only yes or no, never why, about one invitation of the caller's own Account and, inside a Sub-account, of that Sub-account alone; at Account scope reach is not checked, and its callers pass only invitations they can already read (platform 0081)",
  'platform_invitation_check(uuid,text)': "the accept's own proof before it (platform 0036), changing nothing but the email's sign-in lock it takes: its caller is a visitor on a live app host of the invitation's Brand, with no Role to check, proven by the link's secret against linkHash, which only the platform's worker stores",
  'platform_invitation_accept(uuid,text,text)': "its caller is a visitor on a live app host of the invitation's Brand, with no Role to check: the proof is the link's secret, whose SHA-256 (linkHash) only the platform's worker stores, on the migration role; platform_invitation_put never takes linkHash from the caller and the app role writes no invitation row itself (platform 0010, 0014)",
  'platform_invitation_join(uuid,text)': "only a signed-in, active User of the invitation's Account, who needs no Role in the Sub-account yet: the proof is the link's secret against linkHash, and that User's own email being the invited one; from a waiting, unexpired invitation it adds that one live Sub-account to their reach and gives them the invited Role there, once the plan has a seat for them (someone with an Account Role takes none) and, by the trigger on accepting, only while the invitation's sender, if it has one, may still give it (platform 0075, 0076)",
  'platform_operator_invite(uuid,text,text)': "only an Operator doing its own work (no one it acts for) at the install's own Account scope, read from the sealed tenant, who is an active User of that Account, or anyone so while it holds no active User (the migrate step's first Operator); under a lock of that Account, it writes one waiting invitation there with the built-in Owner Role, the default Brand, a 7-day end on the database's clock and only a SHA-256 of the link (platform 0033)",
  'search_contains(uuid,text,text,uuid,text[],integer)': 'reads only, within the caller\'s own scope',
  'snapshot_shared_by_token(text)': 'gives a Snapshot only for a live, unexpired link and, when priced, one paid in the seller\'s ledger (snapshots 0004)',
  'staff_role_lock(uuid)': 'locks a Role of the caller\'s own Account and answers its version; reads only',
  'tenancy.app_access_put(uuid,boolean,uuid[],boolean)': 'checks the maker, or a Role that may manage keys and Apps, itself (platform 0005)',
  'tenancy.caller_role()': 'the client-plan workflow principal\'s set-up Role; reads only',
  'tenancy.claim_grant(text,text[])': 'an agent\'s own transaction seals its own Grant as the permission check found it, as tenancy.enter seals the principal; it narrows what the agent publishes (db 0054)',
  'tenancy.claim_included(text)': "claims, for its own transaction, place and principal, the tool an included call is checked as, only when the caller's Role may take that tool's own right (caller_role_may, never through another claim) and its Grant names it; a definer then allows only what that tool's chain of includes takes (roles 0016)",
  'tenancy.enter(uuid,uuid,text,text,text)':'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.enter(uuid,uuid,text,text,text,uuid)': 'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.enter_sub_account(uuid)': 'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.leave_sub_account()': 'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.sub_account_ids()': "tenancy itself: the sealed reach, or for a scope of the whole Account ('*') that Account's Sub-accounts read now; never more than the caller already holds (db 0063)",
  'tenancy.verified()': 'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.visitor_scope(uuid,uuid,text,text)': 'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.moving_sub_account(uuid)': 'tenancy itself: sets or reads the sealed tenant, never more than the caller already holds',
  'tenancy.tables_without_move_rule()': 'lists tables from the catalog',
  'tenancy.refresh_statistics(text[])': 'ANALYZE of tenant tables after a large write; changes no row',
  'tenancy.sub_account_counts()': 'two counts of the caller\'s own Account',
  'tenancy.move_withdraw(uuid)': 'takes back an offer, which only narrows what another Account may take',
  'tenancy.created()': 'which Account this transaction created and where from, as its own sealed settings say (db 0059); reads only',
  'tenancy.enter_created(uuid)': 'moves the transaction only into the Account tenancy.account_create made in it, from where it made it, as the same principal at Account scope reaching no Sub-account (db 0059)',
  'tenancy.enter_signed_in(text)': "moves a host visitor's transaction, at its Account scope, only to the User the identity module's connect ticket names (identity.connect_ticket_take checks the ticket is this host's and Account's, unused, unexpired, its User active and allowed in its Brand), through tenancy.enter, so the User reaches only what they reach themselves in that Brand (db 0061)",
  'tenancy.signed_in_from()': 'which visitor this transaction signed in from, as its own sealed settings say (db 0061); reads only',
  'tenancy.install_account_id()': 'the id of the install\'s own Account, nobody\'s customer; reads only',
  'tenancy.provider_connection(text,text)': 'a signed event\'s verifier lookup, made before there is any tenant',
  'tenancy.provider_connection_current(uuid)': 'reads a connection of the caller\'s scope',
  'tenancy.public_token_add(text,text,timestamp with time zone,boolean)': 'a token for a hosted page of the caller\'s own Sub-account; a visitor\'s lasts 30 days at most',
  'tenancy.public_token_remove(text,text)': 'takes back a token of the caller\'s own Sub-account',
  'tool_attempt_count(text,boolean,integer,integer,bigint,bigint)': "counts, gives back or marks told one attempt of a public tool in the transaction's own place (or its Account, for a limit counted across it), read from the sealed tenant, on the database's clock (tools 0015); it only ever slows or pauses, and grants nothing",
  'tool_attempt_pass(text,boolean,boolean)': "counts, gives back or marks told one attempt of a public tool in the transaction's own place (or its Account, for a limit counted across it), read from the sealed tenant, on the database's clock (tools 0015); it only ever slows or pauses, and grants nothing",
  'tool_attempt_tell(text,boolean)': "counts, gives back or marks told one attempt of a public tool in the transaction's own place (or its Account, for a limit counted across it), read from the sealed tenant, on the database's clock (tools 0015); it only ever slows or pauses, and grants nothing",
  'tool_key_quota_take(integer,integer)': "counts one call of the transaction's own API key, read from the sealed tenant, in its own place on the database's clock (tools 0012); it only ever refuses, and grants nothing",
  'tool_visitor_quota_take(text,integer,integer)': "counts one call of a visitor transaction (principal read from the sealed tenant) under the key its caller, the REST front, builds from the request's host and address (tools 0020); it only ever refuses, and grants nothing",
  'wallet.auto_recharge_lock(uuid)': 'locks a setting of the caller\'s scope and answers its version; reads only',
  'wallet.offered_sub_account_settled(uuid)': 'only the Account\'s built-in Owner, read here from the Roles; reads only',
  'workflows_account_listeners(text[])': 'reads only, within the caller\'s own scope',
  'workflows_paused_among(uuid[])': "reads only: which of the workflows it is handed are paused, of the caller's own Account and within its scope (the Account's own and its reached Sub-accounts'), answering ids alone, so a Sub-account learns that one fact of an Account workflow whose Enrollments run on its Records as they come back from the trash (workflows 0025)",
};

const OPEN_NO_RIGHT: Readonly<Record<string, string>> = {};

const FAMILY_TABLES: readonly RegExp[] = [
  /^billing\./,
  /^wallet\./,
  /^payments\./,
  /^tenancy\./,
  /^approvals\./,
  /^phone\.objects$/,
  /^public\.(accounts|account_state|sub_accounts|client_settings|users|account_user_roles|sub_account_user_roles|user_reach|roles|platform_objects|records|client_plans|plan_subscriptions|plan_signups|plan_payments|resale_prices|resale_subscriptions|rebilling_settings|handovers|snapshot_purchases|snapshot_share_links)$/,
];

const WRITABLE: Readonly<Record<string, { columns: readonly string[]; why: string }>> = {
  'billing.accounts': { columns: ['account_id', 'cancel_at', 'card', 'card_changed_at', 'card_ref', 'created_at', 'details', 'details_version', 'subscription_id', 'version'], why: 'the Account\'s own card, billing details and cancel date, set by its billing staff; status, Plan, periods and credit are the definers\' alone' },
  'billing.invoices': { columns: ['attempts', 'first_failed_at', 'next_attempt_at'], why: 'a charge attempt\'s own record; suspension runs on billing.accounts.suspends_at, which the app does not write and first_failed_at can only move later' },
  'billing.mail': { columns: ['account_id', 'action', 'attachments', 'body', 'created_at', 'id', 'page', 'recipients', 'sent_at', 'subject'], why: 'billing\'s own outgoing mail queue; holds no money or status' },
  'payments.account_sales': { columns: ['account_id', 'amount', 'counterparty_account_id', 'created_at', 'currency', 'description', 'direction', 'id', 'payment_account_id', 'provider_payment_id', 'reference', 'status', 'sub_account_id', 'version'], why: 'the buyer\'s own record of what it bought; the seller\'s ledger is written only by payments.account_sale_sold' },
  'payments.accounts': { columns: ['account_id', 'created_at', 'deleted_at', 'id', 'is_default', 'label', 'losses_carried_by', 'processing_fee', 'provider', 'provider_account_id', 'requirements', 'sub_account_id', 'version'], why: 'a Payment account\'s own record as connect writes it; its status, the provider\'s word, is set only through payments.account_status_set (the signed account.updated) and payments.account_disconnect, and no column that is the provider\'s word may be updated (f); processing_fee (payments 0090, an UPDATE grant on that column alone) is the fee the account passes on to payers on its hosted pages, written by payments.processing-fees.update under the settings right as one Activity log line that undo puts back: it moves no money and is no status or provider\'s word, and a pay charges a fee only when its payer confirmed that very fee (confirmFee), refused with nothing charged when staff changed it meanwhile' },
  'payments.card_links': {
    columns: ['account_id', 'agreed', 'agreement_text', 'contact_id', 'deleted_at', 'id', 'payment_account_id', 'provider_setup_id', 'sub_account_id', 'subscription_change', 'subscription_id', 'token', 'used_by_payment', 'version'],
    why: "a card link's own details, inserted once and never updated (payments 0024): its ids, the Contact, the Payment account, the provider's setup, the token and the wording it asks agreement to, and the subscription and change a move made it for; deleted_at and version only mark it removed (undo). What its card is kept for (agreed) is inserted once too; used_by_payment names the payment that took it, which closes the card to a further charge; our code only ever sets it. When it was made and expires, the agreement and the card saved are the database's (payments.card_link_agree, payments.card_link_saved)",
  },
  'payments.cards': { columns: ['account_id', 'agreement_at', 'agreement_text', 'brand', 'contact_id', 'created_at', 'deleted_at', 'detach_next_at', 'detach_queued_at', 'detach_token', 'detach_tries', 'exp_month', 'exp_year', 'id', 'last4', 'payment_account_id', 'provider_token', 'removed_at', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. An erased Contact\'s card queued to be removed at the provider (detach_token, detach_queued_at, detach_next_at, detach_tries, payments 0082): the erasure trigger, which runs as the app role, moves the card\'s provider token to detach_token as it blanks provider_token, and payments.cards.detach-erased counts its tries and clears all four once the provider has answered; detach_token is a bearer column in secrets.plain_columns, only our own provider key can use it, and none of the four charges a card, moves money or sets a status' },
  'payments.carts': { columns: ['account_id', 'created_at', 'deleted_at', 'id', 'items', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.checkouts': { columns: ['account_id', 'card_link_id', 'cart_id', 'contact_id', 'coupon_code', 'created_at', 'customer', 'deleted_at', 'email', 'failed_at', 'failure', 'given_away_at', 'id', 'items', 'link_id', 'order_id', 'payment_account_id', 'payment_id', 'phone', 'reference', 'return_url', 'ships', 'shown_total_micros', 'source', 'status', 'sub_account_id', 'subscription_id', 'upsell_price_ids', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. When the provider refused its payment (failed_at) only times the reminder of a checkout left (payments 0121). given_away_at (payments 0152) only ever stops a page from taking money: our code sets it once, as what the page sells goes to someone else, and never clears it. A checkout another module started names it (reference) and may say nothing in it ships (ships), so no shipping rate is asked: what it charges is still its lines\' catalogue prices (payments 0030). The prices a checkout offers as upsells after paying and the card link saving the card it was paid with (upsell_price_ids, card_link_id, payments 0040) hold no amount or status; the card is the provider\'s word (payments.card_link_saved). Where the hosted pay page returns the payer once paid (return_url, payments 0042), set only by the module whose checkout it is; no amount or status' },
  'payments.coupons': { columns: ['account_id', 'active', 'amount_off_micros', 'code', 'created_at', 'currency', 'cycles', 'deleted_at', 'duration', 'ends_at', 'id', 'max_redemptions', 'name', 'per_customer', 'percent_off_bps', 'product_ids', 'redemptions', 'starts_at', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.document_templates': {
    columns: ['account_id', 'body', 'created_at', 'deleted_at', 'fields', 'id', 'items', 'payment', 'project_id', 'project_version', 'sub_account_id', 'template_version', 'title', 'version'],
    why: 'a document template written by Payments\' tools: its title, its builder print project and version, its body, the catalogue items it sells and when they are paid (payments 0039); no money moves by it',
  },
  'payments.document_template_versions': {
    columns: ['account_id', 'body', 'items', 'payment', 'project_version', 'saved_at', 'saved_by_id', 'saved_by_kind', 'sub_account_id', 'template_id', 'template_version', 'title'],
    why: 'a template\'s saved versions, only ever added to, so an undo never takes one out of its history (payments 0039)',
  },
  'payments.documents': {
    columns: ['account_id', 'body', 'completed_at', 'created_at', 'deleted_at', 'expires_on', 'id', 'invoice_id', 'items', 'payment', 'project_id', 'project_version', 'record_id', 'record_kind', 'remind_every_days', 'sender_fills', 'sender_role', 'sender_signature', 'sender_signed_at', 'sender_signed_by', 'sha256', 'shown_lines', 'shown_pdf', 'shown_sha256', 'shown_values', 'signed_pdf', 'status', 'sub_account_id', 'template_id', 'template_version', 'title', 'version', 'withdraw_reason'],
    why: 'a document made from a template: the versions it used, the PDF its recipients are shown and its SHA-256, its status, its invoice, and once completed its signed PDF and SHA-256, frozen together (a CHECK holds signed_pdf and sha256 to status completed); the invoice\'s money moves only through the ledger (payments 0039). What its recipients were shown besides its PDF (shown_lines priced then, shown_values its render filled in), kept when it is made and frozen with it (payments 0044). Why it was withdrawn, how often its reminders go, and the role the business fills with what a User signed for it, frozen once signed (payments 0057). On a document not completed, a recipient\'s erasure blanks what it was shown (shown_pdf, shown_values), one of the changes document_frozen lets past what was shown (payments 0060). The others (payments 0119): a draft the business has not signed changes whole, its own words with it (body, blanked with its paper by an erasure); and a signer\'s one choice among its optional lines, which prices it and makes its paper again of the lines taken',
  },
  'payments.document_recipients': {
    columns: ['account_id', 'contact_id', 'created_at', 'decline_reason', 'deleted_at', 'document_id', 'field_role', 'fills', 'id', 'role', 'sent_messages', 'shown_email', 'shown_name', 'sign_order', 'signature', 'signed_at', 'status', 'sub_account_id', 'token', 'version'],
    why: 'a document\'s recipient: their role, signing order, public link token, and their signature or decline, written only by the signer\'s own visitor call on that token (payments 0039); the template role they fill, fixed when the document is made, and what they filled in, kept with their signature, and their name and email as the document was made, for its certificate (payments 0057); the conversation message of the latest link or reminder sent to them by each channel, whose delivery a read of the document shows (payments 0058); no money moves by it. An erased Contact\'s recipient takes its own id in place of the Contact\'s, and on a document not completed is blanked, the one change document_signature_stands lets past a signature (payments 0059)',
  },
  'payments.document_events': {
    columns: ['account_id', 'action', 'address', 'at', 'contact_id', 'device', 'document_id', 'id', 'seen_sha256', 'sub_account_id'],
    why: 'a document\'s audit trail (sends, views, signatures, declines) with its time, the hash of the signer\'s address and the SHA-256 of the PDF shown; only ever added to (payments 0039); a visitor\'s own view, signature and decline keep the address it came from, for the signing certificate (payments 0057). The app role updates only contact_id, device and address, and document_event_stands lets only a Contact\'s erasure change them: an erased Contact\'s entries take their recipient\'s id, and lose device and address on a document not completed (payments 0059)',
  },
  'payments.payouts': {
    columns: ['account_id', 'amount_micros', 'created_at', 'currency', 'description', 'id', 'payment_account_id', 'provider_payout_id', 'reason', 'recipient_email', 'recipient_name', 'reference_id', 'reference_module', 'settled_at', 'status', 'sub_account_id', 'version'],
    why: "a payout's own record, written by payments.payouts.create (run only inside affiliate-payouts.create) and the provider's signed payout event under row-level security; money moves only on the provider's word, asked under the payout's reference key (payments 0034)",
  },
  'payments.estimates': { columns: ['account_id', 'answered_at', 'answered_by', 'changed_version', 'convert_to_invoice', 'created_at', 'currency', 'decline_reason', 'deleted_at', 'deposit', 'expires_on', 'id', 'invoice_id', 'lines', 'number', 'opportunity_id', 'recipient_tokens', 'recipients', 'sent_at', 'sent_channels', 'state', 'sub_account_id', 'terms', 'title', 'total_micros', 'version', 'viewed_events', 'withdrawn_at'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word; recipient_tokens (payments 0054) is each recipient\'s page token, a bearer column the Activity log masks, written when the estimate is sent. Its title and terms (payments 0085) are plain text, bounded by CHECKs, that payments.estimates.create starts from the invoice settings\' estimates title and terms unless given and payments.estimates.update changes while no one has answered it; its recipients\' page shows them, they hold no amount or status, and no definer reads them. When each recipient last raised payments.estimate.viewed (viewed_events, payments 0092, their mark by Contact id) is written by payments.estimate-pages.view alone, a visitor\'s call on that recipient\'s own page token, which places the call in the estimate\'s own Sub-account (staff, assistants, agents, Imports, routines and Operators are refused, and another Account\'s host is refused), so the event goes at most once a day for each recipient; the call answers only whether the view counted, the mark holds no amount or status, moves no version, no undo writes it back, and no definer reads it. When it was withdrawn (withdrawn_at, payments 0119) is written by payments.estimates.withdraw alone; it holds no amount, only closes the estimate to answers, and no definer reads it' },
  'payments.events': { columns: ['account_id', 'applied', 'event_id', 'payment_account', 'provider', 'received_at', 'sub_account_id', 'type'], why: 'the provider\'s events as received, kept once by their id' },
  'payments.exports': {
    columns: ['account_id', 'count', 'created_at', 'created_by_id', 'created_by_kind', 'created_for', 'csv', 'deleted_at', 'file_id', 'id', 'kind', 'params', 'status', 'sub_account_id', 'version'],
    why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. Who ran the export (payments 0034): its principal and the User an agent acts for, written once at insert so only they open its file through records.files.link; no definer reads them',
  },
  'payments.gift_cards': { columns: ['account_id', 'balance_micros', 'code', 'contact_id', 'created_at', 'currency', 'deleted_at', 'email', 'id', 'initial_micros', 'line_id', 'order_id', 'refunds', 'send_at', 'sent_at', 'sub_account_id', 'unit', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.invoice_templates': { columns: ['account_id', 'created_at', 'currency', 'definition', 'deleted_at', 'id', 'kind', 'name', 'sub_account_id', 'updated_at', 'version'], why: 'the Sub-account\'s own invoice and estimate templates (payments 0079): a name and a saved set of lines and terms in one currency, written by Payments\' tools under row-level security; a template holds no money moved and no status, payments.invoice-templates.use only starts a draft through payments.invoices.create or payments.estimates.create, which price and tax each line again, and no definer reads it' },
  'payments.invoices': { columns: ['account_id', 'allow_partial', 'attachments', 'automatic_tax', 'billed_company', 'changed_at', 'changed_version', 'company_id', 'contact_id', 'created_at', 'currency', 'days_from', 'deleted_at', 'discount', 'due_on', 'estimate_id', 'id', 'issued_on', 'kind', 'last_sent_at', 'last_viewed_event_at', 'late_fee', 'lines', 'methods', 'name', 'number', 'opportunity_id', 'paid_micros', 'pay_token', 'payment_account_id', 'payment_schedule', 'processing_micros', 'refunded_micros', 'schedule_id', 'sent_at', 'sent_channels', 'state', 'sub_account_id', 'subscription_id', 'subtotal_micros', 'tax_micros', 'terms', 'tips', 'total_micros', 'version', 'voided_at'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. The subscription a proration invoice is for (subscription_id, payments 0080) is written when a change of price makes the invoice, so the subscription answers it and its payments are recorded as that subscription\'s; it names a row of the same Sub-account, holds no amount or status, and no definer reads it to decide one. When the payer last raised payments.invoice.viewed (last_viewed_event_at, payments 0084) is written by payments.invoice-pages.view, a visitor\'s call on the invoice\'s own pay-page token, so the event goes at most once a day for an invoice; it holds no amount or status either, and no definer reads it' },
  'payments.links': { columns: ['account_id', 'active', 'created_at', 'deleted_at', 'id', 'items', 'name', 'payment_account_id', 'sub_account_id', 'token', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.orders': { columns: ['account_id', 'checkout_id', 'contact_id', 'coupon_code', 'created_at', 'currency', 'deleted_at', 'delivery', 'delivery_tax', 'discount_micros', 'id', 'imported', 'lines', 'number', 'payment_account_id', 'pickup', 'shipping_micros', 'source', 'sub_account_id', 'subscription_id', 'tax_micros', 'total_micros', 'tracking', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. The tax on the delivery by rate (delivery_tax, payments 0149) is written by checkout beside tax_micros, which already holds it, and only read back to word the receipt; no charge or refund is worked out from it, and no definer reads it' },
  'payments.order_review_links': { columns: ['account_id', 'contact_id', 'created_at', 'deleted_at', 'id', 'order_id', 'sub_account_id', 'token', 'version'], why: "an order's review link for its Contact, made once by a receipt or review request, moved by a merge, closed by an erasure; opens the review form only" },
  'payments.payments': { columns: ['account_id', 'amount_micros', 'checkout_id', 'contact_id', 'created_at', 'currency', 'deleted_at', 'duplicate', 'failure', 'fee_micros', 'fee_refunded_micros', 'gift_card_id', 'id', 'import_key', 'imported', 'invoice_id', 'method', 'method_name', 'note', 'order_id', 'payment_account_id', 'provider_customer', 'provider_key', 'provider_payment_id', 'refunded_micros', 'sale', 'status', 'sub_account_id', 'subscription_id', 'tax_micros', 'tip_micros', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word; provider_key (payments 0043) is our own idempotency key a charge was asked under, written at insert, which the signed event matches a pending row by; tax_micros (payments 0051) is the tax inside a subscription charge\'s amount, from the one tax rule (saleTax), written with the charge at insert and bounded by amount_micros in the database; fee_micros (payments 0090) is the processing fee inside a payer\'s charge on a hosted page, written with the charge at insert and bounded with the tip by amount_micros in the database (payments_fee_within_amount), and fee_refunded_micros what refunds gave back of it, moved with refunded_micros in the same UPDATE (back again when a pending refund fails) and bounded by fee_micros (payments_fee_refunded_within_fee); provider_customer (payments 0098) is the provider\'s customer a charge was asked for, written once at insert (INSERT only, never UPDATE) so its signed event and refunds are matched to that customer; it holds no amount or status' },
  'payments.prices': { columns: ['account_id', 'active', 'amount_micros', 'created_at', 'currency', 'deleted_at', 'every', 'first_price_id', 'id', 'import_key', 'in_store', 'interval', 'payments', 'position', 'product_id', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word; import_key (payments 0078) is the provider\'s own id of a price payments.products.import brought, written once as the import makes it so importing again makes nothing twice; it holds no amount or status and no definer reads it; first_price_id (payments 0151) names the price this one was made from by a change, written once at insert, and only leads what still names an earlier price to the one on sale; no definer reads it' },
  'payments.product_imports': {
    columns: ['account_id', 'added', 'created_at', 'created_by_id', 'created_by_kind', 'created_for', 'entry_id', 'file_name', 'id', 'rejected', 'rejected_file_id', 'results', 'rows', 'status', 'sub_account_id', 'updated'],
    why: "a products CSV import's own record (payments 0088), inserted once and finished by payments.products.import.start under row-level security (the import runs inside its call): what the file did row by row (its counts and results), its rejected-rows file and the Activity log entry whose undo shows it undone. Who ran it (created_by_kind, created_by_id, created_for) is written at that insert so only they open its rejected rows through records.files.link (importFileOwner, as payments.exports); the table-wide UPDATE is there only for the row lock activity-log.undo takes on it (importLineTarget's SELECT ... FOR UPDATE), no tool updates a row and the app never deletes one, so a tenant transaction could rewrite only its own place's rows. It holds no money moved, its status is only ever written finished, and no definer reads it",
  },
  'payments.product_review_photos': { columns: ['account_id', 'content', 'content_type', 'created_at', 'height', 'review_id', 'size', 'sub_account_id', 'version', 'width'], why: "a review's picture as our own code re-encoded it, apart from its row; no money or status" },
  'payments.product_reviews': { columns: ['account_id', 'author', 'body', 'contact_id', 'deleted_at', 'edit_secret_sha256', 'edited_at', 'has_photo', 'id', 'order_id', 'product_id', 'published_at', 'rating', 'replied_at', 'reply_body', 'reply_by', 'reply_draft', 'status', 'sub_account_id', 'submitted_at', 'title', 'verified', 'version', 'via'], why: "a store product review's words, stars and where it stands, written by Payments' review tools under row-level security; no amount, payment or provider's word; verified is set only from the order its link names" },
  'payments.products': { columns: ['account_id', 'allow_backorders', 'created_at', 'deleted_at', 'description', 'details', 'id', 'import_key', 'name', 'options', 'sub_account_id', 'trashed_at', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word; import_key (payments 0078) is the provider\'s own id of a product payments.products.import brought, written once as the import makes it so importing again makes nothing twice; it holds no amount or status and no definer reads it' },
  'payments.refunds': { columns: ['account_id', 'amount_micros', 'created_at', 'currency', 'deleted_at', 'failure', 'fee_micros', 'id', 'payment_account_id', 'payment_id', 'provider_key', 'provider_refund_id', 'reason', 'status', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word; provider_key (payments 0043) is our own idempotency key a refund was asked under, written at insert, which the signed event matches a pending row by; fee_micros (payments 0090) is the processing fee\'s share inside a refund\'s amount, written at insert and bounded by amount_micros (refunds_fee_within_amount)' },
  'payments.schedules': { columns: ['account_id', 'channels', 'company_id', 'contact_id', 'count', 'created_at', 'current_tax_rule', 'deleted_at', 'due_days', 'ends_on', 'every', 'id', 'interval', 'issued_invoice_ids', 'lines', 'name', 'payment_method_id', 'starts_on', 'sub_account_id', 'time_zone', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.sequences': { columns: ['account_id', 'kind', 'last', 'sub_account_id'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.settings': { columns: ['account_id', 'automatic_tax', 'automatic_tax_on_delivery', 'checkout_theme', 'deleted_at', 'guest_checkout', 'id', 'invoicing', 'late_fee_after_days', 'late_fee_currency', 'late_fee_micros', 'manual_methods', 'manual_release_days', 'methods', 'prices_include_tax', 'product_reviews', 'reminder_days', 'reminders_since', 'retry_days', 'retry_then_cancel', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. The days an order placed to be paid by cash, cheque or bank transfer holds its stock while unpaid (manual_release_days, payments 0081, 1 to 365 by its CHECK) are the Sub-account\'s own setting, changed by payments.manual-methods.update under the settings right; it moves no money and no payment\'s status. The checkout theme (checkout_theme, payments 0089, a JSON object by its CHECK, only the parts set) is how the Sub-account\'s hosted pages look beside its Brand\'s: two six-digit hex colours, a logo\'s https address and the pay button\'s words, written only by payments.checkout-theme.update under the settings right and read by the hosted pages\' tools to draw them; it holds no amount, status or provider\'s word, decides nothing about money, and no definer reads it. When the reminder days were last set (reminders_since, payments 0115) is written by payments.settings.update beside them and only keeps days already past from being reminded; it holds no money and no status, and no definer reads it. Whether automatic tax also counts on the delivery (automatic_tax_on_delivery, payments 0149) is the Sub-account\'s own setting, changed by payments.settings.update under the settings right; it changes what later checkouts ask, moves no money itself, and no definer reads it' },
  'payments.shipping_rates': { columns: ['account_id', 'active', 'amount_micros', 'city', 'countries', 'created_at', 'currency', 'cutoff', 'days', 'deleted_at', 'free_above_micros', 'id', 'kind', 'label', 'postal_codes', 'region', 'steps', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'payments.subscriptions': {
    columns: ['account_id', 'cancel_at_period_end', 'checkout_id', 'contact_id', 'coupon_code', 'coupon_from', 'coupon_off_micros', 'created_at', 'created_told_at', 'current_period_end', 'deleted_at', 'failed_at', 'id', 'keeps_days', 'move_token', 'moved_to_id', 'next_try_at', 'notice_message_id', 'paid_up', 'paused_at', 'payment_account_id', 'payment_method_id', 'period_anchor', 'price_id', 'quantity', 'renewals', 'resumes_on', 'retry_count', 'retrying', 'scheduled_price_id', 'scheduled_quantity', 'starts_at', 'status', 'sub_account_id', 'tax_basis', 'terms', 'unit_amount_micros', 'version'],
    why: "the Sub-account's own payments setup and records, written by Payments' tools under row-level security; money moves only on the provider's word. A renewal's count, its retries and when it failed (renewals, retry_count, failed_at, payments 0022) are written with the status and current_period_end its outcome sets. The checkout a subscription started from and the instant its periods count from (checkout_id, period_anchor, payments 0031) are written when it starts, and the anchor again when a price change moves it to another interval; neither holds money, a price or a status, and no definer reads either to decide one. The renewal its coupon counts from (coupon_from, payments 0032) is written with coupon_code; it changes which charges a coupon comes off, never an amount by itself, and no definer reads it. A price switch asked for at the period's end (scheduled_price_id, scheduled_quantity, payments 0041) holds no amount or status: the renewal applies it and charges the price row's amount tax_basis (payments 0051) is the tax basis a subscription keeps from its start (the buyer's place, the Contact's address then, tax inside or on top, the last rate), written by Payments' charge path through saleTax's startBasis and chargeBasis. starts_at (payments 0075) is the day a subscription made to bill later starts billing: the app role may only INSERT it, once, when the subscription is started, and never UPDATE it; no definer reads it to decide money. paid_up (payments 0077) is what a subscription's current period is paid up to after a change of price in it (the period's end and what a period costs at the dearest price paid for), written with the invoice for the difference so a change down and up again in the same period asks for nothing twice; it holds no money moved (the difference is that invoice and its payment), the app role may only UPDATE it, and no definer reads it to decide money When it was told that it started (created_told_at, payments 0091) is set once, by subscriptionCreated, the one writer of payments.subscription.created, only where it is still empty, so the event is raised once per subscription; it holds no money, price or status, and no definer reads it. The unit amount it was bought at (unit_amount_micros, payments 0096: a variant's price) is written when a checkout or an upsell starts it and cleared by a change of its price; Payments' own charge path renews at it, the money moving only on the provider's word as for any charge, and no definer reads it. Its share of an amount-off coupon a checkout split between its lines (coupon_off_micros, payments 0097) is written when the checkout starts it and dropped when its coupon changes; Payments' own charge path takes it off its renewals in place of the coupon's whole amount, and no definer reads it. When it was paused (paused_at, payments 0102) is written with the pause and cleared by the resume, which gives a free trial the days it lost and moves starts_at with it; no definer reads it. Whether a pause holds the paid days left (keeps_days, payments 0105) is written with the pause and cleared once the subscription has gone on; it moves the day the next renewal is due, never an amount, and no definer reads it. When a past-due subscription is tried again (next_try_at, payments 0143) is written with a failed try or with the message that tells the customer the day; it moves that day, never an amount, a trigger empties it once the failure it was set for is over, and no definer reads it. The message that told the customer the day of a late charge (notice_message_id, payments 0144) is written with that day; one that came back holds the charge back, a trigger empties it once that charge is made, and no definer reads it. terms (payments 0150) is the price, currency, rhythm and number of payments the sale was agreed at, written with the subscription and emptied when it moves to another price; it holds no amount or status, and no definer reads it.",
  },
  'payments.tax_rates': { columns: ['account_id', 'city', 'country', 'created_at', 'deleted_at', 'id', 'label', 'on_delivery', 'product_ids', 'rate_bps', 'rate_ppm', 'region', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word. Whether a rate also counts on the delivery (on_delivery, payments 0149) is set by payments.taxes.create and payments.settings.update like the rate itself; it changes what later checkouts ask, moves no money itself, and no definer reads it' },
  'payments.variants': { columns: ['account_id', 'created_at', 'currency', 'deleted_at', 'id', 'image_url', 'options', 'price_micros', 'product_id', 'sku', 'stock', 'sub_account_id', 'version'], why: 'the Sub-account\'s own payments setup and records, written by Payments\' tools under row-level security; money moves only on the provider\'s word' },
  'phone.objects': { columns: ['account_id', 'created_at', 'data', 'deleted_at', 'id', 'key', 'kind', 'sub_account_id', 'version'], why: 'the phone system\'s own objects of the Sub-account; a number moves between Sub-accounts only through phone.move_number' },
  'public.account_state': { columns: ['account_id', 'closed_at', 'handovers_locked', 'purge_at', 'version'], why: 'the Account\'s shown close and purge dates and handover lock; the close and the purge read accounts.closed_at, which only account_set_closed writes' },
  'public.accounts': { columns: ['currency', 'name'], why: 'the Account\'s name, and the currency its sign-up chose (account 0073), set once by accounts.signup.verify: clients.create makes a Sub-account in it when none is named; it moves no money, holds no status, and changes no Sub-account made before' },
  'public.client_plans': { columns: ['account_id', 'approve_signups', 'brand_id', 'contacts_limit', 'coupons', 'created_at', 'deleted_at', 'id', 'interval', 'modules', 'name', 'per_seat', 'price', 'seats', 'setup_fee', 'snapshot_id', 'trial_days', 'version'], why: 'the Account\'s own Client plans and their prices, set by its staff' },
  'public.client_settings': { columns: ['account_id', 'address', 'contact', 'country', 'currency', 'logo_file_id', 'paused_at', 'sub_account_id', 'tags', 'time_zone', 'version'], why: 'the client\'s settings row; the pause the roles check enforces is sub_accounts.paused_at, written only by account_set_paused, its locked settings only by account_set_client_locked and its module switches only by account_set_client_features; contact (account 0050) is the Sub-account\'s contact details (phone, website, email, whom to ask for), which nothing reads for money, Plan, status, ownership or purge, and from which nobody is invited or emailed' },
  'public.handovers': { columns: ['version'], why: 'a handover\'s version alone; its status moves only through account_handover_status' },
  'public.plan_signups': { columns: ['account_id', 'business_name', 'checkout_id', 'checkout_plan_version', 'client_plan_id', 'coupon_code', 'email', 'id', 'opened_from', 'paid_period_end', 'payment_account_id', 'set_up_at', 'snapshot_id', 'time_zone', 'version'], why: 'a sign-up\'s own details and the insert-only plan revision checked by account_signup_capture_terms; that it was paid is the provider\'s signed event\'s, through account_signup_paid. When the period it paid for ends is kept from that same event (account 0079); it dates the client\'s own subscription and moves no money' },
  'public.plan_subscriptions': {
    columns: ['account_id', 'cancel_at', 'client_plan_id', 'coupon', 'created_at', 'current_period_end', 'id', 'override_price', 'payment_account_id', 'price', 'restart_checkout_url', 'restart_from_id', 'restart_origin_id', 'restart_page_check_at', 'restart_page_id', 'restart_pause_id', 'restart_quote', 'seats', 'seats_at_renewal', 'signup_checkout_id', 'status', 'sub_account_id', 'version'],
    why: 'the Account\'s own subscriptions with its clients, which its staff manage. The paid sign-up\'s checkout one was made from is inserted with it once and never updated (account 0041); the provider\'s own id of it is the provider\'s word, kept so by (f). The restart lineage and provider checkout URL are inserted together, once, to reuse a pending checkout after a repeated request (account 0058). The original provider page identifier, expiry probe time and quoted terms can be inserted only with the subscription (account 0059, 0061)',
  },
  'public.platform_objects': { columns: ['updated_at'], why: 'a platform object\'s updated_at alone, kept for row locks; every row is written through its definers (platform 0044 and 0045)' },
  'public.rebilling_settings': { columns: ['account_id', 'currency', 'id', 'item', 'markup_bps', 'rebill', 'target_id', 'target_kind', 'version'], why: 'the Account\'s own markup for rebilling its clients' },
  'public.records': { columns: ['account_id', 'created_at', 'deleted_at', 'id', 'kind', 'sub_account_id', 'version'], why: 'the Record identity table; a Record\'s trash time is the database\'s (trash_clock, db 0041)' },
  'public.resale_prices': { columns: ['account_id', 'brand_id', 'deleted_at', 'id', 'interval', 'price', 'product_key', 'title', 'version'], why: 'the Account\'s own selling prices to its clients, and a resold marketplace app\'s title (account 0034)' },
  'public.resale_subscriptions': {
    columns: ['account_id', 'cancel_at', 'checkout_id', 'created_at', 'current_period_end', 'id', 'next_price', 'payment_account_id', 'price', 'product_key', 'status', 'sub_account_id', 'version'],
    why: 'the Account\'s own resale subscriptions with its clients; what the platform charges the Account comes from the provider\'s event through billing.issue_resale. The Payment account that took one is inserted once by reselling.subscribe and never updated (account 0040, kept so by (f)). When the paid period ends is kept from the provider\'s signed payments (account 0079); it dates a cancel and moves no money',
  },
  'public.snapshot_purchases': { columns: ['account_id', 'created_at', 'id', 'link_token', 'payment_id', 'row_version', 'seller_account_id', 'snapshot_id', 'status'], why: 'the buyer\'s own record of a purchase; a priced Snapshot is given only once the seller\'s ledger holds it paid' },
  'public.snapshot_share_links': { columns: ['account_id', 'created_at', 'expires_at', 'id', 'price', 'protected', 'row_version', 'snapshot_id', 'status', 'token', 'version'], why: 'the seller\'s own share links and prices' },
  'public.sub_accounts': { columns: ['name'], why: 'a Sub-account\'s name; its Brand is set only by account_set_client_brand, and it is made, paused and trashed only through definers' },
  'public.users': { columns: ['name'], why: 'a User\'s name; reach, removal and Roles go through the staff_* definers' },
  'wallet.alert_setting': { columns: ['account_id', 'currency', 'id', 'level', 'sub_account_id', 'version'], why: 'the Wallet\'s own alert level' },
  'wallet.cap': { columns: ['account_id', 'client_currency', 'client_topups_per_day', 'currency', 'daily', 'id', 'monthly', 'sub_account_id', 'version'], why: 'the Wallet\'s own spending caps, set by staff who may manage it' },
  'wallet.usage_export': { columns: ['account_id', 'created_at', 'csv', 'from_day', 'id', 'principal_id', 'principal_kind', 'row_count', 'sub_account_id', 'to_day'], why: 'a usage export\'s own file' },
};

const OPEN_WRITABLE: Readonly<Record<string, string>> = {
};

const TIME_ARGUMENTS: Readonly<Record<string, string>> = {
  'payments.payment_dispute_set(uuid,text,bigint,text,text,timestamp with time zone,text)': 'until when the provider lets the business answer a dispute, from its signed event',
  'cloud_partners(timestamp with time zone,timestamp with time zone,uuid,uuid,integer)': 'the interval filters partner events and commission totals only. No dates are written',
  'cloud_signups(uuid,timestamp with time zone,integer)': 'the date filters unfinished sign-ups only, never past the last 30 days. No dates are written',
  'account_set_closed(timestamp with time zone)': 'only whether to close or reopen; the time written is now()',
  'calendars_users_busy_elsewhere(uuid[],timestamp with time zone,timestamp with time zone)': 'the range it reads, written nowhere',
  'calendars_recheck_clashes_elsewhere(uuid[],timestamp with time zone,timestamp with time zone)': "the range picks the Sub-accounts whose job is brought forward and is written nowhere; the time written is the database's now()",
  'calendars_recheck_clashes_trashing(uuid[],timestamp with time zone,timestamp with time zone)': "the range picks the Sub-accounts whose job is marked and brought forward and is written nowhere; the time written is the database's now()",
  'engine.schedule_event(text,text,text,uuid,jsonb,timestamp with time zone,text)': 'when the module\'s own event is due, which the module chooses',
  'engine.enrol_event(uuid,uuid,uuid,uuid,date,text,jsonb,timestamp with time zone)': "when the Enrollment's cause happened: the tenant's caused_at, which only the engine sets, from its own event and step rows (no request carries it); it dates held work and picks the billing period of the Activity entries it causes, and NULL falls back to the work's own time (engine 0052)",
  'engine.move_enrollments(uuid[],text,timestamp with time zone)': "when the reply, goal or approval that moves the Enrollments happened: the tenant's caused_at, which only the engine sets, from its own event and step rows (no request carries it); it dates held work and picks the billing period of the Activity entries it causes, and NULL falls back to the work's own time (engine 0053)",
  'engine.follow_enrollment(uuid,uuid[],text,timestamp with time zone)': "when the moved appointment or changed date that opens the Enrollment again happened: the tenant's caused_at, which only the engine sets, from its own event and step rows (no request carries it); only the platform's own job or the workflow itself may call it; it dates held work and picks the billing period of the Activity entries it causes, and NULL falls back to the work's own time (engine 0059)",
  'engine.step_complete(uuid,bigint,smallint,smallint,jsonb,smallint,smallint,double precision,double precision,timestamp with time zone)': 'the engine\'s own claim time, from the workflow principal alone',
  'engine.step_complete(uuid,bigint,smallint,smallint,jsonb,smallint,smallint,double precision,double precision,timestamp with time zone,jsonb)': 'the engine\'s own claim time, from the workflow principal alone',
  'tenancy.operator_access_put(uuid,text,uuid[],timestamp with time zone,boolean)': 'an approval\'s end, refused unless it is in the future and within 72 hours on the database\'s clock',
  'tenancy.public_token_add(text,text,timestamp with time zone,boolean)': 'a token\'s chosen expiry, refused unless in the future on the database\'s clock',
  'tenancy.purge_trash(timestamp with time zone,integer)': 'a bound the database\'s own 90 days overrule (least of the two)',
};

const OPEN_TIME_ARGUMENTS: Readonly<Record<string, string>> = {};

async function ruleABreaks(q: pg.Pool | pg.PoolClient = db): Promise<string[]> {
  const unchecked = (await appDefiners(q)).filter((d) => !d.checks).map((d) => d.fn.fn);
  return unchecked.filter((fn) => !(fn in NO_RIGHT_NEEDED) && !(fn in OPEN_NO_RIGHT));
}

async function withProbeDefiner<T>(name: string, body: string, see: (client: pg.PoolClient, fn: string) => Promise<T>): Promise<T> {
  const client = await db.connect();
  try {
    await client.query('BEGIN');
    await client.query(`CREATE FUNCTION public.${name}(p_types text[]) RETURNS text
      LANGUAGE plpgsql
      SECURITY DEFINER
      SET search_path = pg_catalog, pg_temp
      AS $body$${body}$body$`);
    await client.query(`REVOKE ALL ON FUNCTION public.${name}(text[]) FROM PUBLIC`);
    await client.query(`GRANT EXECUTE ON FUNCTION public.${name}(text[]) TO ${APP_ROLE}`);
    const { rows } = await client.query<{ fn: string }>(`SELECT $1::regprocedure::text AS fn`, [`public.${name}(text[])`]);
    return await see(client, rows[0]?.fn ?? `public.${name}(text[])`);
  } finally {
    await client.query('ROLLBACK');
    client.release();
  }
}

describe('SECURITY DEFINER functions', () => {
  it("(a) every definer the app role calls checks the caller's right or the provider's or platform's principal, or is listed with why", async () => {
    expect(await ruleABreaks()).toEqual([]);
  });

  it("(a) names a definer whose only principal check is outbox_reserved_refusal, which compares the kind it is handed, not its caller's", async () => {
    const reservationOnly = `
    DECLARE
      t tenancy.tenant := tenancy.current();
    BEGIN
      RETURN public.outbox_reserved_refusal(t.principal_kind, p_types);
    END
    `;
    const seen = await withProbeDefiner('definer_guard_probe_reservation_only', reservationOnly, async (client, fn) => ({
      fn,
      refusal: (await functions(client)).some((f) => f.name === 'outbox_reserved_refusal'),
      found: (await appDefiners(client)).find((d) => d.fn.fn === fn),
      breaks: await ruleABreaks(client),
    }));
    expect(seen.refusal).toBe(true);
    expect(seen.found?.checks).toBe(false);
    expect(seen.breaks).toContain(seen.fn);
    expect((await functions()).some((f) => f.fn === seen.fn)).toBe(false);
  });

  it("a definer that compares tenancy.principal_kind() with 'system' still requires a principal under (a)", async () => {
    const ownKind = `
    BEGIN
      IF tenancy.principal_kind() IS DISTINCT FROM 'system' THEN
        RAISE EXCEPTION 'only the platform''s own jobs' USING ERRCODE = 'insufficient_privilege';
      END IF;
      RETURN public.outbox_reserved_refusal(tenancy.principal_kind(), p_types);
    END
    `;
    const seen = await withProbeDefiner('definer_guard_probe_own_kind', ownKind, async (client, fn) => ({
      fn,
      found: (await appDefiners(client)).find((d) => d.fn.fn === fn),
      breaks: await ruleABreaks(client),
    }));
    expect(seen.found?.checks).toBe(true);
    expect(seen.breaks).not.toContain(seen.fn);
  });

  for (const [fn, why] of Object.entries(OPEN_NO_RIGHT)) {
    it.fails(`BUG: ${fn} checks no caller right: ${why}`, async () => {
      const found = (await appDefiners()).find((d) => d.fn.fn === fn);
      expect(found === undefined || found.checks).toBe(true);
    });
  }

  it('(c) no definer takes a timestamptz argument unless it is listed with why', async () => {
    const timed = (await functions()).filter((f) => f.definer && /timestamp with time zone/.test(f.args)).map((f) => f.fn);
    expect(timed.filter((fn) => !(fn in TIME_ARGUMENTS) && !(fn in OPEN_TIME_ARGUMENTS))).toEqual([]);
  });

  for (const [fn, why] of Object.entries(OPEN_TIME_ARGUMENTS)) {
    it.fails(`BUG: ${fn} takes a time it writes from its caller: ${why}`, async () => {
      const timed = (await functions()).filter((f) => f.definer && /timestamp with time zone/.test(f.args)).map((f) => f.fn);
      expect(timed).not.toContain(fn);
    });
  }
});

async function writableColumns(): Promise<Map<string, Set<string>>> {
  const { rows } = await db.query<{ t: string; c: string }>(
    `SELECT DISTINCT table_schema || '.' || table_name AS t, column_name AS c FROM information_schema.column_privileges
      WHERE grantee = $1 AND privilege_type IN ('INSERT', 'UPDATE') ORDER BY 1, 2`,
    [APP_ROLE],
  );
  const out = new Map<string, Set<string>>();
  for (const { t, c } of rows) {
    if (!FAMILY_TABLES.some((re) => re.test(t))) continue;
    const columns = out.get(t) ?? new Set<string>();
    columns.add(c);
    out.set(t, columns);
  }
  return out;
}

describe("the app role's writes on money, Plan, status, ownership and purge tables", () => {
  it('(b) every column it may INSERT or UPDATE there is listed with why', async () => {
    const unlisted: string[] = [];
    for (const [table, columns] of await writableColumns()) {
      for (const c of columns) if (!WRITABLE[table]?.columns.includes(c) && !(`${table}.${c}` in OPEN_WRITABLE)) unlisted.push(`${table}.${c}`);
    }
    expect(unlisted).toEqual([]);
  });

  it('keeps restart lineage and checkout details immutable, and the current pause marker database-owned', async () => {
    const columns = ['restart_checkout_url', 'restart_from_id', 'restart_origin_id', 'restart_page_check_at', 'restart_page_id', 'restart_pause_id', 'restart_quote'];
    const result = await db.query<{ name: string; insert: boolean; update: boolean }>(
      `SELECT name, has_column_privilege($1, 'public.plan_subscriptions', name, 'INSERT') AS insert,
        has_column_privilege($1, 'public.plan_subscriptions', name, 'UPDATE') AS update
       FROM unnest($2::text[]) AS name ORDER BY name`, [APP_ROLE, columns],
    );
    expect(result.rows).toEqual(columns.map(name => ({ name, insert: true, update: false })));
    const pause = await db.query(
      `SELECT has_column_privilege($1, 'public.client_settings', 'plan_pause_subscription_id', 'INSERT') AS insert,
              has_column_privilege($1, 'public.client_settings', 'plan_pause_subscription_id', 'UPDATE') AS update`, [APP_ROLE],
    );
    expect(pause.rows).toEqual([{ insert: false, update: false }]);
    const activation = await db.query(
      `SELECT has_column_privilege($1, 'public.plan_subscriptions', 'restart_activation_event', 'INSERT') AS insert,
              has_column_privilege($1, 'public.plan_subscriptions', 'restart_activation_event', 'UPDATE') AS update`, [APP_ROLE],
    );
    expect(activation.rows).toEqual([{ insert: false, update: false }]);
    const intent = await db.query<{ read: boolean; write: boolean; update: boolean; remove: boolean }>(
      `SELECT has_any_column_privilege($1, 'public.client_plan_restart_quotes', 'SELECT') AS read,
              has_any_column_privilege($1, 'public.client_plan_restart_quotes', 'INSERT') AS write,
              has_any_column_privilege($1, 'public.client_plan_restart_quotes', 'UPDATE') AS update,
              has_table_privilege($1, 'public.client_plan_restart_quotes', 'DELETE') AS remove`, [APP_ROLE],
    );
    expect(intent.rows).toEqual([{ read: false, write: false, update: false, remove: false }]);
  });

  it('the app role writes no column of public.platform_objects but updated_at', async () => {
    expect([...((await writableColumns()).get('public.platform_objects') ?? [])].sort()).toEqual(['updated_at']);
  });

  for (const [column, why] of Object.entries(OPEN_WRITABLE)) {
    it.fails(`BUG: the app role writes ${column}: ${why}`, async () => {
      const [schema = '', table = '', name = ''] = column.split('.');
      expect((await writableColumns()).get(`${schema}.${table}`)?.has(name) ?? false).toBe(false);
    });
  }
});

const ACCOUNT_SCOPE = [
  /\(\s*SELECT tenancy\.sub_account_id\(\) AS sub_account_id\)\s+IS NULL/,
  /\btenancy\.sub_account_id\(\)\s+IS NULL/,
  /\bsecrets\.in_scope\(/,
  /\bactivity_entry_writable\(/,
  /\btool_operation_in_scope\(/,
];

const ACCOUNT_SCOPE_NOT_NEEDED: Readonly<Record<string, string>> = {
  'public.sub_accounts': 'a row is a Sub-account itself: its own session renames it (clients.update), held to its own id by sub_account_ids; it is made, paused and trashed only through definers',
  'public.platform_notification_reads': "a User's own read mark of their own Account-level Notification, held by the policies to the caller's Account, the caller's User and a Notification of that User with no Sub-account, from any session (platform 0063)",
  'public.activity_log_lines': "an Account-level object's line written on a Sub-account session's own entry, which the trigger activity_log_lines_account_level_here holds it to (outbox migrations 0012, 0013)",
};

interface PolicyRow {
  name: string;
  cmd: string;
  permissive: boolean;
  qual: string | null;
  with_check: string | null;
}

interface AccountTable {
  t: string;
  place: boolean;
  ins: boolean;
  upd: boolean;
  del: boolean;
  moves: boolean;
  policies: PolicyRow[];
}

async function accountTables(): Promise<AccountTable[]> {
  const { rows } = await db.query<AccountTable>(
    `SELECT format('%s.%s', n.nspname, c.relname) AS t,
            EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'sub_account_id' AND NOT a.attisdropped) AS place,
            has_any_column_privilege($1, c.oid, 'INSERT') AS ins, has_any_column_privilege($1, c.oid, 'UPDATE') AS upd,
            has_table_privilege($1, c.oid, 'DELETE') AS del,
            EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'sub_account_id' AND NOT a.attisdropped
                      AND has_column_privilege($1, c.oid, a.attnum, 'UPDATE')) AS moves,
            coalesce((SELECT json_agg(json_build_object('name', p.polname, 'cmd', p.polcmd, 'permissive', p.polpermissive,
                        'qual', pg_get_expr(p.polqual, p.polrelid), 'with_check', pg_get_expr(p.polwithcheck, p.polrelid)))
                        FROM pg_policy p WHERE p.polrelid = c.oid AND (0 = ANY (p.polroles) OR (SELECT oid FROM pg_roles WHERE rolname = $1) = ANY (p.polroles))), '[]') AS policies
       FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
      WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
        AND EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'account_id' AND NOT a.attisdropped)
        AND NOT EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'sub_account_id' AND a.attnotnull AND NOT a.attisdropped)
      ORDER BY 1`,
    [APP_ROLE],
  );
  return rows;
}

function openWrites(table: AccountTable): string[] {
  const holds = (expr: string | null) => expr !== null && ACCOUNT_SCOPE.some((re) => re.test(expr));
  const open: string[] = [];
  const check = (command: string, cmd: string, exprs: (p: PolicyRow) => (string | null)[]) => {
    const applies = table.policies.filter((p) => p.cmd === cmd || p.cmd === '*');
    const permissive = applies.filter((p) => p.permissive);
    const restricted = applies.some((p) => !p.permissive && exprs(p).every(holds));
    if (permissive.length > 0 && !restricted && !permissive.every((p) => exprs(p).every(holds))) open.push(command);
  };
  if (table.ins) check('INSERT', 'a', (p) => [p.with_check ?? p.qual]);
  if (table.upd) check('UPDATE', 'w', (p) => (table.moves ? [p.with_check ?? p.qual, p.qual] : [p.with_check ?? p.qual]));
  if (table.del) check('DELETE', 'd', (p) => [p.qual]);
  return open;
}

describe("the app role's writes of an Account's own rows", () => {
  it('(d) each policy that lets it write an Account-level row holds Account scope, or the table is listed with why', async () => {
    const open = (await accountTables())
      .filter((t) => !(t.t in ACCOUNT_SCOPE_NOT_NEEDED))
      .flatMap((t) => openWrites(t).map((command) => `${t.t} ${command}`));
    expect(open).toEqual([]);
  });

  it('(d) a table listed as needing no Account scope still exists', async () => {
    const tables = new Set((await accountTables()).map((t) => t.t));
    expect(Object.keys(ACCOUNT_SCOPE_NOT_NEEDED).filter((t) => !tables.has(t))).toEqual([]);
  });
});

const RESERVED = 'reserved';
const ROOT = fileURLToPath(new URL('../../../../', import.meta.url));
const READS_EVENTS = /\b(outbox_events|outbox_receipts|applyOnce|apply_once|SnapshotRelay|OutboxEvent|BusinessEvent)\b/;

const EVENT_CONSUMERS: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  'crates/engine/src/lib.rs': {
    '*': "relays every event to the engine's enrol (crates/engine), which enrols the event's own place's workflows, each with its publisher's Role; the worker reads no event's type itself",
  },
  'crates/account/src/plan_setup.rs': {
    'client-plans.signup.paid': RESERVED,
    'client-plans.signup.retried': "an Admin's retry in the event's own Account; the set-up it runs checks on the database that the sign-up is paid and not set up yet, and the load after it takes the Snapshot of that sign-up's own plan",
  },
  'crates/app-backends/src/tools/functions.rs': { none: "names outbox_events among a tool's tables only; it raises its own events and reads no business event" },
  'crates/billing/src/activity.rs': { none: "counts the Account's own Activity log entries, not business events" },
  'crates/consent/src/erasures.rs': { 'contacts.erased': RESERVED },
  'crates/links/src/tools.rs': { none: "names outbox_events among a tool's tables only, for the opening event (links.link.opened) it raises itself; it reads no business event" },
  'crates/platform/src/access/webhooks.rs': { '*': "delivers to the event's own Sub-account's webhook subscriptions what happened there" },
  'crates/platform/src/notifications/worker.rs': {
    '*': "Notifications and Needs attention items in the event's own place, to its own Account's active Users",
    'apps.uninstalled': "tells a developer App of the event's own Account, at the address that Account registered for it",
    'auth.password-reset.requested': "a visitor's ask on a Brand's host; the email goes only to the User that Brand allows, with a link signed for that host alone",
    'users.invited': "the email goes only while the invitation the event names still waits in the event's own Account",
    'handovers.started': "the emailed link goes only to the address the open offer names",
    'handovers.link.asked': "the emailed link goes only to the address the open offer names, whoever asks for it again",
    'contacts.erased': RESERVED,
  },
  'crates/platform/src/notifications/attention.rs': { none: "names outbox_events among a tool's tables only, for the event needs-attention.dismiss raises itself; it reads no business event" },
  'crates/platform/src/notifications/welcome.rs': {
    'accounts.created': "the welcome email goes at most once per Account (a once-key in outbox_receipts), only for an Account that account_creations records as made by sign-up, and only to the confirmed User of that Account the event names",
    'auth.email.confirmed': "the welcome email goes at most once per Account (a once-key in outbox_receipts), only for an Account that account_creations records as made by sign-up, and only to the confirmed User of that Account the event names",
  },
  'crates/reporting/src/facts.rs': { '*': "facts of the event's own place, which its tenant changes by acting itself" },
  'crates/snapshots/src/purchases.rs': { 'payments.account-sale.paid': RESERVED },
  'crates/tasks/src/tools/tasks.rs': { none: "names outbox_events among a tool's tables only; a reminder is the engine's due event, not a business event" },
  'crates/wallet/src/expiry.rs': {
    'usage.recorded': "not reserved, as in follower.rs; only looks whether one of the Account's own still waits for the follower, so one that shouldn't be there can only put off the expiry of free credit, never take or give money",
    'usage.tokens.recorded': "not reserved either: every module's usage counted in tokens; the same look, which can only put the expiry off, never take or give money",
  },
  'crates/wallet/src/follower.rs': {
    'usage.recorded': "raised by every module's tool in the tenant's own transaction; charged to the event's own Sub-account under the producer's key",
  },
  'crates/engine/src/queue.rs': { '*': "enrols the event's own place's workflows, each with its publisher's Role" },
  'crates/engine/src/triggers.rs': {
    '*': "enrols the event's own place's workflows, each with its publisher's Role",
    'calendars.booking.created': RESERVED,
    'calendars.booking.payment-paid': RESERVED,
    'payments.receipt.due': RESERVED,
    'payments.document.due': RESERVED,
    'payments.subscription.created': RESERVED,
    'contacts.erased': RESERVED,
  },
  'crates/live/src/feed.rs': { none: "publishes change notices only (kind, id, version), each to its own Sub-account's feed; a business event's type is never read" },
  'crates/base/seams/src/live.rs': { none: 'keeps change notices only and leaves every business event out' },
  'crates/search/src/feed.rs': { '*': "indexes the event's own place's Records" },
  'crates/base/core/src/outbox.rs': { none: 'appends the events of a tool in its tenant transaction' },
  'crates/base/front/src/signals.rs': { none: 'reads only how long the oldest event the engine has not taken waits' },
  'crates/base/kit/src/lib.rs': { none: 'exports the outbox interfaces' },
  'crates/engine/src/hooks.rs': { none: 'adjusts event timestamps in the test harness' },
  'crates/sites/src/tools/moderation.rs': { none: 'sites.abuse.report names outbox_events to raise a report and reads no business event' },
  'crates/sites/src/tools/projects.rs': { none: 'raises sites.trash.emptied for Sites whose time in the trash is over, and looks only whether it did so within the day' },
  'packages/platform/engine/src/engine.ts': { none: 'declares the test harness interface for enrolling events' },
};

function sources(dir: string): string[] {
  const out: string[] = [];
  let entries;
  try {
    entries = readdirSync(path.join(ROOT, dir), { withFileTypes: true });
  } catch {
    return out;
  }
  for (const entry of entries) {
    const rel = `${dir}/${entry.name}`;
    if (entry.isDirectory() && entry.name !== 'node_modules') out.push(...sources(rel));
    else if (entry.isFile() && (entry.name.endsWith('.rs') || (entry.name.endsWith('.ts') && !entry.name.endsWith('.d.ts')))) out.push(rel);
  }
  return out;
}

function eventReaders(): string[] {
  const roots = [
    'crates',
    ...['packages/modules', 'packages/platform'].flatMap((group) => readdirSync(path.join(ROOT, group)).map((name) => `${group}/${name}/src`)),
    ...readdirSync(path.join(ROOT, 'apps')).map((name) => `apps/${name}/src`),
  ].filter((dir) => dir !== 'packages/platform/outbox/src');
  return roots
    .flatMap(sources)
    .filter((file) => !file.startsWith('crates/base/kit/src/outbox/'))
    .filter((file) => READS_EVENTS.test(readFileSync(path.join(ROOT, file), 'utf8')))
    .sort();
}

describe('platform jobs that trust business events', () => {
  it('(e) every module that reads business events from the outbox says, for each type it trusts, whether it is reserved', () => {
    expect(eventReaders()).toEqual(Object.keys(EVENT_CONSUMERS).sort());
  });

  it('(e) a type a job trusts as reserved is reserved in outbox_reserved_events, and every reserved type has its job', async () => {
    const { rows } = await db.query<{ event_type: string }>('SELECT event_type FROM outbox_reserved_events ORDER BY 1');
    const declared = Object.values(EVENT_CONSUMERS).flatMap((types) => Object.entries(types).filter(([, why]) => why === RESERVED).map(([type]) => type));
    expect(rows.map((r) => r.event_type)).toEqual([...new Set(declared)].sort());
  });
});

const PROVIDERS_WORD: Readonly<Record<string, string>> = {
  'payments.accounts.status': 'payableOn and payments.account_sale_sold trust ready; only payments.account_status_set, for the signed account.updated, sets it (payments 0017)',
  'payments.accounts.losses_carried_by': "who carries the account's negative balances, which rebilling requires be the provider; the signed account.updated says it",
  'payments.accounts.provider_account_id': 'the provider account the provider readied, where the charges of a ready Payment account land; the connect takes it from the provider',
  'payments.accounts.provider': 'the provider whose account it is and whose signed events ready it',
  'public.email_events.type': "what the provider (or the recipient's unsubscribe) said happened to an email; a complaint, bounce or unsubscribe keeps the address from being mailed and from the retention run (email 0020, 0021)",
  'public.email_events.at': 'when the provider says it happened, which the retention run counts its days from (email 0020, 0021)',
  'wallet.billing_card.provider_token': "the saved card a client's top-up charges, from the provider's hosted fields (wallet 0012)",
  'wallet.billing_card.payment_account_id': 'the Payment account the card was saved at, which a charge must match (wallet 0012)',
  'public.resale_subscriptions.payment_account_id': "the Payment account a resold product was sold through, whose signed events alone it takes and where its cancel and new price go; set once as its page opens (account 0039, 0040)",
  'public.resale_subscriptions.provider_subscription_id': "the provider's own id of the subscription it runs for a resold product, which its end, new price and resume name and its events are found by; only account_keep_provider_subscription, for the provider's signed event of its own Payment account, sets it, once (account 0041)",
  'public.plan_subscriptions.provider_subscription_id': "the provider's own id of the subscription it runs for a Client plan, which its change, cancel and resume name and its renewals are found by; only account_keep_provider_subscription, for the provider's signed event of its own Payment account, sets it (account 0041)",
  'public.plan_subscriptions.provider_subscription_account_id': 'the Payment account whose provider named that id, so a subscription moved to another account takes that one\'s (account 0041)',
  'public.plan_subscriptions.signup_checkout_id': "the paid sign-up's checkout the provider runs a Client plan subscription under; inserted with it once, never updated, so a plan change keeps it (account 0041)",
};

const OPEN_PROVIDERS_WORD: Readonly<Record<string, string>> = {};

async function updatable(): Promise<Set<string>> {
  const { rows } = await db.query<{ c: string }>(
    `SELECT DISTINCT table_schema || '.' || table_name || '.' || column_name AS c FROM information_schema.column_privileges
      WHERE grantee = $1 AND privilege_type = 'UPDATE'`,
    [APP_ROLE],
  );
  return new Set(rows.map((r) => r.c));
}

describe("a provider's word", () => {
  it('(f) every column listed as a provider\'s word exists, and the app role may not UPDATE it unless it is listed open', async () => {
    const { rows } = await db.query<{ c: string }>(
      `SELECT n.nspname || '.' || c.relname || '.' || a.attname AS c FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE a.attnum > 0 AND NOT a.attisdropped`,
    );
    const columns = new Set(rows.map((r) => r.c));
    expect(Object.keys(PROVIDERS_WORD).filter((c) => !columns.has(c)), 'listed columns that do not exist').toEqual([]);
    const open = await updatable();
    expect(Object.keys(PROVIDERS_WORD).filter((c) => open.has(c) && !(c in OPEN_PROVIDERS_WORD))).toEqual([]);
  });

  for (const [column, why] of Object.entries(OPEN_PROVIDERS_WORD)) {
    it.fails(`BUG: the app role may UPDATE ${column}: ${why}`, async () => {
      expect((await updatable()).has(column)).toBe(false);
    });
  }
});

const EARLIER = 'names the right of the tools it serves by module and action, as definers did before permissions.caller_may_tool (roles 0015)';

const NAMES_ITS_RIGHT: Readonly<Record<string, string>> = {
  'account_create_sub_account(uuid,uuid,text,text,text,text)': EARLIER,
  'account_plan_set_up(uuid)': EARLIER,
  'account_set_client_brand(uuid,uuid)': EARLIER,
  'account_set_client_features(uuid,jsonb)': EARLIER,
  'account_set_client_locked(uuid,text[])': EARLIER,
  'account_set_paused(uuid,boolean)': EARLIER,
  'account_trash_sub_account(uuid,boolean)': EARLIER,
  'email_mailbox_connection_add(uuid,text,text,uuid)': EARLIER,
  'email_mailbox_connection_change(uuid,uuid)': EARLIER,
  'email_sending_connection_add(uuid,text,text,uuid)': EARLIER,
  'payments.account_disconnect(uuid)': EARLIER,
  'payments.card_link_agree(text)': EARLIER,
  'payments.subscription_card_token(uuid)': EARLIER,
  'phone.move_number(uuid,uuid,jsonb)': EARLIER,
  'phone.number_service(uuid,boolean)': EARLIER,
  'platform_credential_put(uuid,text,uuid,uuid,jsonb,boolean,boolean)': EARLIER,
  'platform_invitation_put(uuid,uuid,jsonb,boolean,boolean)': EARLIER,
  'platform_operator_access_decide(uuid,text)': EARLIER,
  'platform_user_object_put(uuid,text,uuid,jsonb,boolean,boolean)': EARLIER,
  'reporting_template_put(uuid,jsonb)': EARLIER,
  'staff_assignment_set(uuid,uuid,text,uuid,boolean)': EARLIER,
  'staff_role_put(uuid,text,text[],boolean,text[],boolean)': EARLIER,
  'tenancy.operator_access_put(uuid,text,uuid[],timestamp with time zone,boolean)': EARLIER,
  'workflows_app_steps_put(jsonb,jsonb,uuid)': EARLIER,
  'workflows_app_steps_restore(text,jsonb,jsonb)': EARLIER,
  'tenancy.caller_may(text,text)': "the app's own question whether the caller may take a right (a workflow's context.mayDo, a Client plan's set-up); it serves no one tool",
};

const namesRight = (src: string): boolean => /\bcaller_may\s*\(/.test(src);

const readsRoleRights = (src: string): boolean => /\bpublic\.roles\b/.test(src) && /\brights\b/.test(src);

const readsCaller = (src: string): boolean => /\btenancy\.(current|principal_kind|principal_id|on_behalf_of)\s*\(/.test(src);

describe('the right a definer asks', () => {
  it("(g) every definer the app role calls asks its tool's own right by the tool's name (caller_may_tool), or is listed with why", async () => {
    const named = (await appDefiners()).filter((d) => namesRight(d.fn.src)).map((d) => d.fn.fn);
    expect(named.filter((fn) => !(fn in NAMES_ITS_RIGHT))).toEqual([]);
  });

  it("(g) no function outside the permissions schema decides its caller's right from the Roles without caller_may", async () => {
    const all = await functions();
    const through = rightCheckers(all, ['caller_may']);
    const deciding = all.filter((f) => !f.fn.startsWith('permissions.') && !f.trigger && readsCaller(f.src) && readsRoleRights(f.src));
    expect(deciding.filter((f) => !through.has(f.name)).map((f) => f.fn)).toEqual([]);
  });
});

describe('who plans a due tool', () => {
  it('(h) every tool engine.due_tools lists names the tools whose calls plan its events (planned_by)', async () => {
    const { rows } = await db.query<{ tool: string }>('SELECT tool FROM engine.due_tools WHERE cardinality(planned_by) = 0 ORDER BY tool');
    expect(rows.map((r) => r.tool)).toEqual([]);
  });
});

const NULL_SAFE_NOT_ANY: Readonly<Record<string, string>> = {
  'activity_log_purge(integer,integer)': "an entry's id against the ids it just selected: neither side is ever NULL",
  'calendars_users_busy_elsewhere(uuid[],timestamp with time zone,timestamp with time zone)': 'it picks busy times outside reach to show as times only, refusing nothing: a NULL leaves a row out, never in',
  'integrations_connection_change(uuid,uuid)': "the NOT covers caller_runs_tool_of's answer, IS NULL, the sealed tenant's principal kind and EXISTS tests, which are never NULL; its = ANY sits inside an EXISTS",
  'staff_user_reach(uuid,text,uuid[])': "it deletes the reach rows outside the reach asked for (roles 0008), and neither side is ever NULL: user_reach.sub_account_id is NOT NULL, and the list is built with WHERE s IS NOT NULL from coalesce(p_sub_account_ids, '{}')",
  'tenancy.move_accept_rows(uuid,uuid,text,uuid)': "it deletes or clears a moved Sub-account's references outside what moved, refusing nothing: a NULL reference points at nothing and stays, and entry ids and the lists they are tested against are never NULL",
};

const OPEN_NOT_ANY: Readonly<Record<string, string>> = {
};

function notAnyTests(src: string): string[] {
  const found: string[] = [];
  const opening = /\bNOT\s*\(/gi;
  for (let m = opening.exec(src); m !== null; m = opening.exec(src)) {
    const start = m.index + m[0].length - 1;
    let depth = 0;
    let end = start;
    for (; end < src.length; end++) {
      if (src[end] === '(') depth++;
      else if (src[end] === ')' && --depth === 0) break;
    }
    const inner = src.slice(start + 1, end);
    if (/=\s*ANY\s*\(/i.test(inner) && !/\bcoalesce\s*\(/i.test(inner)) found.push(inner.replace(/\s+/g, ' ').trim());
  }
  return found;
}

async function notAnyRefusers(): Promise<Map<string, string[]>> {
  const out = new Map<string, string[]>();
  for (const f of await functions()) {
    if (!f.definer && !f.trigger) continue;
    const tests = notAnyTests(f.src);
    if (tests.length > 0) out.set(f.fn, tests);
  }
  return out;
}

describe('refusals that a NULL lets through', () => {
  it('(i) no definer or trigger refuses by NOT (x = ANY (list)) unless it is written IS NOT TRUE or listed with why', async () => {
    const found = [...(await notAnyRefusers())].filter(([fn]) => !(fn in NULL_SAFE_NOT_ANY) && !(fn in OPEN_NOT_ANY)).map(([fn, tests]) => `${fn}: NOT (${tests.join('), NOT (')})`);
    expect(found).toEqual([]);
  });

  for (const [fn, why] of Object.entries(OPEN_NOT_ANY)) {
    it.fails(`BUG: ${fn} refuses by NOT (x = ANY (list)), which a NULL lets through: ${why}`, async () => {
      expect((await notAnyRefusers()).has(fn)).toBe(false);
    });
  }
});
