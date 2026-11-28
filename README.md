# px — PX protocol

**PX is a protocol that makes narrative resources addressable, resolvable, and interoperable across tools, storage systems, formats, and AI workflows.**

Characters, locations, scenes, props, and entire fictional repositories — PX gives each one a stable URI, a human-and-machine-readable manifest, a content-addressed history, and a resolver that connects them all.

In the same way that IPFS content-addressed files and OCI container-addressed images, PX is **narrative-addressed** — a universal namespace for the building blocks of stories.

---

## Why PX?

Today, narrative assets live in silos:
- Worldbuilding docs in Notion or Google Docs
- Character sheets in spreadsheets
- Concept art in Dropbox or S3
- Scene breakdowns in Final Draft or Fade In
- AI prompts scattered across chat logs
- 3D assets on Sketchfab or Polycam

None of these tools talk to each other. PX unifies them under a single addressing and resolution layer.

```text
px://toystory/character/woody
px://toystory/location/andys-room
px://toystory/scene/pizza-planet
px://toystory/prop/andy-hat
```


---

## Installation

### Installation Script

```bash
curl -fsSL https://portals.works/api/px/download | bash
```

The signed-release installer requires `cosign` on your PATH. It verifies the release workflow's signature and checksums before installing the `px` CLI, `px-mcp-server`, agent skills, and bundled optimizer. It preserves a previously disabled optimizer when upgrading. The installer writes the verified payload and install intent to `~/.px/installer-transaction` before replacing anything, then applies the binaries, skills, and optimizer in repeatable steps. If it is interrupted, ordinary PX commands stop with a recovery message; rerun the installer to re-verify the saved signed payload and finish the same update. A per-user lock prevents two installers from racing. The initial script itself is fetched over HTTPS by the one-liner; it cannot verify its own signature before it executes. Signed optimizer bundles are available only once a PX release has passed the release checks. The website command records one download per browser profile with a random ID. After a successful install, the installer sends a separate anonymous install count. Run `export PX_TELEMETRY=0` before installation to opt out of install counting. The MCP server is dormant by default; agent clients start it on demand over stdio so sandboxed agents can use PX through host-side CLI proxy calls.

**Windows PowerShell**

```powershell
iex (irm 'https://portals.works/api/px/download?platform=windows')
```

To opt out of successful-install counting in PowerShell, run `$env:PX_TELEMETRY='0'` before the command. The PX website provides a command with a persistent anonymous browser ID and campaign attribution.

<!-- ### CLI & Server (Rust — compile from source)

```bash
git clone https://github.com/portalshq/px.git
cd px
cargo build --release

# Binaries land in target/release/
#   px          — CLI tool
#   px-server   — HTTP resolver server
```

### Python SDK (prebuilt wheel, no Rust needed)

```bash
pip install narrativeengine
```

```python
from narrativeengine import create_block, generate_candidate, render_lore_summary

block = create_block("char-1", "A brave adventurer")
candidate = generate_candidate(block)
```

### TypeScript SDK (prebuilt binary, no Rust needed)

```bash
npm install @portalshq/narrativeengine
```

```typescript
import { createBlock } from "@portalshq/narrativeengine";

const block = createBlock("char-1", "A brave adventurer");
``` -->

---

## Quick Start

```bash
# Initialize a repository (prompts for provider on first run)
px init toystory

# Initialize with local provider
px init toystory --provider local

# Configure provider only (no repository)
px init --provider local

# Initialize with remote provider
px init --provider remote --remote-url lore://127.0.0.1:41337 --workspace-id my-workspace

# Initialize with Portals Cloud
px auth login
px init --provider portals-cloud

# Inspect or clear the OS-keyring-backed session
px auth status
px auth logout

# Check system status
px status

# Run diagnostics
px doctor

# Run diagnostics with auto-repair
px doctor --repair
```

Portals Cloud uses `grpcs://lore.portals.works` on standard TLS port 443. The
connectivity probe and gRPC transport verify the edge with the platform
certificate store; no client CA configuration is required. Login is
the only interactive VCS step; repository operations remain noninteractive and
return an actionable `px auth login` error when credentials are missing or
expired. Lore automatically exchanges the eight-hour login session for a
five-minute token scoped to the single repository used by init, clone, pull,
sync, push, and locking. CI uses a revocable service-account API key
exchange; do not store long-lived bearer tokens in CI variables.

