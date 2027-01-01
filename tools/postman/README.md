# madOps for Postman

A small collection of the requests people begin with, and a **Start here** folder that takes them from a new key to a first Contact.

- `madops.postman_collection.json` and `madops.postman_environment.json`: what people import. Made by `build.ts`; don't edit them.
- `text.ts`: everything written by hand. Which requests there are, their order, their words and what they send.
- `answers.json`: the saved example answers, from a real run with invented data.
- `build.ts`: takes the addresses, methods, headers, rights and fields from the public API file and puts the words around them.

## After a change to the API or the words

```sh
node tools/postman/build.ts https://app.example.com    # a madOps that runs this code, or a saved openapi.json
```

It stops when a request sends something the API no longer takes, or an example shows something it no longer answers.

## Run it for real

Use a test Sub-account with a pipeline, a Calendar and a published workflow, and a key with the rights the folders name.

```sh
npx newman run tools/postman/madops.postman_collection.json -e tools/postman/madops.postman_environment.json \
  --env-var address=https://app.example.com --env-var key=psk_... --env-var webhookUrl=https://hooks.example.com/madops \
  --env-var mcpAddress=https://app.example.com --env-var mcpToken=... \
  --delay-request 1500 -r cli,json --reporter-json-export run.json
```

The MCP folder needs the access token of a signed-in person, which Postman gets with **Get New Access Token**. To keep the
answers of a run with no failures as the new examples: `node tools/postman/answers.ts run.json`, then build again. Read them before you
commit: ids, days, secrets and the like are replaced, but names are not.

## Publish it

Postman's screens may be named differently.

1. In Postman, make a team and its public profile: name `madOps`, logo, website and description.
2. Make a workspace, **madOps API**, not public yet. Import the two JSON files into it.
3. Send the **Start here** folder with the key of a test Sub-account. Don't share the key's value; empty it afterwards.
4. Check that `key` and `mcpToken` are empty, then make the workspace public in its settings. On a paid plan a Community Manager of the team may have to approve that.
5. After a release that changes the collection, import both files again and choose to replace.
