# madOps for EmDash

Sends the entries of your website's contact form to madOps. Each entry becomes one Contact and starts
the Workflow you choose. When madOps can't be reached, the visitor still sees the thank-you, and the
entry is kept and sent later, once.

It works with madOps on any public domain, including your own Brand's and a madOps you host.

## Set it up

You need EmDash 1.8 or newer, with `EMDASH_ENCRYPTION_KEY` set on the website's server (`npx emdash
secrets generate` makes one). EmDash keeps the signing secret encrypted with it.

**In madOps**, make a Workflow:

1. Add the trigger **Inbound webhook**.
2. Under **Contact from the request**, enter `email` for the email address and `phone` for the phone
   number, and turn on **Add a Contact when none matches**.
3. Under **Fields to keep**, add `firstName`, `lastName`, `message` and `page`.
4. Turn on **Require a signed request**.
5. madOps takes only the email address and phone number by itself. For the name, add **If / else** with
   the condition that the Contact's first name is empty, and in that branch **Update contact field**:
   first name `{{trigger.firstName}}`, last name `{{trigger.lastName}}`. Without the condition, anyone
   could change a Contact's name by sending your form. For the message, add **Add note** with
   `{{trigger.message}}`.
6. In the Workflow's settings, turn on **Allow re-entry**. Without it, a second message from the same
   person starts nothing.
7. Save, open the trigger again and choose **Make a new address**. Copy the address and the signing
   secret, which is shown once.
8. Publish the Workflow.

**In EmDash**, open **madOps** in the menu, paste the address and the secret, and save. Then send a
test and check that its Contact is in madOps: madOps takes an entry before the Workflow runs.

**On your website**, add this form. The path is the same on every EmDash website.

```html
<form method="post" action="/_emdash/api/plugins/madops/submit">
  <label>Name <input name="name" autocomplete="name" /></label>
  <label>Email <input name="email" type="email" autocomplete="email" required /></label>
  <label>Phone <input name="phone" type="tel" autocomplete="tel" /></label>
  <label>Message <textarea name="message" maxlength="5000"></textarea></label>
  <div style="position:absolute;left:-9999px" aria-hidden="true">
    <input name="homepage" tabindex="-1" autocomplete="off" />
  </div>
  <button type="submit">Send</button>
</form>
```

Keep the hidden `homepage` field: people never see it, so an entry that fills it in is from a bot and
is dropped. An entry needs an email address or a phone number. The page comes from the browser, or from
a `page` field if you add one.

After sending, the visitor goes to the thank-you page you set, or reads a short thank-you. A script can
post the same fields with `Accept: application/json` and gets `{ "ok", "message", "field" }` back.

## What it does with an entry

- It checks the entry: lengths, a real-looking email address or phone number, no link in the name, at
  most three in the message, and 64 KB in all.
- It takes 5 entries per visitor in 10 minutes and 200 per website in an hour. More get a "try again
  later". The same entry again within 10 minutes counts once.
- It keeps the entry, sends it, and tries again after 1, 2, 5, 10 and 20 minutes, then every 30 minutes
  for 21 days. After that it stops until you choose **Send them now**.
- Seven days after madOps took an entry, it is deleted from your website.
- It calls the address you entered and no other, and follows no redirect. EmDash asks you to allow
  requests to any host because a plugin can't name your address ahead of time.

## Good to know

- **Behind a proxy:** set EmDash's `siteUrl`, or it refuses the form as coming from another website. Set
  `trustedProxyHeaders` too, or the limit per visitor can't tell visitors apart and is off.
- **On Cloudflare:** the website's Worker needs EmDash's scheduled handler. Without it, an entry is sent
  when it arrives but not tried again.
- **madOps on a private network:** EmDash lets plugins reach public addresses only, over `https://`.

## Work on it

```sh
npm ci
npm run typecheck
npm run validate
npm run bundle     # what EmDash's registry gets, in dist/
```

Report a security problem to security@madops.ai. MIT licence.
