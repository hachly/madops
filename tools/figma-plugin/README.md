# madOps for Figma

A Figma plugin that sends selected frames to a Sub-account's media library in madOps, as PNG, JPG or PDF.

## Use it

1. In madOps, make a key under **Settings, API keys** for the Sub-account you design for. Give it only the
   rights to view Sub-accounts, and to view and create in the media library. Set an expiry date.
2. Open the plugin, paste the key, and press **Connect**.
3. Select frames, choose a format and scale, and press **Send selection**.
4. Check the names, then press **Send**.

The top of the plugin always names the Sub-account that files go to, in its own colour.

- A key for several Sub-accounts asks for one: open it in madOps and paste its page's address. A master key
  shows a list, but it can do everything in madOps, so a key for one Sub-account is safer.
- Send up to 50 frames at a time. Each file can be up to 25 MB.
- **Retry** never makes a second copy, even if the first try did arrive. This holds while the results stay
  open, for up to a day. Sending the same frame again from the start adds a new file.
- **Copy public link** gives an image's address for pages and emails. PDFs have no such button.

## What it reads and keeps

- It reads the selection only when you press **Send selection**, and it never changes the design.
- The key is kept in Figma's storage for this plugin on your computer (`figma.clientStorage`),
  never in the Figma file. **Disconnect** deletes it.
- It contacts only madOps, at `api.chtly.com`.

## If it can't reach madOps

Check your connection.

If you host madOps yourself, put your address in `core/api.ts` (`ADDRESS`) and in `manifest.json`, and import
your own copy. It must be a version that lets web pages call the
API with a key (`Access-Control-Allow-Origin` on calls with a `psk_` key). An older one looks unreachable.

## Development

```sh
corepack enable && pnpm install
pnpm --filter @mados/figma-plugin build
```

In the Figma desktop app, choose **Plugins, Development, Import plugin from manifest** and pick
`tools/figma-plugin/manifest.json`.

- `core/` is the madOps side and knows nothing of Figma. `figma/` runs in Figma's own thread. `ui/` is the window.
- `pnpm --filter @mados/figma-plugin test`, `typecheck` and `lint` check it. Lint includes Figma's own rules.
- `listing/` holds the icon and thumbnail for the plugin's Community page.
