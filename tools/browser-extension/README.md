# madOps browser extension

Open the extension on somebody's LinkedIn, X or Google Maps page, or highlight their details anywhere, and one press makes them a Contact in madOps. For Chrome, Edge and Firefox.

It works out who they are and shows you the details to check. Nothing is saved until you press Save. If madOps has the person already, you see who they are instead: their owner, open Opportunities, next appointment, latest note and tags. In the same save you can add a note, a follow-up Task, tags, their company, job title and website, and an Opportunity. Undo takes a save back.

When several Contacts have the same email or phone, you say which one it is. Only that one is changed, and only where it has nothing yet.

## Filled in from the page

With nothing highlighted, the card is filled from the open page when that is one person's or one business's own. What you highlight always comes first.

| Page | What it gives, when the page shows it |
| --- | --- |
| LinkedIn person | Name, job title, company, city; email if "Contact info" is open |
| LinkedIn company | Name, website, phone, city |
| X profile | Name, website, city; an email or international phone written in the bio |
| Google Maps place | Name, phone, website, city |
| Instagram profile | Name, website; an email or international phone in the bio |
| Facebook page | Name |
| GitHub profile | Name, company, email, website, city |
| Yelp business | Name, phone, website, city |
| Any other site | Its own schema.org details, when they are about exactly one person or business and have an email or phone |

- **Without an email or phone**, madOps can't tell two people of one name apart. So the profile itself is saved with the Contact, as a handle, and finds them again. Somebody with only the same name is shown as a question. Leave the link out with its ×, and an email or phone is needed.
- **A business** becomes a Contact with its name as first name and as company. On X, Instagram and Facebook, where a page can be either, a button switches between the two.
- **The link** goes in a custom field named after the site ("LinkedIn", "X profile"), else in the website field if that is empty, else in a note. So do a job title and a website without a field of their own. The card says where.

Each site has a small reader of its own in `src/sites`. When a site changes and its reader is no longer sure, it leaves the field empty, or the whole card.

## Set it up

1. In madOps, open **Settings, API keys** and make a key for the Sub-account you save to. It needs view, create and edit on Contacts. Add create on Notes and Tasks, view and create on Opportunities, and view on Notes and Calendars for the rest; what a key may not do isn't shown.
2. Install the extension. Its setup page opens. Paste the key.
3. If the browser asks to let the extension reach madOps, choose Allow.

If you host madOps yourself, put your address in `src/address.ts` and build your own copy.

A key made for a chosen Sub-account doesn't learn that Sub-account's name from madOps, so setup asks you for it. A key made for several can't list them either: give it a link to each. A key made for the whole Account lists them all.

Open it with the toolbar button, `Alt+Shift+M`, or a right-click on highlighted text, an email link or a phone link.

Job title and website are saved to custom fields called "Job title" (or Title, Role, Position) and "Website", since madOps has no field of its own for them. Without such a field they go in a note if they came from the page, and otherwise the box isn't shown.

## Privacy

- Nothing on a page is read until you open the extension there. Then it reads what you highlighted or, with nothing highlighted, whose page it is, as described above. It looks for other people only when you press "Find people on this page".
- It reads what the page already shows. It asks the site for nothing, opens no other page, and doesn't scroll or press anything for you.
- What you see in the popup goes to madOps, to look the person up and, when you press Save, to save them. Nothing goes anywhere else. There are no analytics and no code from the network.
- Disconnecting deletes the key, and ends calls that are under way.

**Where the key is.** In `storage.local`, on this device, never in the synced storage. Chrome and Edge are told to keep that storage from scripts in web pages (`setAccessLevel`). Firefox has no such setting; there, the only code that runs in pages is the three functions in `src/read-selection.ts` and `src/read-page.ts`, which don't touch storage. `storage.session` would hide the key better but forget it each time the browser closes. No browser offers extensions the system's own password store, so somebody with access to your computer account could read the key: give it only the rights it needs, and remove it in madOps if the computer is lost.

## Permissions

| Permission | Why |
| --- | --- |
| `activeTab` | To read what you highlighted, or the name and contact details of the person or business the page is about, in the tab where you opened the extension, and only then |
| `scripting` | To run the function that reads it |
| `storage` | To keep the key and an unfinished save on this device |
| `contextMenus` | For "Save to madOps" when you right-click highlighted text, an email link or a phone link |
| Access to `api.chtly.com` | To reach madOps, whose API answers there. The extension asks for no other site |

## Build

With Node 24, in this folder:

```sh
pnpm install   # in the repository; npm install in the source package
node build.ts
```

It writes `dist/madops-chrome-*.zip`, `dist/madops-edge-*.zip`, `dist/madops-firefox-*.zip` and `dist/madops-source-*.zip`. The last is for Mozilla's reviewers and builds the same Firefox package, byte for byte. TypeScript is the only dependency: each file in `src` becomes one file in `js`, with nothing bundled or minified.

To try it, load `dist/chrome` in `chrome://extensions` (developer mode, Load unpacked), `dist/edge` in `edge://extensions`, or `dist/firefox/manifest.json` in Firefox under `about:debugging`.

`pnpm test`, `pnpm run typecheck` and `pnpm run lint` check it. `src/background.ts` is the only file that reads the key or calls madOps.

## Store listing

Pictures are in `store`: five screenshots (1280 x 800), the tile (440 x 280) and Edge's logo (300 x 300). The 128 px icon is `static/icons/128.png`.

**Name:** madOps: save a Contact from any page

**Short description:** Save whoever you're looking at to madOps as a Contact: a LinkedIn, X or Google Maps page, or details you highlight.

**Description:**

> See someone. Save them.
>
> Open madOps on somebody's LinkedIn, X or Google Maps page and the card is already filled in. Anywhere else, highlight a name, an email or a whole signature. It works out who they are, shows you the details to check, and saves them as a Contact. The same person twice is still one Contact.
>
> Already know them? You see their owner, open Opportunities, next appointment and latest note before you write again.
>
> • Add a note, a follow-up, tags or an Opportunity in the same save
> • Find everyone on a team page and tick who you want
> • Switch between Sub-accounts, with the current one always in sight
> • Undo a save with one press
>
> Private by design: it gets no access to your sites when you install it, reads nothing until you open it, and talks only to madOps. No tracking.
>
> You need a madOps account and an API key.

**Single purpose:** Save the person you are looking at to madOps, or see that they are there already.

**Data use:** personal details, website content (what you highlight, or the details of the person or business the page is about) and the page's address (a profile's, unless you leave it out, or any page's if you add it to a note), and the API key as sign-in information. All of it goes only to madOps. None is sold or used for anything else.