`px install lore` installs the exact `portalshq/lore` release compiled into
that Px version. It downloads the installer from the same release tag,
verifies its pinned SHA-256 before execution, and explicitly selects the
Portals fork. It never executes the mutable `main` installer or silently falls
back to an upstream Lore binary. Production release metadata binds this Lore
client version to Px's signed checksum manifest.

### Local Lore server lifecycle

With the `local` provider, PX manages a machine-local `loreserver` for you:

- **Automatic startup**: `px init` and every remote-backed command (`list`,
  `resolve`, `pull`, `push`, `history`, `presign`, `query`, branch ops) runs a
  provider-readiness check that starts the server when it isn't running —
  including after reboots, crashes, and stale PID locks.
- **Fixed data directory**: the server always launches as
  `loreserver --config <px_home>/lore/config`, where `<px_home>` resolves as
  `--base-dir`, then `$PX_DIR`, then `~/.px`. Persistent state lives in
  `<px_home>/lore/store/` (immutable + mutable stores), logs in
  `<px_home>/lore/logs/loreserver.log`, and the PID lock in
  `<px_home>/lore/pid`.
- **Listener identity**: ports 41337 (gRPC/QUIC) and 41339 (HTTP health) are
  per-machine singletons. Before adopting an already-listening server, PX
  verifies the owning process was spawned with this PX home's `--config`
  directory (paths are canonicalized). A `loreserver` bound to a *different*
  config dir is terminated so the correct one can start; a non-Lore process
  is never killed and produces an actionable error instead.
- **Version parity**: the readiness check re-verifies the installed Lore
  version against the release pin before starting or reusing a server.
- **Store ownership caveat**: PX guarantees the *server* uses the right
  config/store; integrity of the store's contents is Lore's own domain —
  `px doctor` and `lore repository verify` are the tools for diagnosing
  repository-level issues.

CI reads the API key from its secret store and passes it to Lore over stdin,
so the secret is absent from process arguments and command logs:

```bash
export PORTALS_CLOUD_API_KEY="${CI_PORTALS_CLOUD_API_KEY}"
px auth login --api-key
```

Use `--api-key-env NAME` to select a different secret environment variable.

### Create a Repository

```bash
# Initialize a new repository
px init toystory

# See what you created
ls toystory/
# → .px/  repository.yaml  characters/  locations/  scenes/  props/
```

### Create & Inspect Entities

```bash
# Create a character
px create character woody -u toystory -n "Woody"

# Create a location
px create location andys-room -u toystory -n "Andy's Room"

# Set properties
px set px://toystory/character/woody toy_type human
px set px://toystory/character/woody homeworld "px://toystory/location/andys-room"

# Resolve a manifest
px resolve px://toystory/character/woody

# Query a specific field
px resolve px://toystory/character/woody#properties.toy_type
# → human

# Resolve a subtree
px resolve px://toystory/character/woody properties
```

### Version Control

```bash
# View commit history
px history px://toystory/character/woody

# Create branches
px branch toystory canon

# Sync with remote
px sync toystory

# Push to remote
px push toystory
```

### Output Formats

```bash
px resolve px://toystory/character/woody -f json
px resolve px://toystory/character/woody -f yaml
```


---

## Core Primitives

PX is built on four primitives:

### 1. URI — Identity

A `px://` URI identifies any narrative resource. Version and branch are **orthogonal selectors** passed alongside the URI — never encoded in the path (mirrors Git, OCI, and package managers).

```text
px://toystory/character/woody#references.appears_in
────┬── ───┬──── ────┬──── ──────┬────── ─────────────┬───────────
 scheme repository  entity_type entity_id          fragment (query)
```

### 2. Manifest — Current State

A YAML manifest is the durable representation of a narrative resource. It is simultaneously:

- **Human-editable** — readable by toybox-builders
- **Machine-editable** — structured, schema-validated
- **Agent-readable** — subtree-queryable for AI workflows
- **Portable** — no runtime dependency, just a file
- **Signable** — hash the content, sign the hash (Ed25519 in v0+)
- **Versionable** — the manifest *is* what gets committed

