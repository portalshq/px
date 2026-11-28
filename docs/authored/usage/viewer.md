## Repository and asset viewer

`px view` opens a read-only browser viewer for your repositories and their assets. It needs only the installed `px` binary; there is nothing else to download or install.

```bash
px auth login      # once, so the viewer can read your repositories
px view            # starts the viewer and opens your browser
px view --repo my-repo --no-browser
```

The viewer runs on `127.0.0.1` and uses your signed-in Lore identity, so it can only show repositories you already have access to. Open the printed link (it contains a private session code) and keep it to yourself; closing `px view` ends the session.

Run `px view` inside a checkout (`<px home>/<repo>/...`) and the viewer opens on that repository instead of the first one listed.

What you can do:

- Browse directories and open files. Images, video, audio, 3D models (`glb`, `gltf`, `splat`, `ply`), and text/code files preview in place. Other file types, including HTML and SVG, are download-only for safety. 3D previews load their renderer from a CDN on first use, so they need an internet connection; without one the file stays downloadable.
- Watch for changes. The viewer checks only the file or directory you are looking at and shows new revisions, with the paths that changed in that location, as they arrive.
- Switch branches and repositories from the header.

The same viewer is available inside your Portals Cloud account for repositories linked to a project, using your account permissions instead of a local sign-in.

When your repositories live on the hosted Lore server (`lore.portals.works`), `px auth login` also links your Lore identity to your Portals account, so repository access granted to your team reconciles automatically — no separate web sign-in is needed. If a repository denies access, the viewer performs the same link once and retries.

### Self-hosting the cloud API

`px-view cloud` runs the API-only server that the Portals frontend calls. It requires `PX_VIEW_INTERNAL_TOKEN` (at least 32 characters), `PX_VIEW_SA_API_KEY`, `AUTH_GATEWAY_GRPC_URL`, and `LORE_SERVER_URL`; set `LORE_HTTP_ORIGIN` when the Lore HTTP origin differs from the default. It serves no pages and rejects requests without the internal token.
