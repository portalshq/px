## Repository and asset viewer

`px view` opens a read-only browser viewer for your repositories and their assets. It needs only the installed `px` binary; there is nothing else to download or install.

```bash
px auth login      # once, so the viewer can read your repositories
px view            # starts the viewer and opens your browser
px view --repo my-repo --no-browser
```

The viewer runs on `127.0.0.1` and uses your signed-in Lore identity, so it can only show repositories you already have access to. Open the printed link (it contains a private session code) and keep it to yourself; closing `px view` ends the session.

What you can do:

- Browse directories and open files. Images, video, audio, and text/code files preview in place. Other file types, including HTML and SVG, are download-only for safety.
- Watch for changes. The viewer checks only the file or directory you are looking at and shows new revisions, with the paths that changed in that location, as they arrive.
- Switch branches and repositories from the header.

The same viewer is available inside your Portals Cloud account for repositories linked to a project, using your account permissions instead of a local sign-in.

### Self-hosting the cloud API

`px-view cloud` runs the API-only server that the Portals frontend calls. It requires `PX_VIEW_INTERNAL_TOKEN` (at least 32 characters), `PX_VIEW_SA_API_KEY`, `AUTH_GATEWAY_GRPC_URL`, and `LORE_SERVER_URL`; set `LORE_HTTP_ORIGIN` when the Lore HTTP origin differs from the default. It serves no pages and rejects requests without the internal token.
