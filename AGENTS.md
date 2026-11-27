# px

Read `.devin/rules/` (coding, commit, documentation, release) before changing anything here. Source code is authoritative; documentation is best-effort.

## End-user requirements

**px end users must not be expected to download npm or node.** Everything px ships or runs for users must work from the installed px binaries alone. Build tooling (node, bundlers) may exist for development, but no shipped artifact may need it at install or run time.

- The repository/asset viewer in `viewer/` is hand-written static HTML/JS/CSS with no dependencies and no build step. It is embedded into the `px-view` crate with `include_str!`, so `px view` serves it from the binary.
- Do not introduce a bundler, framework, `package.json`, or runtime npm dependency into `viewer/`. If a feature seems to need one, find a dependency-free approach or defer the feature.
- The same `viewer/` directory is the single source for the artifact that portals cloud vendors; keep it self-contained (relative asset URLs, `?api=` base selection).

## Viewer

- `crates/px-view` is the read-only viewer server: `px view` (local mode, loopback + nonce cookie + Host allowlist) and `px-view cloud` (API-only, shared internal token, service-account tokens via the auth gateway).
- Reads use Lore's existing APIs only (`ThinClientService.RevisionTree` for leaf-scoped listings, `RevisionDiff`, Lore HTTP content endpoint for bytes). Do not modify Lore for viewer features.
- Repository files are untrusted: only passive media/text types are served inline; HTML, SVG, scripts, and unknown types are always `attachment` + `application/octet-stream` with `nosniff` (see `crates/px-view/src/content.rs`).
- Lore ReBAC resource ids are `urc-<32 hex repository id>`.
- The viewer must poll only the current leaf (directory or file); never poll the whole tree.
