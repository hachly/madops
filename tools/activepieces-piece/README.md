# piece-madops

The Activepieces piece for madOps. Its actions work on Contacts, Opportunities, messages, notes and
Tasks. **Custom API Call** runs anything else madOps can do. Its triggers start a flow when something
happens in madOps.

Each step calls the madOps API with an API key, as the `madops` CLI does: the same tools, rights,
operation ids and Activity log.

## Install

You need Activepieces 0.82.0 or later, and to be an admin of its platform.

### By name

In Activepieces, go to **Platform Admin, Pieces, Install Piece**. Keep **NPM Registry**, enter
`piece-madops` and a version, such as `1.0.0`, then choose **Install**. "madOps" then appears
in the flow builder's list of pieces.

### From this repository, before a release

```sh
corepack enable && pnpm install
pnpm --filter piece-madops build
cd tools/activepieces-piece && pnpm pack   # makes piece-madops-<version>.tgz
```

In **Install Piece**, choose **Packed Archive (.tgz)** and give that file, with the package's name and
version.

## The connection

| Field | What to enter |
|---|---|
| API Key | A key made in madOps under **Settings, API keys** (`psk_...`). |
| Sub-account ID | Only for a key that reaches several Sub-accounts: the one its calls act in unless a step names another. Leave it empty for a key made for one Sub-account, or for a master key. |

Saving the connection reads who the key is (`session.get`). The piece sends the key only to
`api.chtly.com`, where madOps's API answers, and follows no redirect away from it. If you host madOps
yourself, change `ADDRESS` in `src/api.ts` in your own copy. The key acts with the rights and Sub-accounts given to
it:

- Each action needs the matching right, such as create in Contacts, create in Notes or send in
  Conversations. An error names the right that is missing.
- A trigger needs the Apps right to manage settings, and view in its event's module.
- A master key lists every Sub-account in the steps' Sub-account field. Any other key acts in its own
  Sub-account or the one the connection names.

## Actions

Every action has a **Sub-account** field. It defaults to the connection's Sub-account, or the key's
own.

| Action | madOps tool |
|---|---|
| Create or Update Contact (by email or phone) | `contacts.upsert` |
| Get Contact | `contacts.get` |
| Add Tags (to a Contact) | `records.tags.add` |
| Create Note | `records.notes.create` |
| Create Task | `tasks.create` |
| Create Opportunity | `opportunities.create` |
| Move Opportunity | `opportunities.move` |
| Send Message | `conversations.send` |
| Custom API Call | any tool the key may call |

Pipelines, stages, Calendars and Sub-accounts are loaded from madOps into the dropdowns. Each step's
output is the tool's answer. When a key makes calls faster than madOps allows, the step waits the few
seconds madOps asks for and tries again, up to three times.

- **Send Message** can't be undone. A message the Contact's consent doesn't allow is kept as blocked
  and not sent. The output's `status` and `statusDetail` say which.
- **Date of Birth** and **Expected Close Date** are days, as `YYYY-MM-DD`. A Task's **Due** is a date
  and time.
- **Custom API Call** takes a path, such as `/contacts/get` for the tool `contacts.get`. Read with GET
  and Query; change with POST and Body, a JSON object. Whatever the path says, the call goes only to
  madOps's own address: a path that leads anywhere else is refused before
  anything is sent. `/api/contacts/get` and the full address work as well.

### Operation ids: a retry acts once

Every change carries an operation id (`Operation-Id`). madOps answers a repeat of that id with what it
did the first time, and does nothing again. It keeps the answer for 24 hours.

- By default the id is made from the flow run, the step and its input. When Activepieces retries a
  failed step (**Retry on Failure**), or you retry a run **from the failed step**, the step reuses its
  id, so a Contact added before the failure is not added twice.
- For the same reason, a step in a loop that gives the same input twice in one run acts once. If it
  should act each time, set **Operation ID** to something that differs, such as the loop's index.
- Retrying a run **on the latest version** is a new run, with new ids.
- **Operation ID** sets the id yourself, for repeats across runs. A good choice is something unique to
  what started the flow, such as the trigger's event `id`. Two steps given the same value don't clash.
- An AI agent that uses an action as a tool runs it anew for each call: give it an Operation ID when a
  retried call must act once.
- **Approval ID** carries on with a change that a person had to approve in madOps.

## Triggers

There is one trigger per event. Choose the Sub-account if the key reaches several. The Appointment
triggers can also keep to one Calendar.

| Event | Needs view in |
|---|---|
| `contact.created`, `contact.updated`, `contact.deleted` | Contacts |
| `opportunity.created`, `opportunity.stage.changed` | Opportunities |
| `task.created`, `task.completed` | Tasks |
| `message.sent`, `message.received` | Conversations |
| `appointment.booked`, `appointment.cancelled`, `appointment.rescheduled`, `appointment.status-changed` | Calendars |
| `invoice.paid`, `payment.received` | Payments |
| `form.submitted` | Sites |

madOps delivers only to an `https://` address that it can reach. Activepieces makes the flow's address
from its `AP_FRONTEND_URL` setting, so set that to its public address on a self-hosted Activepieces.

When the flow is published and on, the trigger subscribes the flow's address to its event
(`webhooks.subscriptions.create`) and keeps the subscription's ID and signing secret in the flow's
storage. Turning the flow off, or deleting it, deletes the subscription
(`webhooks.subscriptions.delete`).

Only the key that made a subscription can delete it, and Activepieces turns a flow off even when the
trigger can't reach madOps. So turn the flow off before you change its connection's key or delete the
connection. If a subscription is left, delete it in madOps under **Settings, Webhooks**, or revoke the
old key, which ends its subscriptions.

Every delivery must carry madOps's signature under that secret, or it starts nothing:

- `webhook-signature` holds `v1,` and the base64 HMAC-SHA256 of
  `<webhook-id>.<webhook-timestamp>.<body>`.
- `webhook-timestamp` must be within 5 minutes of now. Activepieces checks a delivery when its queue
  reaches it, so one that waited longer shows as a failed trigger run and does not start the flow.

Activepieces answers 200 before it checks a delivery, so a refused one still gets 200.

The flow gets the event as madOps sends it:

```json
{
  "id": "<event id, the same on every attempt>",
  "event": "contact.created",
  "version": "2026-11-01",
  "occurredAt": "2026-12-01T10:00:00.000Z",
  "subAccountId": "<Sub-account id>",
  "data": { "id": "<Record id>", "kind": "contact", "firstName": "Ada", "fields": {} }
}
```

`data` holds only what the key may see. madOps tries a failed delivery again for 24 hours with the
same event `id`. Activepieces drops a repeat that comes within 30 seconds; use the `id` to drop a
later one.

`message.sent` also comes for a message that was held back: its `status` is then `blocked`. Its `id`
is the Contact's, and `messageId` the message's. `subject` and `body` can be `null`, and `attachments`
is a count.

## Development

- `pnpm --filter piece-madops build` compiles to `dist/` as CommonJS, which Activepieces loads.
- `pnpm check` type-checks and lints the package.

## Publishing (maintainers)

The package is `private` in this repository, so nothing publishes it by accident. The
`activepieces-piece` job in `.github/workflows/release.yml` publishes it when a version tag is pushed to
the public repository. The tag gives the version. The job uses no npm token: npm trusts that workflow
and records the package's provenance.

npm accepts a trusted publisher only for a package that exists, so publish the first version by hand.
Then name `release.yml` as the trusted publisher in the package's settings on npm.
