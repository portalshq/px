use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "px", version, about, long_about = None)]
pub struct Cli {
    /// Base directory for repository repositories.
    /// Defaults to $PX_DIR, or ~/.px if unset.
    #[arg(long, short = 'd', global = true, env = "PX_DIR")]
    pub base_dir: Option<PathBuf>,

    /// Enable verbose debug logging.
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,

    /// Resolve repository reads through the configured Lore server (the default).
    // Keep a stable, explicit Clap id.  `push --remote-name <name>` names a
    // Git/Lore destination, while this flag selects server-backed reads.
    #[arg(
        id = "read_remote",
        long = "remote",
        global = true,
        conflicts_with = "local"
    )]
    pub remote: bool,

    /// Resolve repository reads from an explicitly checked-out local working tree.
    #[arg(long, global = true, conflicts_with = "read_remote")]
    pub local: bool,

    #[command(subcommand)]
    pub command: Commands,
}

/// Manage plugins installed in the PX home directory.
#[derive(Subcommand, Debug)]
pub enum PluginCmd {
    /// List installed plugins.
    List,
    /// Show an installed plugin manifest.
    Info { id: String },
    /// Install a plugin from a local directory or a URL with a BLAKE3 checksum.
    Install {
        path: String,
        #[arg(long)]
        blake3: Option<String>,
    },
    /// Upgrade an installed plugin from a local package directory.
    Upgrade { path: String },
    /// Uninstall a plugin.
    Uninstall { id: String },
    /// Enable an installed plugin.
    Enable {
        id: String,
        #[arg(long)]
        repo: Option<String>,
    },
    /// Disable an installed plugin.
    Disable {
        id: String,
        #[arg(long)]
        repo: Option<String>,
    },
    /// Show plugin eligibility and exclusions.
    Doctor,
    /// Return the runtime tool catalog for the MCP gateway.
    #[command(hide = true)]
    Tools {
        #[arg(long, default_value = "json")]
        format: String,
    },
    /// Execute one plugin tool through protocol v1.
    #[command(hide = true)]
    Call {
        id: String,
        tool: String,
        #[arg(long)]
        input: String,
    },
}

/// Offline entitlement token management.
#[derive(Subcommand, Debug)]
pub enum LicenseCmd {
    /// Show locally stored entitlement status.
    Status,
    /// Verify and add a token file using a pinned issuer key.
    Add { token_file: PathBuf },
    /// Remove a locally stored entitlement.
    Remove { id: String },
}

/// Subcommands for `px remote`.
#[derive(Subcommand, Debug)]
pub enum RemoteCmd {
    /// Set the repository's server, overriding the global provider default.
    Set {
        /// Repository name.
        repository: String,
        /// Lore server URL or full repository URL.
        url: String,
    },
    /// Add a remote to a repository repository.
    Add {
        /// Repository name.
        repository: String,
        /// Remote name (e.g., "origin").
        name: String,
        /// Remote URL.
        url: String,
    },
    /// List remotes on a repository repository.
    Ls {
        /// Repository name.
        repository: String,
    },
    /// Remove a remote from a repository repository.
    Rm {
        /// Repository name.
        repository: String,
        /// Remote name to remove.
        name: String,
    },
}

/// Subcommands for `px choose`.
#[derive(Subcommand, Debug)]
pub enum ChooseCmd {
    /// Choose backend provider.
    Backend {
        /// Provider type: local, portals-cloud, or remote.
        provider: String,

        /// Remote URL (required for remote provider).
        #[arg(long)]
        remote_url: Option<String>,

        /// Workspace ID (for remote provider).
        #[arg(long)]
        workspace_id: Option<String>,

        /// Reset the provider configuration file.
        #[arg(long)]
        reset: bool,
    },
}