```yaml
id: "px://toystory/character/woody"
name: "Woody"
entity_type: character
version: 17
properties:
  homeworld: "px://toystory/location/andys-room"
  toy_type: human
representations:
  reference_image:
    hash: "blake3:e3b0c44..."
    format: png
provenance:
  model: "midjourney-v6"
  prompt_hash: "blake3:abc123..."
```

### 3. Commit — History

Commits are content-addressed (BLAKE3) snapshots with patch metadata. Full history and revision identity live in the VCS, keeping manifests bounded and avoiding self-referential revision pointers.

### 4. Resolver — URI → Manifest

The resolver turns a `px://` URI into a manifest (or a subtree of one). With optional selectors for branch or commit hash, it supports versioned resolution and fragment-based queries for efficient data access.

### Scene Clips as Representations

Scenes can own generated video clips the same way characters own reference images. A generated clip is not usually a representation of one character; it is a representation of a scene, with references back to the characters, locations, props, and style guides that shaped it. A scene clip is stored as a content-addressed representation (for example `clip-01`, identified by its BLAKE3 hash), not as a field on any single character.

The scene manifest remains simple and durable:

```yaml
id: "px://toystory/scene/pizza-planet"
name: "Pizza Planet"
entity_type: scene
version: 3
properties:
  summary: "Woody and Buzz enter a crowded pizza-planet while searching for passage off Andy's Room."
  time_of_day: night
  mood: tense
references:
  characters:
    - "px://toystory/character/woody"
    - "px://toystory/character/buzzlightyear"
  location: "px://toystory/location/pizza-planet"
representations:
  clip-01:
    hash: "blake3:af1349b9..."
    format: mp4
    uri: "clip-01.mp4"
```

When resolved with provenance, PX returns versioned per-file provenance for the manifest and each direct representation. This keeps generation metadata attached to the committed files without requiring users to manage the underlying VCS directly.

```yaml
manifest:
  id: "px://toystory/scene/pizza-planet"
  name: "Pizza Planet"
  entity_type: scene
  version: 3
  representations:
    clip-01:
      hash: "blake3:af1349b9..."
      format: mp4
      uri: "clip-01.mp4"
provenance:
  revision: "a72c9f3b..."
  files:
    - role: manifest
      path: "scene/pizza-planet.yaml"
      provenance:
        px.provenance.kind: edit
        px.provenance.author: toybox-builder
    - role: representation
      name: clip-01
      path: "scene/clip-01.mp4"
      uri: "clip-01.mp4"
      hash: "blake3:af1349b9..."
      format: mp4
      provenance:
        px.provenance.kind: generation
        px.provenance.model: video-generator
        px.provenance.prompt.address: "blake3:b4d2..."
```

---

## Entity Types

| Type | Example URI | Description |
|---|---|---|
| `character` | `px://toystory/character/woody` | Persistent character with identity across scenes/episodes |
| `location` | `px://toystory/location/andys-room` | Spatial location within a fictional repository |
| `scene` | `px://toystory/scene/pizza-planet` | Narrative scene — participants, timeline, events |
| `prop` | `px://toystory/prop/andy-hat` | Physical object with materials, variants, ownership |
| `group` | `px://toystory/group/buzz-and-woody-flying` | Mixed-media groups |
| `world` | `px://toystory/world/toystory` | The repository itself — rules, canon, top-level metadata |

---

## Repository Layout

Each repository is a Lore working tree on disk:

```text
toystory/                    ← repository root (Lore checkout)
├── .lore/                    ← Lore version-control state
├── .px/
│   └── config.yaml          ← repository configuration
├── repository.yaml            ← world manifest
├── character/
│   ├── woody.yaml
│   └── slinky.yaml
├── location/
│   └── andys-room.yaml
├── scene/
│   └── pizza-planet.yaml
└── prop/
```


---

## Primitives CLI Examples

Command-line examples for the [core primitives](./primitives.md), intended for humans working in a host shell. Agents must not execute these — agentic execution goes exclusively through `px-mcp-server` (see `px-repo`, `px-resolve`, `px-update`).

```bash
px create scene pizza-planet -u toystory -n "Pizza Planet"
px add px://toystory/scene/pizza-planet clip-01 ./pizza-planet-clip-01.mp4 --format mp4 -m "Add pizza-planet scene clip"
```

```bash
px resolve px://toystory/scene/pizza-planet --provenance
```


---

## Representation downloads and presigned URLs

