# madOps for Airtable

An Airtable extension that sends records to madOps as Contacts. Pick a table and a view, match your
fields once, and send. Sending again updates the same Contacts instead of adding them twice.

## Set it up

1. In madOps, open **Settings, API keys** and make a key for the one Sub-account the Contacts go to.
   Give it view, create and edit in Contacts, view in Sub-accounts, and an end date. Nothing else.
2. Open the extension in your base and paste the key.

If you host madOps yourself, change `ADDRESS` in `frontend/api.ts` in your own copy. It must be a
version that lets web pages use an API key.

## Send records

1. Choose the table and view. If records are selected in the grid, you can send only those.
2. Match your fields to email, phone, name, company and tags. An email or phone is needed, since
   madOps finds a Contact by one of them. A record with neither isn't sent.
3. If you like, choose a single line text field to save each Contact's ID in.
4. Check how many records go to which Sub-account, then send. 500 records take about a minute.

Afterwards you see how many were created, updated and failed, and why. **Retry** sends only the ones
that failed, read again from the table, so you can correct a record first.

- Empty cells never blank a detail in madOps, and tags are added, not replaced.
- Two records with the same email or phone become one Contact.
- An email or phone that another Contact already has is left out, and you're told.

## Who can see the key

Airtable shares an extension's settings with everyone who uses the base, so this extension keeps
nothing there. The key and choices stay in your own browser, for your Airtable user and this
installation. Everyone else connects with a key of their own. **Disconnect** removes the key from the
browser. Someone who uses your computer and browser profile could still read it, as with any saved
sign-in, which is why the key should do little and end.

The extension talks to madOps, at `api.chtly.com`, and to no other service.

## Development

- `pnpm --filter madops-airtable-extension dev` opens it around a stand-in for Airtable, with no
  Airtable account. `?base=guests` shows a second base with other fields, `?size=20` fewer records.
- `pnpm --filter madops-airtable-extension test` checks the pace, retries, Operation-Ids and matching.
- `dev/airtable.ts` stands in for Airtable around the real SDK, because Airtable's own testing
  library works only with version 1 of it.

## Run it in Airtable and submit it (maintainers)

Airtable's command line isn't a dependency here: it isn't part of the extension, and `npm audit`
reports problems in what it installs.

1. In a base, add an extension and choose to build a custom one. Airtable gives it a block
   identifier (`app…/blk…`, or `NONE/blk…`).
2. Make a copy that stands on its own, with real version numbers:

   ```sh
   pnpm --filter madops-airtable-extension standalone /tmp/madops-airtable
   cd /tmp/madops-airtable && npm install && npm audit
   ```

3. Connect and run it:

   ```sh
   npm install --global @airtable/blocks-cli
   block set-api-key
   block add-remote <block identifier> airtable
   block run --remote airtable        # opens in the base you started from
   block release --remote airtable    # makes it available in that base
   ```

4. `block submit --remote airtable` sends it to Airtable for review for the Marketplace, followed by their form.