/// Subcommands for `px backend` (deprecated: use `px configure`).
#[derive(Subcommand, Debug)]
pub enum BackendCmd {
    /// Configure the version-control backend.
    ///
    /// After configuration, existing unversioned repositories in this PX home
    /// are offered an initial commit so their current filesystem state becomes
    /// the repository baseline (unless --no-initial-commit is given).
    #[command(alias = "set")]
    Configure {
        /// Backend type: local or remote.
        backend: String,

        /// Remote endpoint URL (required for remote backend).
        #[arg(long, alias = "remote-url", alias = "remote_url")]
        endpoint: Option<String>,

        /// Workspace ID (for remote backend).
        #[arg(long)]
        workspace_id: Option<String>,

        /// Bootstrap existing repositories with an initial commit without prompting.
        #[arg(long)]
        initial_commit: bool,

        /// Skip bootstrapping existing repositories with an initial commit.
        #[arg(long)]
        no_initial_commit: bool,
    },

    /// Show the current version-control backend configuration.
    Status,
}

/// Unified backend configuration — merges `px choose` + `px backend`.
///
/// `px configure` is the single entry point for selecting and inspecting the
/// version-control backend. It supports all provider types (`local`,
/// `portals-cloud`, `remote`), `remote` URL aliases (`--remote-url` /
/// `--endpoint`), workspace scoping, reset, and the bootstrap flags from
/// `px backend`. Bare `px configure` or `px configure status` shows the
/// current config (like `px status`); `px configure <provider>` sets it.
#[derive(Subcommand, Debug)]
pub enum ConfigureCmd {
    /// Show current backend configuration and connectivity (default when no provider is given).
    Status,
}

#[derive(Debug, Parser)]
pub struct ConfigureArgs {
    /// Provider type: local, portals-cloud, or remote. Positional for ergonomics;
    /// omit to show current config (or use `px configure status`).
    #[arg(value_name = "PROVIDER", conflicts_with = "provider_flag")]
    pub provider: Option<String>,

    /// Provider type flag (alternative to positional `PROVIDER`).
    #[arg(
        long = "provider",
        value_name = "PROVIDER",
        hide = true,
        conflicts_with = "provider"
    )]
    pub provider_flag: Option<String>,

    /// Remote URL (required for `remote`). Aliases: --endpoint, --remote_url.
    #[arg(long, alias = "endpoint", alias = "remote_url", value_name = "URL")]
    pub remote_url: Option<String>,

    /// Workspace ID (for `remote` and `portals-cloud`).
    #[arg(long, alias = "workspace", value_name = "ID")]
    pub workspace_id: Option<String>,

    /// Migrate all existing repository remotes, including custom servers.
    #[arg(long)]
    pub force: bool,

    /// Reset provider configuration before (re)configuring.
    #[arg(long)]
    pub reset: bool,

    /// Bootstrap existing unversioned repositories with an initial commit without prompting.
    #[arg(long)]
    pub initial_commit: bool,

    /// Skip bootstrapping existing repositories.
    #[arg(long)]
    pub no_initial_commit: bool,

    #[command(subcommand)]
    pub cmd: Option<ConfigureCmd>,
}

/// Interactive authentication commands for the configured Lore provider.
#[derive(Subcommand, Debug)]
pub enum AuthCmd {
    /// Sign in through the configured Lore authentication service.
    Login {
        /// Exchange a service-account API key instead of opening a browser.
        #[arg(long)]
        api_key: bool,

        /// Environment variable containing the API key.
        #[arg(long, default_value = "PORTALS_CLOUD_API_KEY", requires = "api_key")]
        api_key_env: String,

        /// Print the login URL without opening a browser.
        #[arg(long, conflicts_with = "api_key")]
        no_browser: bool,
    },
    /// Show the currently cached Lore identity without printing tokens.
    Status,
    /// Remove locally cached Lore credentials.
    Logout,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Manage PX plugins.
    Plugin {
        #[command(subcommand)]
        cmd: PluginCmd,
    },
    /// Manage offline plugin entitlement tokens.
    License {
        #[command(subcommand)]
        cmd: LicenseCmd,
    },
    /// Manage secure authentication for the configured Lore provider.
    Auth {
        /// Authentication operation.
        #[command(subcommand)]
        cmd: AuthCmd,
    },