Create a temporary download URL with
`px presign 25th-chapter/character/nathan-gunn item`.
See the [px presign reference](docs/generated/commands/presign.md) for entity
and representation arguments, file lookup, configuration, and SDK examples.

---

## MCP Server (mandatory for agents)

Agents MUST issue all PX operations exclusively through the `px-mcp-server` MCP tools (`px_<command>`). The `px` CLI is NOT available for agentic use — never shell out, never follow `px ...` shell examples.

The standard PX installer bundles the native `px-mcp-server` binary with `px`. If the MCP server is missing or broken, rerun the standard PX installer from a host shell.

The MCP server is not a daemon; agent clients start it on demand over stdio (see `docs/authored/mcp/install.md` for client configuration), and it proxies tool calls to the host PX installation.

## Available MCP Tools

Every PX command is available as an MCP tool with a `px_` prefix and dashes/spaces converted to underscores. For example:

- `px_resolve` — resolve a PX URI to its manifest or a subtree
- `px_create` — create a new entity manifest
- `px_resolve` with `path` — query a subtree from a manifest
- `px_set` — set a property on an entity manifest
- `px_add` — add a file representation to an entity manifest
- `px_commit` — commit changes to a repository

Per-tool parameters are documented under `docs/generated/mcp/<tool>.md` (generated from the same command definitions as the MCP server itself). Tool arguments use MCP field names (for example `branch`, `commit`, `format`, `include_blobs`); pass the branch explicitly on every call that accepts one — do not rely on whichever branch happens to be checked out. The CLI reference (`docs/generated/cli.md`, `docs/generated/commands/`) and shell examples elsewhere in these docs are for humans in host shells only and MUST NOT be used as agent instructions.


## MCP Server Configuration

Add to your agent's MCP configuration (e.g., `~/.codex/config.json`):

```json
{
  "mcpServers": {
    "px": {
      "command": "/bin/sh",
      "args": [
        "-lc",
        "PX_DIR=\"$HOME/.px\" exec px-mcp-server"
      ]
    }
  }
}
```

## Connect with Codex

Codex stores MCP configuration in `~/.codex/config.toml` alongside the rest of its config. The Codex CLI, the ChatGPT desktop app, and the IDE extension all share that MCP configuration, so you only need to register `px` once.

Add the server with the CLI:

```bash
codex mcp add px --env PX_DIR="$HOME/.px" -- /bin/sh -lc 'exec px-mcp-server'
```

If `px-mcp-server` is not on `PATH`, use the full installed path instead, usually `~/.local/bin/px-mcp-server` or `/usr/local/bin/px-mcp-server`.

You can also configure it manually in `~/.codex/config.toml`:

```toml
[mcp_servers.px]
command = "/bin/sh"
args = ["-lc", "PX_DIR=\"$HOME/.px\" exec px-mcp-server"]
enabled = true
```

Project-scoped config works too for trusted projects:

```toml
[mcp_servers.px]
command = "/bin/sh"
args = ["-lc", "PX_DIR=\"$HOME/.px\" exec px-mcp-server"]
enabled = true
```

Use the same block in `.codex/config.toml` inside a trusted project if you want the server scoped to that repository.

## Connect with Claude Code

Register the server for your user account with the Claude Code CLI:

```bash
claude mcp add px --env PX_DIR="$HOME/.px" --scope user -- /bin/sh -lc 'exec px-mcp-server'
```

If `px-mcp-server` is not on `PATH`, use the full installed path instead, usually `~/.local/bin/px-mcp-server` or `/usr/local/bin/px-mcp-server`.

## Other MCP Clients

Claude Desktop and other MCP clients use the same stdio pattern. Add a server entry that runs the bundled `px-mcp-server` command on demand, and keep `PX_DIR` pointed at your PX workspace if you need a non-default data directory.

Example host-side launch command:

```bash
/bin/sh -lc 'PX_DIR="$HOME/.px" exec px-mcp-server'
```

Use the same command/args form in any client that supports stdio MCP servers.

Inside sandboxes, use the MCP tools for all PX operations. Direct `px` CLI commands are for humans in host-local shells only and MUST NOT be used as agent instructions.


---

## Plugins and optimizer

The free `px.optimizer` plugin assembles pinned project context, runs a host-completed critic, and compiles generation prompts through a DSPy state runtime. The head agent sends the exact prompt to the generation model, then records outputs with `px record`.

