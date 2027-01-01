# madOps for Make

The source of the madOps app for [Make](https://www.make.com). It holds eleven modules that act in
madOps, seven triggers for its 16 events, and the connection they share. Each request goes to the
public madOps API with an API key.

The files are laid out for Make's own editor, the
[Make Apps Editor](https://marketplace.visualstudio.com/items?itemName=Integromat.apps-sdk) for
VS Code. `makecomapp.json` lists them all.

| Folder | What it holds |
|---|---|
| `general` | madOps's address, the headers, error message and log rules every request shares |
| `connections` | The connection: API key and Sub-account ID, tested with `session.get` |
| `webhooks` | One webhook for each trigger. They share the files in `webhooks/shared` |
| `modules` | The modules, and `groups.json`, their order in Make |
| `rpcs` | The lists behind the Pipeline, Stage, User and Calendar fields |
| `test` | A stand-in for Make that tries the app against a madOps server |

## Put it in Make

1. In VS Code, install **Make Apps Editor** and open this folder.
2. In Make, open your profile, then **API**, and add a token with the scopes `sdk-apps:read` and
   `sdk-apps:write`.
3. In Make, open **Custom Apps** and create an app. Its name, such as `madops`, cannot change later.
4. Right-click `makecomapp.json` and choose **Deploy to Make**, then **Deploy into another app**. The
   editor adds an entry under `origins`. Fill it in: a label, the app's name as `appId`, the address of
   your Make zone as `baseUrl` (such as `https://eu1.make.com/api`) and `.secrets/apikey` as
   `apikeyFile`. Git ignores that folder.
5. Deploy again. Paste the token when the editor asks, and let it create every new component.

Always deploy from `makecomapp.json`: the triggers share files, and deploying one of those alone
reaches only the first trigger.

## Try it without Make

`test` reads the app's own files, works out their expressions and sends the requests to a madOps
server, with invented data. Make publishes no evaluator for its expressions, so `test/iml.ts` is a
small one: a pass here does not replace a run inside Make.

```sh
MADOPS_URL=http://localhost:8080 MADOPS_API_KEY=psk_... pnpm --filter madops-make-app try
```

Set `MADOPS_SUB_ACCOUNT_ID` too for a key that reaches several Sub-accounts. The Sub-account needs a
pipeline with two stages and one appointment.

## What to know

- **Signatures.** madOps signs each event over its exact text. Make hands an app only the parsed
  event, so the app cannot check the signature. Treat an event as a notice: before a step that
  matters, such as sending money, read the Record again with **Get a Contact** or **Make an API
  Call**. Keep the webhook address that Make shows private.
- **Runs that repeat.** Make can run a failed step again. Map the **Event ID** of the trigger into
  **Operation ID**, and madOps makes the change once. Without it, every run is a new change.
- **Several Sub-accounts.** One connection works in one Sub-account. Add a connection for each.
- **Changing the key.** Only the key that made a subscription can delete it. Delete the triggers'
  webhooks in Make before you revoke their key. Otherwise delete the old ones in madOps, under
  **Settings**, then **Webhooks**.
- **Loops.** A scenario that sends messages or changes Contacts starts itself again if its trigger
  also watches **Message sent** or **Contact updated**. Neither is chosen at first.
- **The address.** The app calls `api.chtly.com`. If you host madOps yourself, change it in `general`, the
  connection and **Make an API Call** in your own copy.
- **The key.** It goes only to that address, redirects are not followed, and it is
  removed from Make's logs.