    /// Browse repositories and preview assets in your browser.
    ///
    /// Starts a local, read-only viewer on 127.0.0.1 that uses your signed-in
    /// Lore identity (`px auth login`) and opens it in your browser. The
    /// viewer polls only the file or directory you are looking at and shows
    /// new revisions as they arrive. Press Ctrl+C to stop it.
    ///
    /// Hidden from the command index and MCP tool list because it is a
    /// long-running human-facing server; it is documented in the README.
    #[command(hide = true)]
    View {
        /// Repository to list in addition to local PX repositories.
        #[arg(long = "repo")]
        repos: Vec<String>,

        /// Port to bind on 127.0.0.1 (0 chooses a free port).
        #[arg(long, default_value_t = 0)]
        port: u16,

        /// Print the viewer URL without opening a browser.
        #[arg(long)]
        no_browser: bool,
    },

    /// Install required dependencies.
    Install {
        /// Target to install: "lore", "mcp", or "uv".
        target: String,
    },

    /// Initialize a repository repository and/or configure the backend provider.
    ///
    /// When a repository name is provided, creates the repository structure
    /// (directories, config, repository manifest, initial commit).
    /// When --provider is given (or no provider is configured), sets up the
    /// backend provider. Both can be combined:
    ///
    ///   px init toystory                     # create repository
    ///   px init toystory --provider local    # create repository + configure provider
    ///   px init --provider local             # configure provider only
    Init {
        /// Repository name. If provided, initializes a new repository repository.
        repository: Option<String>,

        /// Provider type: local, portals-cloud, or remote.
        #[arg(long)]
        provider: Option<String>,

        /// Remote URL (required for remote provider).
        #[arg(long)]
        remote_url: Option<String>,

        /// Workspace ID (for remote provider).
        #[arg(long)]
        workspace_id: Option<String>,

        /// Remote URL to add as origin after init.
        ///
        /// This is deliberately `--origin`: `--remote` selects server-backed
        /// reads globally and must remain unambiguous on every command.
        #[arg(long = "origin")]
        remote: Option<String>,

        /// Reset the provider configuration file.
        #[arg(long)]
        reset: bool,
    },

    /// Configure version-control backend.
    ///
    /// Examples:
    ///   px configure                          # show current config
    ///   px configure status                   # show current config
    ///   px configure local                    # switch to local daemon
    ///   px configure remote --remote-url lore://192.168.0.27:41337
    ///   px configure portals-cloud --workspace-id my-ws
    ///   px configure --provider remote --remote-url lore://host:41337 --reset
    #[command(alias = "config")]
    Configure {
        #[command(flatten)]
        args: ConfigureArgs,
    },

    /// Choose backend provider (deprecated: use `px configure`).
    #[command(hide = true)]
    Choose {
        /// Subcommand for choose.
        #[command(subcommand)]
        cmd: ChooseCmd,
    },

    /// Configure or inspect the version-control backend (deprecated: use `px configure`).
    #[command(hide = true)]
    Backend {
        /// Subcommand for backend.
        #[command(subcommand)]
        cmd: BackendCmd,
    },

    /// Run diagnostics and repair.
    Doctor {
        /// Auto-repair detected issues.
        #[arg(long)]
        repair: bool,
    },

    /// Show system status, or working-tree status for one repository.
    Status {
        /// Repository name.
        repository: Option<String>,
    },

    /// Fetch remote manifests and push local commits.
    Sync {
        /// Repository name.
        repository: String,

        /// Skip files with missing content addresses (e.g., stale .DS_Store from historical commits).
        #[arg(long)]
        skip_missing: bool,

        /// Force push even if branch already exists on remote (bypass fast-forward check).
        #[arg(long)]
        force: bool,
    },

    /// Create a new entity manifest.
    Create {
        /// Entity type (any non-empty string, e.g. character, location, custom-type).
        entity_type: String,

        /// Entity ID (slug). e.g., "woody".
        entity_id: String,

        /// Repository name.
        #[arg(long, short = 'u')]
        repository: String,

        /// Human-readable name.
        #[arg(long, short = 'n')]
        name: String,

        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,

        /// Initial property, as key=value. May be repeated.
        #[arg(long = "set", value_parser = parse_key_value)]
        properties: Vec<(String, String)>,

        /// Commit message.
        #[arg(long, short = 'm')]
        message: Option<String>,
    },