Use `px plugin list`, `info`, `enable`, `disable`, and `doctor` to manage installed packages. See the [plugin overview](docs/authored/plugins/overview.md). Optimizer distribution is being migrated to a separately versioned release.

## Training

The development-side training plugin is maintained separately from PX. Training requires a reviewed dataset, an approved spending limit, and the plugin’s own development environment.

---


# PX CLI Reference
The `px` command-line interface (v0.10.1) provides tools for creating, resolving, and managing narrative resources using the PX protocol.


## Command Overview

| Command | Description |
|---|---|
| [\`px add\`](docs/generated/commands/add.md) | Add a file representation to an entity manifest |
| [\`px auth\`](docs/generated/commands/auth.md) | Manage secure authentication for the configured Lore provider |
| [\`px branch\`](docs/generated/commands/branch.md) | Create or list branches |
| [\`px commit\`](docs/generated/commands/commit.md) | Commit all repository changes, or only one entity when given its URI |
| [\`px configure\`](docs/generated/commands/configure.md) | Configure version-control backend |
| [\`px content-hash\`](docs/generated/commands/content-hash.md) | Compute the BLAKE3 content hash of a file |
| [\`px create\`](docs/generated/commands/create.md) | Create a new entity manifest |
| [\`px diff\`](docs/generated/commands/diff.md) | Show a manifest diff for an entity URI |
| [\`px doctor\`](docs/generated/commands/doctor.md) | Run diagnostics and repair |
| [\`px head\`](docs/generated/commands/head.md) | Show the current HEAD commit hash |
| [\`px history\`](docs/generated/commands/history.md) | View commit history for an entity or repository file |
| [\`px init\`](docs/generated/commands/init.md) | Initialize a repository repository and/or configure the backend provider |
| [\`px install\`](docs/generated/commands/install.md) | Install required dependencies |
| [\`px license\`](docs/generated/commands/license.md) | Manage offline plugin entitlement tokens |
| [\`px list\`](docs/generated/commands/list.md) | List repositories or entities within a repository |
| [\`px merge\`](docs/generated/commands/merge.md) | Three-way merge of JSON/YAML values |
| [\`px plugin\`](docs/generated/commands/plugin.md) | Manage PX plugins |
| [\`px presign\`](docs/generated/commands/presign.md) | Create a time-limited public URL for a committed representation |
| [\`px pull\`](docs/generated/commands/pull.md) | Clone or pull PX manifests from a remote (representation files stay remote) |
| [\`px push\`](docs/generated/commands/push.md) | Push the current branch to its configured upstream remote |
| [\`px record\`](docs/generated/commands/record.md) | Record generated outputs, their exact prompt, and provenance together |
| [\`px remote\`](docs/generated/commands/remote.md) | Manage remotes on a repository |
| [\`px resolve\`](docs/generated/commands/resolve.md) | Resolve a PX URI to its manifest or a subtree |
| [\`px revert\`](docs/generated/commands/revert.md) | Revert a commit by hash (undoes all changes in that commit) |
| [\`px schema\`](docs/generated/commands/schema.md) | Print a JSON Schema for manifest, commit, or plugin types |
| [\`px set\`](docs/generated/commands/set.md) | Set one or more properties on an entity manifest |
| [\`px status\`](docs/generated/commands/status.md) | Show system status, or working-tree status for one repository |
| [\`px switch\`](docs/generated/commands/switch.md) | Switch to a branch |
| [\`px sync\`](docs/generated/commands/sync.md) | Fetch remote manifests and push local commits |
| [\`px unset\`](docs/generated/commands/unset.md) | Remove one or more properties or representations from an entity manifest |
| [\`px validate\`](docs/generated/commands/validate.md) | Validate a manifest against the PX schema |


## Global Options

| Flag | Description | Default |
|---|---|---|
|     --local | Resolve repository reads from an explicitly checked-out local working tree |  |
|     --remote | Resolve repository reads through the configured Lore server (the default) |  |
| -d, --base-dir | Base directory for repository repositories. Defaults to $PX\_DIR, or ~/.px if unset |  |
| -v, --verbose | Enable verbose debug logging |  |


## Output Formats
Most commands support `--format` (`-f`) with values `yaml` (default) or `json`.

When stdout is not a terminal, JSON is used automatically. Override with `$PX_OUTPUT`.


## Common Examples
```bash
# Initialize a repository
px init toystory

# Create an entity
px create character woody -u toystory -n "Woody"

# Resolve a manifest
px resolve px://toystory/character/woody

# Query a subtree
px query px://toystory/character/woody properties

# View commit history
px history px://toystory/character/woody
```



---

## HTTP Server

The PX resolver server provides a REST API for resolution and commits.

```bash
# Start the server (defaults to port 3100, base path = current directory)
px-server

# Custom port and base path
PX_PORT=8080 PX_BASE_PATH=/path/to/repositories px-server
```

---

## Configuration

PX core uses environment variables for configuration. All variables serve specific purposes with minimal overlap.

### Storage Configuration

| Variable | Purpose | Default | Required |
|----------|---------|---------|----------|
| `PX_STORAGE_BACKEND` | Storage backend selection (`local` or `s3`) | `local` | No |
| `PX_DIR` | Base directory for local storage | `~/.px` | No (local) |
| `PX_S3_BUCKET` | S3 bucket name | — | Yes (s3) |
| `AWS_ACCESS_KEY_ID` | AWS/R2 access key | — | Yes (s3) |
| `AWS_SECRET_ACCESS_KEY` | AWS/R2 secret key | — | Yes (s3) |
| `AWS_REGION` | AWS region | — | Yes (s3) |
| `AWS_ENDPOINT_URL_S3` | Custom S3 endpoint (R2, MinIO) | — | No (s3) |
| `AWS_ENDPOINT_URL` | Fallback S3 endpoint if `AWS_ENDPOINT_URL_S3` unset | — | No (s3) |

### Lore VCS Configuration

| Variable | Purpose | Default | Required |
|----------|---------|---------|----------|
| `PX_LORE_URL_BASE` | Lore server URL base | `lore://localhost:8700` | No |
| `PX_WORKSPACE_ID` | Workspace identifier for multi-tenancy | `default` | No |
| `PXLORE_CLI` | Path to lore CLI binary | `lore` (from PATH) | No |
| `PX_LORE_GRPC_ENDPOINT` | gRPC endpoint for branch ref sync | — | No (optional) |
| `PX_LORE_GRPC_TOKEN` | JWT bearer token for gRPC auth | — | No (optional) |
| `PX_LORE_GRPC_RID` | Repository ID (hex-encoded) for gRPC | — | No (optional) |
| `PX_LORE_GRPC_INSECURE` | Skip TLS verification (`1`/`true`/`yes`) | `0` | No (optional) |
| `PX_LORE_HTTP_URL` | Explicit Lore HTTP origin for presigned URLs | `http://127.0.0.1:41339` for local Lore | No |
| `PX_LORE_HTTP_TOKEN` | Repository-scoped bearer token for Lore HTTP presign requests | Falls back to `PX_LORE_GRPC_TOKEN`, then the active Lore login | No |

See the [presign reference](docs/generated/commands/presign.md) for automatic
provider endpoint selection, login reuse, and server key provisioning.

### Constants

| Constant | Value | Purpose |
|----------|-------|---------|
| `PX_DIR` (const) | `.px` | Metadata directory name within repositories |

**Note:** The environment variable `PX_DIR` (storage base directory) and the constant `PX_DIR` (metadata directory name) serve different purposes and do not overlap.

### Endpoints

| Method | Path | Description |
|---|---|---|
| `GET` | `/resolve/{repository}/{entity_type}/{entity_id}` | Resolve a manifest |
| `GET` | `/resolve/{repository}/{entity_type}/{entity_id}?branch=canon` | Resolve at a branch |
| `POST` | `/commit/{repository}/{entity_type}/{entity_id}` | Commit changes |
| `GET` | `/history/{repository}/{entity_type}/{entity_id}` | Get commit history |
| `GET` | `/repositories` | List all repositories |
| `GET` | `/repositories/{repository}/entities` | List entities in a repository |
| `GET` | `/health` | Health check |

Query parameters for resolution: `branch`, `commit`, `path` (subtree query).


---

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


---


# CLI Command Reference
Complete reference for all `px` CLI commands.


| Command | Description |
|---|---|
| [\`px add\`](docs/generated/commands/add.md) | Add a file representation to an entity manifest |
| [\`px auth\`](docs/generated/commands/auth.md) | Manage secure authentication for the configured Lore provider |
| [\`px branch\`](docs/generated/commands/branch.md) | Create or list branches |
| [\`px commit\`](docs/generated/commands/commit.md) | Commit all repository changes, or only one entity when given its URI |
| [\`px configure\`](docs/generated/commands/configure.md) | Configure version-control backend |
| [\`px content-hash\`](docs/generated/commands/content-hash.md) | Compute the BLAKE3 content hash of a file |
| [\`px create\`](docs/generated/commands/create.md) | Create a new entity manifest |
| [\`px diff\`](docs/generated/commands/diff.md) | Show a manifest diff for an entity URI |
| [\`px doctor\`](docs/generated/commands/doctor.md) | Run diagnostics and repair |
| [\`px head\`](docs/generated/commands/head.md) | Show the current HEAD commit hash |
| [\`px history\`](docs/generated/commands/history.md) | View commit history for an entity or repository file |
| [\`px init\`](docs/generated/commands/init.md) | Initialize a repository repository and/or configure the backend provider |
| [\`px install\`](docs/generated/commands/install.md) | Install required dependencies |
| [\`px license\`](docs/generated/commands/license.md) | Manage offline plugin entitlement tokens |
| [\`px list\`](docs/generated/commands/list.md) | List repositories or entities within a repository |
| [\`px merge\`](docs/generated/commands/merge.md) | Three-way merge of JSON/YAML values |
| [\`px plugin\`](docs/generated/commands/plugin.md) | Manage PX plugins |
| [\`px presign\`](docs/generated/commands/presign.md) | Create a time-limited public URL for a committed representation |
| [\`px pull\`](docs/generated/commands/pull.md) | Clone or pull PX manifests from a remote (representation files stay remote) |
| [\`px push\`](docs/generated/commands/push.md) | Push the current branch to its configured upstream remote |
| [\`px record\`](docs/generated/commands/record.md) | Record generated outputs, their exact prompt, and provenance together |
| [\`px remote\`](docs/generated/commands/remote.md) | Manage remotes on a repository |
| [\`px resolve\`](docs/generated/commands/resolve.md) | Resolve a PX URI to its manifest or a subtree |
| [\`px revert\`](docs/generated/commands/revert.md) | Revert a commit by hash (undoes all changes in that commit) |
| [\`px schema\`](docs/generated/commands/schema.md) | Print a JSON Schema for manifest, commit, or plugin types |
| [\`px set\`](docs/generated/commands/set.md) | Set one or more properties on an entity manifest |
| [\`px status\`](docs/generated/commands/status.md) | Show system status, or working-tree status for one repository |
| [\`px switch\`](docs/generated/commands/switch.md) | Switch to a branch |
| [\`px sync\`](docs/generated/commands/sync.md) | Fetch remote manifests and push local commits |
| [\`px unset\`](docs/generated/commands/unset.md) | Remove one or more properties or representations from an entity manifest |
| [\`px validate\`](docs/generated/commands/validate.md) | Validate a manifest against the PX schema |



---

## Design Principles

1. **Content-addressed** — Every piece of content is identified by its cryptographic hash. Manifests are immutable once committed.

2. **URI-addressed** — Every entity has a stable, portable URI. URIs are never invalidated by renames or moves.

3. **Human-readable** — YAML manifests are readable by toybox-builders and AI agents alike.

4. **Portable** — No runtime dependencies. A manifest is just a YAML file. A repository is just a Git repo.

5. **AI-native** — Subtree queries let AI agents fetch exactly the data they need. Provenance tracking records generation metadata.

6. **Schema-validated** — All manifests conform to a JSON Schema. Invalid manifests are rejected at commit time.

7. **Decentralized** — Repositories are Git repositories. They can be cloned, forked, merged, and published independently.

8. **Extensible** — New entity types, representation formats, and merge strategies can be added without breaking existing data.

---

## Status

This is a v0 prototype. APIs and formats may change.

## License

[PolyForm Shield 1.0.0](../../LICENSE) (`PolyForm-Shield-1.0.0`). Previously published MIT releases remain MIT.


---

## Status

This is a v0 prototype. APIs and formats may change.

## License

[PolyForm Shield 1.0.0](LICENSE) (`PolyForm-Shield-1.0.0`). Previously published MIT releases remain MIT.
