# n8n-nodes-madops

n8n nodes for madOps. **madOps** acts on Contacts, Opportunities, messages, notes, Tasks and
appointments, and **Any Action** runs anything else madOps can do. **madOps Trigger** starts a
workflow when something happens in madOps.

Each node calls the madOps API with an API key, as the `madops` CLI does: the same tools, rights,
operation ids and Activity log. The package is made by Hachly Limited, who make madOps, and depends
on nothing else. It needs n8n 1.88 or later.

[Install](#install) · [Credentials](#credentials-madops-api) · [The madOps node](#the-madops-node) ·
[The madOps Trigger](#the-madops-trigger) · [Example workflow](#example-workflow) · [Versions](#versions)

## Install

### From n8n's Community Nodes (self-hosted n8n)

In n8n, go to **Settings, Community Nodes, Install**. Enter `n8n-nodes-madops`, agree to the
notice, then choose **Install**. The nodes appear under "madOps" in the nodes panel.

### Manual install (self-hosted n8n)

On the machine or in the container that runs n8n:

```sh
mkdir -p ~/.n8n/nodes && cd ~/.n8n/nodes
npm install --omit=peer n8n-nodes-madops
```

Restart n8n. With Docker, run the same commands in the container (`docker exec -it <container> sh`),
or mount a volume at `/home/node/.n8n` that holds `nodes/node_modules/n8n-nodes-madops`. If
`N8N_USER_FOLDER` is set, use `$N8N_USER_FOLDER/.n8n/nodes` instead.

### From this repository, before a release

```sh
corepack enable && pnpm install
pnpm --filter n8n-nodes-madops build
cd tools/n8n-node && npm pack        # makes n8n-nodes-madops-<version>.tgz
cd ~/.n8n/nodes && npm install --omit=peer /path/to/n8n-nodes-madops-<version>.tgz
```

Restart n8n.

## Credentials: madOps API

| Field | What to enter |
|---|---|
| App Address | Leave it as it is, unless you host madOps yourself: then give your server's address. It must be `https://` (`http://` only for `localhost`). |
| API Key | A key made in madOps under **Settings, API keys** (`psk_...`). |
| Sub-Account ID | Only for a key that reaches several Sub-accounts: the one its calls act in unless a node names another. Leave it empty for a key made for one Sub-account, or for a master key. |

Saving the credential tests it: it reads who the key is (`session.get`). The key is only ever sent to
the App Address, also when n8n's HTTP Request node uses this credential. The key acts with the rights and Sub-accounts given to it:

- Each operation needs the matching right, such as create in Contacts or send in Conversations.
- The trigger needs view in the module of each event it subscribes to, and no other right.
- A master key lists every Sub-account in the nodes' Sub-account field. Any other key acts in its
  own Sub-account or the one the credential names.

## The madOps node

Every node has a **Sub-Account** field. It defaults to the credential's Sub-account, or the
key's own. Choose a Contact, Opportunity, Task or appointment **From List**, where you can search, or
**By ID**.

| Resource | Operation | madOps tool |
|---|---|---|
| Contact | Create | `contacts.create` |
| Contact | Create or Update (by email or phone) | `contacts.upsert` |
| Contact | Update | `contacts.update` |
| Contact | Get | `contacts.get` |
| Contact | Find by email or phone, Get Many | `contacts.list` with a filter |
| Contact | Delete | `contacts.delete` |
| Contact | Add Tag, Remove Tag | `records.tags.add`, `records.tags.remove` |
| Opportunity | Create, Update, Get | `opportunities.create`, `.update`, `.get` |
| Opportunity | Get Many, Delete | `opportunities.list`, `.delete` |
| Opportunity | Move to Stage | `opportunities.move` |
| Opportunity | Set Status (open, won, lost, abandoned) | `opportunities.status.set` |
| Message | Send Text, Send Email (to a Contact) | `conversations.send` |
| Note | Create (on a Contact or other Record) | `records.notes.create` |
| Task | Create, Update, Complete, Get | `tasks.create`, `.update`, `.complete`, `.get` |
| Task | Get Many, Delete | `tasks.list`, `.delete` |
| Appointment | Book, Get, Get Many | `calendars.bookings.create`, `.get`, `.list` |
| Appointment | Reschedule, Cancel | `calendars.bookings.reschedule`, `.cancel` |
| Any Action | Run | any tool the key may call |

Pipelines, stages, Users, Calendars and Sub-accounts are loaded from madOps into the dropdowns.
Each node's output is the tool's answer. A list gives one item per result, and a delete gives
`{ "deleted": true }`. Reads give the main fields only; turn **Simplify** off for everything.

Notes on some operations:

- **Find by phone**: a phone with its country code (`+12025550143`) must match exactly.
  Without a country code, it finds the Contacts whose phone holds those digits.
- **Send Text and Send Email** can't be undone. A message the Contact's consent doesn't allow is
  kept as blocked and not sent. The output's `status` and `statusDetail` say which.
- **Dates and times** from n8n's date picker are times in the workflow's time zone (its
  settings). One with a zone or offset, such as `{{ $now }}`, keeps it. Get Many's From and To
  are days in the workflow's time zone.
- **Task Update**: Assignees and Related Record IDs replace the whole list. Add one of them
  empty to remove every assignee or link.
- **Delete** moves the Contact, Opportunity or Task to madOps's trash, where it can be restored for
  90 days.
- **Task, Get Many** returns open Tasks unless you add the filter **Show**.
- **Any Action**: choose a tool and give its input as JSON, as the madOps API docs describe it.
  The list holds only what the key may call. A read is sent as a GET and a change as a POST, as
  the tool says.

### Operation ids: a retry acts once

Every change carries an operation id (`Operation-Id`). madOps answers a repeat of that id with
what it did the first time, and does nothing again.

- By default the id is made from the execution, the node, its run and the item. When n8n retries
  a failed step (**Retry On Fail**), or you retry a failed execution from its list, the step reuses
  its ids, so a Contact added before the failure is not added twice. The first execution's id is
  kept in the execution's custom data (`madopsFirstExecution`) for this. madOps keeps an operation
  id's answer for 24 hours.
- An AI agent that uses the node as a tool runs it anew for each call: give it an Operation ID
  when a retried call must act once.
- **Options, Operation ID** sets it yourself, for repeats across executions. A good choice is
  something unique to what started the workflow, such as the trigger's event id
  (`{{ $('madOps Trigger').item.json.id }}`). Two nodes given the same value don't clash.
- **Options, Approval ID** carries on with a change that a person had to approve in madOps.

## The madOps Trigger

Choose the events and, if the key reaches several Sub-accounts, the Sub-account.

madOps delivers only to an `https://` address that it can reach. n8n gives the trigger its
public address from its `WEBHOOK_URL` setting, which n8n Cloud sets for you. Set it on a
self-hosted n8n, such as `WEBHOOK_URL=https://n8n.youragency.com/`.

When the workflow is activated, or listens for a test event, the trigger subscribes its n8n
address to those events (`webhooks.subscriptions.create`). It keeps the subscription's signing
secret in the node. When the workflow is deactivated, it deletes its subscriptions on that
address. The address carries a mark of its n8n, workflow and node (`?madopsOwner=...`), so a
copy of the workflow, on this n8n or another, never touches the original's subscription. Changing the events or the Sub-account makes a new subscription the next time the
workflow is activated. Only the key that made a subscription can delete it, so deactivate the
workflow before you put another key in its credential. Its old subscription otherwise stays in
madOps under **Settings, Webhooks** until the old key deletes it or you delete it there.

| Event | Needs view in |
|---|---|
| `contact.created`, `contact.updated`, `contact.deleted` | Contacts |
| `opportunity.created`, `opportunity.stage.changed` | Opportunities |
| `task.created`, `task.completed` | Tasks |
| `message.sent`, `message.received` | Conversations |
| `appointment.booked`, `appointment.cancelled`, `appointment.rescheduled`, `appointment.status-changed` | Calendars |
| `invoice.paid`, `payment.received` | Payments |
| `form.submitted` | Sites |

Every delivery must carry madOps's signature under that secret, or it is answered 401 and starts
nothing:

- `webhook-signature` holds `v1,` and the base64 HMAC-SHA256 of
  `<webhook-id>.<webhook-timestamp>.<body>`.
- `webhook-timestamp` must be within 5 minutes of now.

The workflow gets the event as madOps sends it:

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
same event `id`, so use the `id` to drop a repeat.

## Example workflow

[`examples/welcome-new-contacts.json`](https://github.com/hachly/madops/blob/main/tools/n8n-node/examples/welcome-new-contacts.json)
starts when a Contact is created, tags them `new-lead` and makes a Task to call them tomorrow. To use
it, copy the file's text and paste it onto an empty n8n canvas, or choose **Import from File** in the
workflow's menu. Then choose your madOps credential in each madOps node and publish the workflow (older
n8n: activate it).

## Versions

- **0.2.0**: Get Many and Delete for Contacts, Opportunities and Tasks; Reschedule and Cancel for
  appointments; **From List** and **Simplify**; clearer errors; dark and light icons; keeps working when
  the App Address moves. Nodes already in a
  workflow stay on node version 1 and give the output they gave before. A node you add now is version
  1.1, with From List, Simplify, and a Find limit of 50 instead of 10.
- **0.1.0**: the first release.

Questions and faults: [open an issue](https://github.com/hachly/madops/issues) or write to
hello@madops.ai.

## Development

- `pnpm --filter n8n-nodes-madops build` compiles to `dist/` as CommonJS, which n8n loads.
- `pnpm --filter n8n-nodes-madops lint` lints the package, then runs n8n's own scanner over it.
- `pnpm check` type-checks and lints the package.

## Publishing (maintainers)

Raise `version` in `package.json`. The next `v*` tag on the public repository runs
`.github/workflows/release.yml`, whose `n8n-node` job builds the package, checks it with n8n's scanner
and publishes it to npm with provenance. A version npm already has is skipped. Never publish from a
computer: n8n verifies only a package that GitHub Actions published.

On npm, the job needs the package's Trusted Publisher set to repository `hachly/madops` and workflow
`release.yml`, or an `NPM_TOKEN` secret in the repository.

The package is `private` in this repository, so nothing publishes it by accident. n8n verifies each
version: submit it in n8n's [Creator Portal](https://creators.n8n.io/nodes).