    /// Resolve a PX URI to its manifest or a subtree.
    ///
    /// Fragment queries are supported via the URI:
    ///   px resolve px://toystory/character/woody#references.appears_in
    Resolve {
        /// PX URI. e.g., "px://toystory/character/woody"
        uri: String,

        /// Optional manifest subtree selector. URI fragments take precedence.
        path: Option<String>,

        /// Resolve at a specific branch.
        #[arg(long, conflicts_with = "commit")]
        branch: Option<String>,

        /// Resolve at a specific commit hash.
        #[arg(long, conflicts_with = "branch")]
        commit: Option<String>,

        /// Output format: yaml, json.
        #[arg(long, short = 'f', default_value = "yaml", env = "PX_OUTPUT")]
        format: String,

        /// Include condensed per-file provenance for the manifest and direct representations.
        #[arg(long)]
        provenance: bool,

        /// Hydrate known readable provenance artifacts such as prompts and run records.
        #[arg(long)]
        include_blobs: bool,
    },

    /// Create a time-limited public URL for a committed representation.
    #[command(
        long_about = r#"Create a time-limited public URL for a committed representation.

Pass the entity ID first and the representation name second:

```bash
px presign 25th-chapter/character/nathan-gunn item
```

- `25th-chapter/character/nathan-gunn` identifies the repository, entity type,
  and entity ID. The `px://` prefix is optional.
- `item` is the exact key under the entity manifest's `representations` map.
  It is not a file path or the entity's display name.

The equivalent fully qualified command is:

```bash
px presign px://25th-chapter/character/nathan-gunn item
```

### How the representation is located

PX reads the entity manifest at the selected revision and looks up
`representations.item`. For example:

```yaml
representations:
  item:
    hash: blake3:<content hash>
    format: jpg
    uri: item.jpg
```

Representation URIs are relative to the entity's asset directory, matching
`px add`. For this entity, `uri: item.jpg` resolves to
`character/nathan-gunn/item.jpg` within the repository. Keep `uri: item.jpg`;
there is no need to put the entity ID into the representation URI.

### Revision and lifetime

```bash
px presign 25th-chapter/character/nathan-gunn item \
  --branch main \
  --ttl-seconds 900
```

Use either `--branch` or `--commit`, never both. When neither is supplied, PX
uses the repository's configured default branch, falling back to the global
default branch. Branches are pinned to a commit before PX reads the manifest
and content address. Lore applies its configured lifetime bounds and defaults
when `--ttl-seconds` is omitted.

The manifest and representation file must be committed at the selected
revision, and the content must have been pushed to the Lore server.
External URLs, linked repositories, absolute paths, path traversal, URI
fragments, and unversioned working-tree files are not supported.

### Output

In a terminal, the command prints the URL, expiration, and pinned revision.
When piped or redirected, it emits JSON with `url`, `expires_at`, `revision`,
`repository_id`, `address`, `representation`, and `format`.

The returned URL is a bearer capability: anyone who has it can download the
immutable bytes until it expires. Do not place it in logs, analytics, exception
messages, source control, or long-lived storage.

### Automatic configuration

PX records the Lore HTTP origin in `provider.toml` during backend setup and
backfills older provider configurations automatically. Local Lore uses
`http://127.0.0.1:41339`; standard remote Lore uses the same host on port 41339;
TLS deployments behind port 443 use the same HTTPS origin. Portals Cloud uses
`https://lore.portals.works`. The normal command needs no additional flags:

```bash
px presign 25th-chapter/character/nathan-gunn item
```

Authenticated requests reuse the active `px auth login` / Lore identity.
Only unexpired repository-scoped tokens authorized for the HTTP recipient are
used. Automatic credential reuse requires HTTPS for remote servers; loopback
HTTP is supported for development. No separate HTTP token setup is needed.

Operators with custom proxy layouts can set `http_url` in `provider.toml`.
Explicit `--http-url` or `PX_LORE_HTTP_URL` overrides take precedence.
Bearer-token environment overrides remain available for automation.

### Server setup and signing-key security

New PX-managed local installations create a unique 32-byte signing key in
owner-only server configuration and bind to loopback. Existing managed configs
receive a missing key without replacing existing keys or other settings.
Restart an already running server after its configuration changes.

Standalone development Lore provisions a persistent owner-only `presign.key`
in its configuration directory when no signing key is supplied. Persist this
directory across restarts. Never copy that key into client configuration.

Only Lore uses the key, to sign and validate download capabilities. It is
independent of login tokens, JWT signing keys, and API-key peppers; PX clients
never need it. Keep the key stable across restarts and private to the server.
Server logs omit signing keys and signed query tokens. Signed responses prevent
caching and referrer leakage. Development URLs require network access to the host.

Production / Portals Cloud presign is WIP. PX derives the Cloud HTTP origin,
but deployment still needs a dedicated shared signing key, scoped HTTPS routes,
and query-token-safe logging. Without a supplied production key, presign stays
disabled. These are operator concerns, not end-user flags or secrets.

### SDK methods

All three methods take the entity ID and representation name as their first
two arguments, using the same lookup as the CLI:

- Rust: `Resolver::presign_representation(entity_id, representation, &options)`
  is asynchronous.
- Python: `presign_representation(entity_id, representation, **options)` is
  synchronous.
- TypeScript: `presignRepresentation(entityId, representation, options)` is
  asynchronous.

Python:

```python
from px_sdk import presign_representation

result = presign_representation(
    "25th-chapter/character/nathan-gunn", "character_sheet", branch="episode-1", ttl_seconds=900
)
```

TypeScript:

```typescript
import { presignRepresentation } from "@portalshq/px";

const result = await presignRepresentation(
  "25th-chapter/character/nathan-gunn",
  "character_sheet",
  { branch: "episode-1", ttlSeconds: 900 },
);
```

The SDKs return the same fields as the CLI JSON output.
"#
    )]
    Presign {
        /// Entity ID, e.g. 25th-chapter/character/nathan-gunn. The px:// prefix is optional; fragments are not supported.
        #[arg(value_name = "ENTITY_ID")]
        uri: String,

        /// Representation name (manifest key), e.g. item. Its URI is relative to the entity's asset directory.
        representation: String,

        /// Resolve at a specific branch.
        #[arg(long, conflicts_with = "commit")]
        branch: Option<String>,

        /// Resolve at a specific commit hash.
        #[arg(long, conflicts_with = "branch")]
        commit: Option<String>,

        /// Requested lifetime in seconds; Lore enforces its configured bounds.
        #[arg(long)]
        ttl_seconds: Option<u64>,

        /// Explicit Lore HTTP origin, such as http://127.0.0.1:41339.
        #[arg(long)]
        http_url: Option<String>,

        /// Environment variable containing a repository-scoped bearer token.
        #[arg(long)]
        token_env: Option<String>,

        /// Download the representation after creating its presigned URL. Optionally set its destination.
        #[arg(long, value_name = "OUTPUT", num_args = 0..=1, require_equals = true, default_missing_value = "")]
        download: Option<PathBuf>,

        /// Destination for --download. Defaults to the entity asset directory.
        #[arg(long)]
        output: Option<PathBuf>,
    },

    /// Deprecated: use `px resolve <uri>#<path>` or `px resolve <uri> <path>`.
    #[command(hide = true)]
    Query {
        /// PX URI.
        uri: String,

        /// Dot-notation path. e.g., "appearances.audienceVotes".
        path: String,

        /// Output format: yaml, json.
        #[arg(long, short = 'f', default_value = "json", env = "PX_OUTPUT")]
        format: String,
    },

    /// Commit all repository changes, or only one entity when given its URI.
    Commit {
        /// Repository name or PX entity URI.
        target: String,

        /// Commit message.
        #[arg(long, short = 'm')]
        message: String,

        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,
    },

    /// Record generated outputs, their exact prompt, and provenance together.
    Record {
        /// PX entity URI.
        uri: String,
        /// Branch currently checked out in the repository.
        #[arg(long)]
        branch: String,
        /// Output in KEY=PATH form. Repeat for multiple outputs.
        #[arg(long, required = true)]
        output: Vec<String>,
        /// Exact prompt text sent to the generation model.
        #[arg(long)]
        prompt: String,
        /// Negative prompt, if used.
        #[arg(long)]
        negative_prompt: Option<String>,
        /// Provider reported by the generation tool.
        #[arg(long)]
        provider: Option<String>,
        /// Model identifier reported by the generation tool.
        #[arg(long)]
        model: Option<String>,
        /// JSON object of generation parameters actually used.
        #[arg(long, default_value = "{}")]
        parameters: String,
        /// JSON object of non-default model parameters.
        #[arg(long, default_value = "{}")]
        model_parameters: String,
        /// JSON array of input references with URI, key, hash, and commit.
        #[arg(long, default_value = "[]")]
        input_refs: String,
        /// Generation job identifier, if returned by the provider.
        #[arg(long)]
        job_id: Option<String>,
        /// JSON optimizer or workflow provenance fragment.
        #[arg(long)]
        provenance_json: Option<String>,
        /// Replace existing output representations.
        #[arg(long)]
        replace: bool,
        /// Commit message.
        #[arg(long, short = 'm')]
        message: Option<String>,
        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,
    },

    /// Internal core mutation used by the optimizer feedback tool.
    #[command(hide = true)]
    RecordFeedback {
        #[arg(long)]
        input: String,
    },

    /// View commit history for an entity or repository file.
    ///
    /// The target follows the normal repository/entity convention:
    /// `px history repo/type/id` shows the entity manifest, while
    /// `px history repo/type/id/asset.png` shows an asset in that entity's
    /// directory. A `.yaml` suffix on the entity form is accepted.
    History {
        /// PX URI or repository-relative entity/file target.
        uri: String,

        /// Maximum number of commits to show.
        #[arg(long, short = 'n', default_value = "20")]
        limit: usize,
    },

    /// List repositories or entities within a repository.
    List {
        /// Repository name. Omit to list all repositories.
        repository: Option<String>,

        /// Entity type to list (if repository is specified).
        #[arg(long, short = 't')]
        entity_type: Option<String>,
    },

    /// Create or list branches.
    Branch {
        /// Repository name.
        repository: String,

        /// Branch name to create. Omit to list local branches.
        name: Option<String>,
    },

    /// Set one or more properties on an entity manifest.
    Set {
        /// PX URI.
        uri: String,

        /// Repeating key/value pairs. Keys support dot-notation.
        #[arg(required = true, num_args = 2.., value_names = ["KEY", "VALUE"])]
        values: Vec<String>,

        /// Commit message.
        #[arg(long, short = 'm')]
        message: Option<String>,

        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,
    },

    /// Remove one or more properties or representations from an entity manifest.
    Unset {
        /// PX URI.
        uri: String,

        /// Keys to remove. `representations.<key>` removes a representation.
        #[arg(required = true)]
        keys: Vec<String>,

        /// Commit message.
        #[arg(long, short = 'm')]
        message: Option<String>,

        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,
    },

    /// Add a file representation to an entity manifest.
    #[command(alias = "add-repr")]
    Add {
        /// PX URI.
        uri: String,

        /// Representation key. e.g., "reference_image".
        key: String,

        /// File path to the asset.
        file: PathBuf,

        /// Asset format. e.g., "png", "glb".
        #[arg(long)]
        format: String,

        /// Replace an existing representation only when its content differs.
        #[arg(long)]
        replace: bool,

        /// Commit message.
        #[arg(long, short = 'm')]
        message: Option<String>,

        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,
    },

    /// Revert a commit by hash (undoes all changes in that commit).
    Revert {
        /// Repository name.
        repository: String,

        /// Commit hash to revert.
        #[arg(long, short = 'c')]
        commit: String,

        /// Author identifier.
        #[arg(long, short = 'a', default_value = "px")]
        author: String,
    },

    /// Clone or pull PX manifests from a remote (representation files stay remote).
    ///
    /// If the argument is a URL, the repo is cloned (name is read from the
    /// repo's own config). If it's a repository name, the repo must already
    /// exist locally and its manifests will be updated without downloading assets.
    Pull {
        /// URL (clone) or repository name (pull existing).
        url_or_name: String,

        /// Skip files with missing content addresses (e.g., stale .DS_Store from historical commits).
        #[arg(long)]
        skip_missing: bool,
    },

    /// Push the current branch to its configured upstream remote.
    #[command(alias = "publish")]
    Push {
        /// Repository name.
        repository: String,

        /// Remote name (default: tracking branch's remote, or "origin").
        ///
        /// `--remote` selects server-backed reads globally; use this distinct
        /// spelling to name the push destination.
        #[arg(long = "remote-name", default_value = "origin")]
        remote: String,

        /// Branch to push (default: current branch).
        #[arg(long)]
        branch: Option<String>,

        /// Force push even if branch already exists on remote (bypass fast-forward check).
        #[arg(long)]
        force: bool,
    },

    /// Manage remotes on a repository.
    #[command(subcommand)]
    Remote(RemoteCmd),

    /// Sign a manifest (stub for v0).
    #[command(hide = true)]
    Sign {
        /// PX URI.
        uri: String,
    },

    /// Verify a manifest signature (stub for v0).
    #[command(hide = true)]
    Verify {
        /// PX URI.
        uri: String,
    },

    /// Switch to a branch.
    Switch {
        /// Repository name.
        repository: String,
        /// Branch name to switch to.
        name: String,
    },

    /// Show the current HEAD commit hash.
    #[command(alias = "head-hash", alias = "head_hash")]
    Head {
        /// Repository name.
        repository: String,

        /// Read the head of a specific branch.
        #[arg(long)]
        branch: Option<String>,
    },

    /// Validate a manifest against the PX schema.
    Validate {
        /// PX URI of the entity to validate.
        uri: Option<String>,
        /// Path to a manifest YAML file to validate.
        #[arg(long)]
        file: Option<PathBuf>,
    },

    /// Print a JSON Schema for manifest, commit, or plugin types.
    Schema {
        /// Schema name: 'manifest', 'commit', or 'plugin'.
        name: String,
        /// Output format: json, yaml.
        #[arg(long, short = 'f', default_value = "json")]
        format: String,
    },

    /// Show a manifest diff for an entity URI.
    Diff {
        /// PX URI. The px:// prefix is optional.
        uri: String,
        /// Base branch.
        #[arg(long, conflicts_with = "base_commit")]
        base_branch: Option<String>,
        /// Candidate branch.
        #[arg(long, conflicts_with = "candidate_commit")]
        candidate_branch: Option<String>,
        /// Base commit.
        #[arg(long, conflicts_with = "base_branch")]
        base_commit: Option<String>,
        /// Candidate commit.
        #[arg(long, conflicts_with = "candidate_branch")]
        candidate_commit: Option<String>,
        /// Output format: json, yaml.
        #[arg(long, short = 'f', default_value = "yaml")]
        format: String,
    },

    /// Three-way merge of JSON/YAML values.
    Merge {
        /// Base (common ancestor) file.
        base: PathBuf,
        /// Current (ours) file.
        current: PathBuf,
        /// Proposed (theirs) file.
        proposed: PathBuf,
        /// Output format: json, yaml.
        #[arg(long, short = 'f', default_value = "yaml")]
        format: String,
    },

    /// Compute the BLAKE3 content hash of a file.
    ContentHash {
        /// Path to the file to hash.
        file: PathBuf,
    },
}

fn parse_key_value(input: &str) -> Result<(String, String), String> {
    input
        .split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .ok_or_else(|| "expected key=value".to_string())
}

#[cfg(test)]
mod tests {
    use super::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn presign_download_accepts_an_optional_destination() {
        let cli = Cli::try_parse_from([
            "px",
            "presign",
            "repo/type/id",
            "portrait",
            "--download=/tmp/portrait.png",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Commands::Presign { download: Some(path), .. } if path.as_os_str() == "/tmp/portrait.png"
        ));
    }
}
