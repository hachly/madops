-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DO $migration$
DECLARE
  c_dots constant jsonb := '"••••"';
  c_fields constant jsonb := $fields${
    "a2p-brands.update": [["code"]],
    "ad-accounts.connect": [["code"]],
    "ai.own-keys.connect": [["apiKey"]],
    "assistant.dispatch.link": [["code"]],
    "auth.device.sign-in": [["code"]],
    "auth.email-confirmation.complete": [["token"]],
    "auth.first-password.set": [["password"]],
    "auth.invitations.open": [["token"]],
    "auth.mfa.enrol": [["code"], ["passkey"], ["proof"], ["setUp"]],
    "auth.mfa.remove": [["code"], ["password"]],
    "auth.password-reset.complete": [["password"], ["token"]],
    "auth.password-reset.open": [["token"]],
    "auth.sessions.create": [["code"], ["external", "code"], ["handover"], ["passkey"], ["password"]],
    "auth.social.link": [["code"]],
    "auth.sso.connect": [["clientSecret"]],
    "billing.payment-methods.set": [["token"]],
    "billing.plan.change": [["paymentMethodToken"]],
    "billing.subscription.start": [["paymentMethodToken"]],
    "calendars.bookings.cancel": [["code"], ["token"]],
    "calendars.bookings.create": [["linkToken"]],
    "calendars.bookings.reschedule": [["code"], ["token"]],
    "calendars.connections.connect": [["code"]],
    "calendars.slots.list": [["linkToken"], ["token"]],
    "channel-accounts.connect": [["credentials"]],
    "connectors.create": [["apiKey"]],
    "connectors.update": [["apiKey"]],
    "conversations.send": [["code"]],
    "email.preferences.update": [["token"]],
    "email.unsubscribe": [["token"]],
    "imports.sources.connect": [["token"]],
    "mailboxes.connect": [["credentials"]],
    "memberships.certificates.verify": [["token"]],
    "notifications.push.register": [["token"]],
    "own-providers.connect": [["keys"]],
    "payments.account-sales.charge": [["card"]],
    "payments.card-links.confirm": [["card"], ["token"]],
    "payments.card-links.page": [["token"]],
    "payments.cards.save": [["card"]],
    "payments.checkouts.complete": [["card"], ["giftCardCode"]],
    "payments.checkouts.create": [["linkToken"]],
    "payments.checkouts.update": [["code"]],
    "payments.estimate-pages.get": [["token"]],
    "payments.estimates.respond": [["token"]],
    "payments.gift-cards.redeem": [["code"]],
    "payments.invoice-pages.get": [["token"]],
    "payments.invoice-pages.pdf": [["token"]],
    "payments.invoices.pay": [["card"], ["token"]],
    "phone-ports.create": [["accountPin"]],
    "phone.own-numbers.add": [["events", "secret"]],
    "relay-connection.finish": [["code"]],
    "review-sources.connect": [["code"]],
    "sites.editor.close": [["token"]],
    "sites.editor.renew": [["token"]],
    "sites.git.connect": [["code"]],
    "sites.projects.copy": [["shareToken"]],
    "slack.connections.create": [["code"]],
    "snapshots.import": [["token"]],
    "snapshots.purchase": [["card"], ["token"]],
    "snapshots.shared.get": [["token"]],
    "social-accounts.connect": [["code"]],
    "users.owner.invite": [["handover"], ["password"]],
    "users.phone-settings.update": [["forwardTextsCode"]],
    "verified-numbers.verify": [["code"]],
    "wallet.billing-card.set": [["token"]],
    "workflows.credentials.create": [["refresh", "token"], ["secret"]]
  }$fields$;
  v_account uuid;
  v_row record;
  v_field jsonb;
  v_path text[];
  v_was jsonb;
  v_states jsonb[];
BEGIN
  FOR v_account IN SELECT id FROM accounts LOOP
    FOR v_row IN
      SELECT l.entry_id, l.line, l.before, l.after, s.input_at, s.tool
        FROM activity_log_lines l
       CROSS JOIN LATERAL (SELECT CASE l.record_kind WHEN 'approval' THEN '{input}'::text[] ELSE '{data,input}' END AS input_at,
              CASE l.record_kind WHEN 'approval' THEN coalesce(l.after ->> 'tool', l.before ->> 'tool')
                ELSE coalesce(l.after #>> '{data,tool}', l.before #>> '{data,tool}') END AS tool) s
       WHERE l.account_id = v_account AND l.record_kind IN ('approval', 'ai.preview') AND c_fields ? s.tool
    LOOP
      v_states := ARRAY[v_row.before, v_row.after];
      FOR v_field IN SELECT jsonb_array_elements(c_fields -> v_row.tool) LOOP
        v_path := v_row.input_at || ARRAY(SELECT jsonb_array_elements_text(v_field));
        FOR i IN 1..2 LOOP
          v_was := v_states[i] #> v_path;
          IF jsonb_typeof(v_was) <> 'null' AND v_was NOT IN (c_dots, '"[redacted]"') THEN
            v_states[i] := jsonb_set(v_states[i], v_path, c_dots);
            IF v_states[i] #> '{data,words,details}' IS NOT NULL THEN
              v_states[i] := jsonb_set(v_states[i], '{data,words,details}', '[]');
            END IF;
          END IF;
        END LOOP;
      END LOOP;
      IF (v_states[1], v_states[2]) IS DISTINCT FROM (v_row.before, v_row.after) THEN
        UPDATE activity_log_lines SET before = v_states[1], after = v_states[2]
         WHERE account_id = v_account AND entry_id = v_row.entry_id AND line = v_row.line;
      END IF;
    END LOOP;
  END LOOP;

  ALTER TABLE approvals DISABLE TRIGGER approvals_guard;
  FOR v_row IN SELECT a.account_id, a.id, a.tool, a.input FROM approvals a WHERE c_fields ? a.tool LOOP
    v_states := ARRAY[v_row.input];
    FOR v_field IN SELECT jsonb_array_elements(c_fields -> v_row.tool) LOOP
      v_path := ARRAY(SELECT jsonb_array_elements_text(v_field));
      v_was := v_states[1] #> v_path;
      IF jsonb_typeof(v_was) <> 'null' AND v_was NOT IN (c_dots, '"[redacted]"') THEN
        v_states[1] := jsonb_set(v_states[1], v_path, c_dots);
      END IF;
    END LOOP;
    IF v_states[1] IS DISTINCT FROM v_row.input THEN
      UPDATE approvals SET input = v_states[1] WHERE account_id = v_row.account_id AND id = v_row.id;
    END IF;
  END LOOP;
  ALTER TABLE approvals ENABLE TRIGGER approvals_guard;
END
$migration$;
