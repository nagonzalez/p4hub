pub mod cache;
pub mod cli;
pub mod mock;

use std::collections::HashSet;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Error)]
pub enum P4Error {
    #[error("p4 CLI execution failed: {0}")]
    CommandFailed(String),
    #[error("failed to parse p4 output: {0}")]
    ParseError(String),
    /// Caller-supplied input (e.g. depot filter or changelist limit) is not
    /// safe or valid to forward to `p4`; surfaces as HTTP 400 / MCP -32602.
    #[error("invalid request input: {0}")]
    InvalidInput(String),
    /// Configured `P4USER` lacks required Perforce permissions (e.g. `admin`
    /// or `super` for `p4 property`); surfaces as HTTP 403 / MCP -32003.
    #[error("permission denied: {0}")]
    PermissionDenied(String),
}

/// Perforce `p4 property` name storing an operator-edited `commitGroup` label.
pub const COMMIT_GROUP_PROPERTY: &str = "p4hub.commitGroup";
/// Maximum allowed length for a `commitGroup` display label.
pub const MAX_COMMIT_GROUP_LEN: usize = 64;

/// Result returned after updating a commit server's `p4hub.commitGroup` label.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetCommitGroupResult {
    /// `ServerID` of the commit server whose label was updated.
    pub server_id: String,
    /// Previous `commitGroup` label before the update.
    pub previous_commit_group: String,
    /// New `commitGroup` label persisted in Perforce.
    pub commit_group: String,
    /// Perforce property name written (`p4hub.commitGroup`).
    pub property: String,
}

/// Every official Helix Core server/service role reported by `p4 servers`.
///
/// Serialized as kebab-case JSON identifiers (`commit-server`,
/// `forwarding-replica`, ...). `BuildServer` additionally accepts the legacy
/// `build-replica` identifier on deserialization.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ServerRole {
    /// Standard (standalone) Server.
    Standard,
    /// Commit Server.
    CommitServer,
    /// Edge Server.
    EdgeServer,
    /// Forwarding Replica.
    ForwardingReplica,
    /// Replica.
    Replica,
    /// Build Server (legacy `build-replica` alias accepted).
    #[serde(alias = "build-replica")]
    BuildServer,
    /// Standby.
    Standby,
    /// Forwarding Standby.
    ForwardingStandby,
    /// Depot Master.
    DepotMaster,
    /// Depot Standby.
    DepotStandby,
    /// Workspace Server.
    WorkspaceServer,
    /// P4AUTH Server.
    #[serde(rename = "p4auth")]
    P4Auth,
    /// P4CHANGE Server.
    #[serde(rename = "p4change")]
    P4Change,
    /// Proxy (`p4p`).
    Proxy,
    /// Broker (`p4broker`).
    Broker,
}

impl ServerRole {
    /// True when this role can root a commit group as a primary/root server
    /// (a parentless Standard, Commit, or Depot Master server).
    pub fn is_commit_root(&self) -> bool {
        matches!(
            self,
            ServerRole::CommitServer | ServerRole::Standard | ServerRole::DepotMaster
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerNode {
    pub id: String,
    pub name: String,
    /// Commit group this server belongs to: the commit root's `ServerID`
    /// (e.g. `p4-commit-01`). For a commit root itself this equals its own
    /// [`ServerNode::server_id`].
    ///
    /// Together with [`ServerNode::server_id`] this forms the composite
    /// `(commitGroup, serverId)` identity used to de-duplicate servers and to
    /// group parent/child topology: two independent commit groups may reuse
    /// the same `ServerID` values without colliding.
    pub commit_group: String,
    /// The server's own `ServerID` as reported by `p4 -ztag info` /
    /// `p4 -ztag servers`.
    pub server_id: String,
    pub role: ServerRole,
    pub region: String,
    pub address: String,
    pub version: String,
    pub status: HealthStatus,
    pub parent_id: Option<String>,
    pub replication_lag_ms: u64,
    pub active_users: u32,
    pub active_commands: u32,
    pub uptime_seconds: u64,
    pub cpu_percent: f32,
    pub memory_percent: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopologySummary {
    pub total_servers: usize,
    pub commit_server_count: usize,
    pub healthy_servers: usize,
    pub degraded_servers: usize,
    pub offline_servers: usize,
    pub total_active_users: u32,
    pub total_active_commands: u32,
    pub max_replication_lag_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommitServerGroup {
    /// Commit group identifier (the commit root's `ServerID`).
    pub commit_group: String,
    /// The commit root's own `ServerID`.
    pub server_id: String,
    pub commit_server: ServerNode,
    pub members: Vec<ServerNode>,
    pub member_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Depot {
    /// Identifier of the commit server this depot lives on (`ServerID`).
    ///
    /// p4hub is multi-commit-server first: every Perforce entity carries the
    /// originating commit server so list views can show and filter by it.
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this depot's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server this depot lives on.
    pub server_id: String,
    pub name: String,
    /// Last modification time reported by `p4 -ztag depots` (`time`).
    pub time: Option<i64>,
    pub depot_type: String,
    /// Remote server reference (e.g. `public.perforce.com:1666`) for remote depots.
    pub extra: Option<String>,
    pub map: String,
    pub description: String,
    /// Maximum stream depth; only present for stream-type depots.
    pub stream_depth: Option<u32>,
    /// Spec mapping for spec-type depots (`specMap`).
    pub spec_map: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Stream {
    /// Identifier of the commit server this stream lives on (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this stream's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server this stream lives on.
    pub server_id: String,
    pub stream: String,
    /// Last update time reported by `p4 -ztag streams` (`update`).
    pub update: Option<i64>,
    /// Last access time reported by `p4 -ztag streams` (`access`).
    pub access: Option<i64>,
    pub owner: String,
    pub name: String,
    pub depot: String,
    pub parent: Option<String>,
    pub stream_type: String,
    pub description: String,
    /// Space-separated stream options (e.g. `allsubmit unlocked`).
    pub options: Option<String>,
    /// Raw `firmerThanParent` flag as reported by p4 (`true`/`false`).
    pub firmer_than_parent: Option<String>,
    pub change_flows_to_parent: Option<bool>,
    pub change_flows_from_parent: Option<bool>,
    pub base_parent: Option<String>,
    pub parent_view: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Changelist {
    /// Identifier of the commit server this changelist was submitted to
    /// (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this changelist's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server this changelist was submitted to.
    pub server_id: String,
    /// Changelist number reported by `p4 -ztag changes` (`change`).
    pub change: u64,
    /// Submit/create time reported by `p4 -ztag changes` (`time`); numbered
    /// pending changelists report their creation time here.
    pub time: Option<i64>,
    pub user: String,
    pub client: String,
    /// Raw `status` value as reported by `p4 changes` (`submitted`, `pending`,
    /// `suspended`, ...). `new` only appears in an unsaved `p4 change -o` form
    /// and is never emitted by `p4 changes`.
    pub status: String,
    /// Change type as reported by p4 (`public`, `restricted`, ...).
    pub change_type: Option<String>,
    /// Depot path associated with the changelist, when reported.
    pub path: Option<String>,
    /// Changelist description, mapped from the multiline `desc` field and
    /// made multiline-safe by [`parse_ztag`](crate::p4::cli::parse_ztag).
    pub description: String,
}

/// A read-only per-path summary reported by `p4 -ztag sizes -s`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PathSize {
    /// Identifier of the commit server this size summary was queried from
    /// (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this commit server belongs to;
    /// `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server this size summary was queried from.
    pub server_id: String,
    /// Depot/path spec reported by `p4 -ztag sizes -s` (`path`).
    pub path: String,
    /// Total number of files under `path` (`fileCount`).
    pub file_count: u64,
    /// Total size in bytes under `path` (`fileSize`).
    pub file_size: u64,
    /// Optional block count (`blockCount`), when reported by `p4 sizes`.
    pub block_count: Option<u64>,
    /// Optional error message when querying this commit server failed (for
    /// example insufficient permissions or missing path). When `Some`, other
    /// commit servers still return normally.
    pub error: Option<String>,
}

/// A read-only entry of the Perforce triggers table, as reported by
/// `p4 -ztag triggers -o`.
///
/// `p4 -ztag triggers -o` prints the triggers spec as a single record whose
/// indexed `Triggers0`, `Triggers1`, ... fields each hold one
/// `<name> <type> <path> <command>` table entry. Every entry is preserved in
/// table order (a trigger name may legitimately repeat on consecutive lines
/// to map additional paths), so entries carry their `TriggersN` index.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    /// Identifier of the commit server this trigger was read from
    /// (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this trigger's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server this trigger was read from.
    pub server_id: String,
    /// Position of this entry in the commit server's triggers table, parsed
    /// from the numeric suffix of its `TriggersN` `-ztag` field.
    pub index: usize,
    /// Trigger name (first token of the `TriggersN` entry).
    pub name: String,
    /// Trigger type (second token), e.g. `change-commit`, `change-content`,
    /// `change-submit`, `change-spec`, `form-in`, `form-out`, `spec-init`,
    /// or `spec-sync`.
    pub trigger_type: String,
    /// Depot/file path the trigger applies to (third token of the entry).
    pub path: String,
    /// Command invoked by the trigger (everything after the path token,
    /// re-joined with single spaces).
    pub command: String,
    /// Raw `TriggersN` spec line this entry was parsed from, for display and
    /// debugging fidelity.
    pub raw: String,
}

/// One parsed line from the `Protections` table of `p4 -ztag protect -o`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProtectEntry {
    /// Zero-based entry index from the `p4 -ztag` key (e.g. `Protections0` -> `0`).
    pub index: usize,
    /// Access level / permission token (e.g. `list`, `read`, `open`, `write`,
    /// `admin`, `super`, `review`, `owner`, `=read`, `=open`, `=write`,
    /// `=branch`).
    pub access: String,
    /// Entity kind (`user` or `group`).
    pub kind: String,
    /// User name, group name, or `*`.
    pub name: String,
    /// Host / IP / CIDR specification (e.g. `*`, `10.0.0.0/8`).
    pub host: String,
    /// Depot path pattern (including leading `-` exclusion if present, or
    /// quoted path with spaces).
    pub path: String,
    /// Verbatim raw value reported by `p4 -ztag protect -o` for this entry.
    pub raw: String,
}

/// Read-only protections table returned by `p4 -ztag protect -o` for one
/// commit server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProtectTable {
    /// Identifier of the commit server this protections table belongs to (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this commit server belongs to.
    pub commit_group: String,
    /// `ServerID` of the commit server this protections table belongs to.
    pub server_id: String,
    /// Optional `Update` field reported by `p4 -ztag protect -o`.
    pub update: Option<String>,
    /// Optional `Description` field reported by `p4 -ztag protect -o`.
    pub description: Option<String>,
    /// Optional `SubProtections` field reported by `p4 -ztag protect -o`.
    pub sub_protections: Option<String>,
    /// Parsed `Protections0..N` entries in table order.
    pub protections: Vec<ProtectEntry>,
    /// Optional error message when reading this commit server's protections
    /// table failed (e.g. insufficient `super`/`admin` permissions). Other
    /// commit servers still return their tables cleanly.
    pub error: Option<String>,
}

/// One license entry for a commit server, merging the two strictly
/// read-only probes `p4 -ztag license -o` (license spec detail) and
/// `p4 -ztag license -u` (server usage / limit detail).
///
/// An unlicensed server fails `license -o` but still answers `license -u`,
/// so the spec fields stay `None` / [`License::capabilities`] empty while the
/// usage fields report the free-tier limits. When both probes fail the
/// commit server contributes no entry at all.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct License {
    /// Identifier of the commit server reporting this license entry
    /// (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this license entry's commit
    /// server belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server reporting this license entry.
    pub server_id: String,
    // --- `p4 -ztag license -o` license spec fields ---
    /// License name reported by `p4 -ztag license -o` (`License`), e.g.
    /// `osdc`; `None` when the server is unlicensed or the probe failed.
    pub license: Option<String>,
    /// Raw license expiration string as reported by p4 (`License-Expires` /
    /// `licenseExpires`), e.g. `2027/06/30`; `None` when permanent or omitted.
    pub license_expires: Option<String>,
    /// Raw support expiration string as reported by p4 (`Support-Expires` /
    /// `supportExpires`); `None` when omitted.
    pub support_expires: Option<String>,
    /// Customer name reported by p4 (`Customer`).
    pub customer: Option<String>,
    /// Application name reported by p4 (`Application`).
    pub application: Option<String>,
    /// Licensed IP address reported by p4 (`IPaddress`), e.g. `any`.
    pub ip_address: Option<String>,
    /// Licensed platform reported by p4 (`Platform`), e.g. `linux-x64`.
    pub platform: Option<String>,
    /// Raw licensed user count reported by p4 (`Users`).
    pub users: Option<String>,
    /// Raw licensed client count reported by p4 (`Clients`).
    pub clients: Option<String>,
    /// Raw licensed file count reported by p4 (`Files`).
    pub files: Option<String>,
    /// Licensed capabilities reported by p4 (`Capabilities*`), ordered by
    /// capability key; empty when unlicensed or not reported.
    pub capabilities: Vec<String>,
    // --- `p4 -ztag license -u` usage / limit fields ---
    /// Whether the server is licensed, as reported by `p4 -ztag license -u`
    /// (`isLicensed`); `None` when the probe failed or omitted the field.
    pub is_licensed: Option<bool>,
    /// Current user count reported by p4 (`userCount`).
    pub user_count: Option<i64>,
    /// User limit reported by p4 (`userLimit`).
    pub user_limit: Option<i64>,
    /// Current client workspace count reported by p4 (`clientCount`).
    pub client_count: Option<i64>,
    /// Client workspace limit reported by p4 (`clientLimit`).
    pub client_limit: Option<i64>,
    /// Current filed file count reported by p4 (`fileCount`).
    pub file_count: Option<i64>,
    /// File limit reported by p4 (`fileLimit`).
    pub file_limit: Option<i64>,
    /// Current repository count reported by p4 (`repoCount`).
    pub repo_count: Option<i64>,
    /// Repository limit reported by p4 (`repoLimit`).
    pub repo_limit: Option<i64>,
    /// Raw license time remaining string as reported by p4
    /// (`licenseTimeRemaining`); `None` when omitted.
    pub license_time_remaining: Option<String>,
}

/// One monitored Perforce server process, as reported by the read-only
/// `p4 -ztag monitor show -a -l` command. The fields mirror the real Helix
/// Core `p4 monitor show` ztag schema: `id` (PID), `status`, `user`, `time`
/// (elapsed `HH:MM:SS` duration), `prog`, and `args` (reported by `-a`).
/// Fields like `client`/`host` require `-e` and are therefore not reported.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MonitorProcess {
    /// Identifier of the commit server reporting this process (`ServerID`).
    ///
    /// p4hub is multi-commit-server first: every Perforce entity carries the
    /// originating commit server so list views can show and filter by it.
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this process's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server reporting this process.
    pub server_id: String,
    /// Process identifier reported by `p4 monitor show` (`id`, the PID).
    pub id: u64,
    /// Raw status character as reported by p4 (`status`): `R`, `I`, `B`,
    /// `T`, `P`, ... Keep the raw value; UI layers map known codes to labels.
    pub status: String,
    /// User who started the monitored process (`user`).
    pub user: String,
    /// Elapsed run time reported by `p4 monitor show` (`time`), formatted as
    /// `HH:MM:SS`; optional when the server omits it.
    pub time: Option<String>,
    /// Program of the monitored process (`prog`, e.g. `p4`).
    pub prog: String,
    /// Command arguments reported by `-a` (`args`, e.g. `submit -c 48233`);
    /// optional when the process has no arguments or the server omits them.
    pub args: Option<String>,
}

/// One Perforce server upgrade step as reported by the strictly read-only
/// `p4 -ztag upgrades` command.
///
/// The fields mirror the real Helix Core `p4 upgrades` ztag schema: `upgrade`
/// (the step name), `state` (`needed`, `pending`, `running`, `completed`,
/// `isolated`, or `failed`), plus the `began`/`finished` unix epoch timestamps
/// servers only report for steps that actually started or completed (e.g.
/// deprecated placeholder steps report only `state`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeStep {
    /// Identifier of the commit server reporting this upgrade step
    /// (`ServerID`).
    ///
    /// p4hub is multi-commit-server first: every Perforce entity carries the
    /// originating commit server so list views can show and filter by it.
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this upgrade step's commit
    /// server belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server reporting this upgrade step.
    pub server_id: String,
    /// Upgrade step name reported by `p4 upgrades` (`upgrade`, e.g.
    /// `SplitInteg`). Step names are not guaranteed unique (deprecated
    /// placeholder steps repeat), so consumers must not key rows by name
    /// alone.
    pub upgrade: String,
    /// Raw state as reported by p4 (`state`): `needed`, `pending`, `running`,
    /// `completed`, `isolated`, or `failed`. Keep the raw value; UI layers map
    /// known states to labels/badges.
    pub state: String,
    /// Unix epoch seconds when the step began (`began`); optional because
    /// servers omit it for steps that have not started (or ever ran, like
    /// deprecated placeholders).
    pub began: Option<i64>,
    /// Unix epoch seconds when the step finished (`finished`); optional
    /// because servers omit it until the step completes (a `running` step
    /// reports `began` but no `finished`).
    pub finished: Option<i64>,
}

/// A Perforce user as reported by `p4 -ztag users`, tagged with the commit
/// server that reported it.
///
/// Mirrors the complete field set real `p4 -ztag users` output can report.
/// `Option` fields are those real servers omit for some users (service
/// accounts commonly have no `email` or `FullName`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct P4User {
    /// Commit server that reported this user (`ServerID` / commit root name).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this user's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server that reported this user.
    pub server_id: String,
    /// User name reported by `p4 -ztag users` (`User`).
    pub user: String,
    /// Email address reported by `p4 -ztag users` (`email`); optional.
    pub email: Option<String>,
    /// Full name reported by `p4 -ztag users` (`FullName`); optional.
    pub full_name: Option<String>,
    /// Epoch seconds when the user object was last updated (`Update`).
    pub update: Option<i64>,
    /// Epoch seconds of the user's last server access (`Access`).
    pub access: Option<i64>,
    /// Number of times the user has accessed the server (`AccessCount`).
    pub access_count: Option<u64>,
    /// User type reported by `p4 -ztag users` (`Type`: `regular`, `service`,
    /// `monitor`, ...); optional.
    pub user_type: Option<String>,
    /// Authentication method reported by `p4 -ztag users` (`AuthMethod`:
    /// `perforce`, `ldap`, `winid`, `sso`, `none`, ...); optional.
    pub auth_method: Option<String>,
}

/// A Perforce client workspace as reported by `p4 -ztag clients`, tagged with
/// the commit server that reported it.
///
/// Mirrors the complete field set real `p4 -ztag clients` output can report.
/// `Option` fields are those real servers omit for some clients: CI/service
/// workspaces commonly have no `Stream`, `Description`, or `Root`, and
/// `Type`, `StreamAtChange`, `Backup`, and the client-bound `ServerID` only
/// appear under some conditions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClientWorkspace {
    /// Commit server that reported this workspace (`ServerID` / commit root name).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this workspace's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server that reported this workspace.
    pub server_id: String,
    /// Client workspace name reported by `p4 -ztag clients` (`client`).
    pub client: String,
    /// Owner reported by `p4 -ztag clients` (`Owner`).
    pub owner: String,
    /// Client host reported by `p4 -ztag clients` (`Host`); optional.
    pub host: Option<String>,
    /// Client root path reported by `p4 -ztag clients` (`Root`); optional.
    pub root: Option<String>,
    /// Stream spec-feeding path for stream clients (`Stream`); `null` for
    /// non-stream (View-based) clients.
    pub stream: Option<String>,
    /// Workspace description, mapped from the multiline `Description` field
    /// and made multiline-safe by [`parse_ztag`](crate::p4::cli::parse_ztag).
    pub description: String,
    /// Space-separated client options reported by `p4 -ztag clients`
    /// (`Options`: `noallwrite`, `noclobber`, `nocompress`, `unlocked`,
    /// `nomodtime`, `normdir`, ...).
    pub options: Option<String>,
    /// Submit options reported by `p4 -ztag clients` (`SubmitOptions`:
    /// `submitunchanged`, `submitready`, `submit+flush`, ...).
    pub submit_options: Option<String>,
    /// Line-ending policy reported by `p4 -ztag clients` (`LineEnd`: `local`,
    /// `unicode`, `same`).
    pub line_end: Option<String>,
    /// Client type reported by `p4 -ztag clients` (`Type`: `writeable`,
    /// `readonly`, `partitioned`, or `graph`); optional, omitted by real
    /// servers for many clients.
    pub client_type: Option<String>,
    /// Change the stream client is synced at (`StreamAtChange`); optional,
    /// only reported under some conditions.
    pub stream_at_change: Option<i64>,
    /// Backup flag reported by `p4 -ztag clients` (`Backup`: `enable` or
    /// `disable`); optional.
    pub backup: Option<String>,
    /// Client-bound `ServerID` reported by `p4 -ztag clients`: the server the
    /// client spec is bound to, which can differ from the commit server that
    /// reported this record; optional.
    pub client_server_id: Option<String>,
    /// Epoch seconds when the workspace spec was last updated (`Update`).
    pub update: Option<i64>,
    /// Epoch seconds of the workspace's last access (`Access`).
    pub access: Option<i64>,
}

/// One branch/merge provenance entry attached to a stream spec revision, from
/// the comma-indexed `how<N,M>` / `stream<N,M>` / `field<N,M>` /
/// `startFromChange<N,M>` / `endFromChange<N,M>` sub-fields real
/// `p4 -ztag streamlog` output reports for branch actions.
///
/// All fields are optional: real servers omit the whole provenance block for
/// most revisions and only report the sub-fields that apply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamLogBranch {
    /// Direction reported by `how<N,M>` (`branch into` / `branch from`).
    pub how: Option<String>,
    /// Peer stream involved in the branch (`stream<N,M>`); optional.
    pub stream: Option<String>,
    /// Stream spec field carried over (`field<N,M>`, e.g. `Paths`);
    /// optional.
    pub field: Option<String>,
    /// Starting change reported by `startFromChange<N,M>`; the literal
    /// `default` or a change number; optional.
    pub start_from_change: Option<String>,
    /// Ending change reported by `endFromChange<N,M>`; optional.
    pub end_from_change: Option<String>,
}

/// One revision of a stream spec as reported by `p4 -ztag streamlog <stream>`.
///
/// Mirrors the complete indexed field set (`change<N>`, `action<N>`,
/// `time<N>`, `user<N>`, `client<N>`, `associatedChange<N>`, `desc<N>`) plus
/// the optional comma-indexed branch provenance sub-fields. `Option` fields
/// are those real servers omit for some revisions (for example unsubmitted
/// edits report no `change`/`associatedChange`, and `user`/`client` are only
/// reported when a user saved the spec).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StreamLogRevision {
    /// Zero-based revision index within the stream spec history; `p4`
    /// reports revisions newest-first, so `0` is the newest revision.
    pub revision: u32,
    /// Change number reported by `change<N>`; `null` for revisions p4 does
    /// not attribute to a changelist.
    pub change: Option<u64>,
    /// Action reported by `action<N>` (`add`, `edit`, `branch`, ...).
    pub action: String,
    /// Epoch seconds reported by `time<N>`.
    pub time: Option<i64>,
    /// User who saved the revision (`user<N>`); optional.
    pub user: Option<String>,
    /// Client workspace the revision was saved from (`client<N>`);
    /// optional.
    pub client: Option<String>,
    /// Associated changelist reported by `associatedChange<N>`; `null` when
    /// p4 does not report one.
    pub associated_change: Option<u64>,
    /// Multiline-safe revision description mapped from `desc<N>` and made
    /// multiline-safe by [`parse_ztag`](crate::p4::cli::parse_ztag).
    pub description: String,
    /// Branch/merge provenance entries (comma-indexed `how`/`stream`/`field`
    /// sub-fields); empty for revisions p4 reports without provenance.
    pub branches: Vec<StreamLogBranch>,
}

/// The stream spec history of one stream on one commit server, as reported by
/// `p4 -ztag streamlog <stream>`.
///
/// Mirrors the complete field set real `p4 -ztag streamlog` output reports:
/// the `stream` spec path plus the indexed per-revision fields, tagged with
/// the commit server that reported the history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StreamLogEntry {
    /// Commit server that reported this stream's history (`ServerID`).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this stream's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server that reported this stream's history.
    pub server_id: String,
    /// Stream spec path reported by the `stream` field (e.g. `//game/main`).
    pub stream: String,
    /// Stream spec revisions, newest-first (p4 order).
    pub revisions: Vec<StreamLogRevision>,
}

/// A Perforce group as reported by `p4 -ztag groups`, tagged with the commit
/// server that reported it.
///
/// Mirrors the complete field set real `p4 -ztag groups` output reports:
/// `group`, `maxResults`, `maxScanRows`, `maxLockTime`, `maxOpenFiles`,
/// `timeout`, `passwordTimeout`, `isSubGroup`, `isOwner`, and `isUser`. The
/// `Option` fields (`maxMemory`, `user`, ...) are those only some server
/// versions/configurations (e.g. LDAP-backed groups) report.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct P4Group {
    /// Commit server that reported this group (`ServerID` / commit root name).
    pub commit_server: String,
    /// Commit group (commit root `ServerID`) this group's commit server
    /// belongs to; `?commitGroup=` / `?commitServer=` filters match it.
    pub commit_group: String,
    /// `ServerID` of the commit server that reported this group.
    pub server_id: String,
    /// Group name reported by `p4 -ztag groups` (`group`).
    pub group: String,
    /// Maximum results reported for this group (`maxResults`); optional.
    pub max_results: Option<i64>,
    /// Maximum scan rows reported for this group (`maxScanRows`); optional.
    pub max_scan_rows: Option<i64>,
    /// Maximum lock time in seconds (`maxLockTime`); optional.
    pub max_lock_time: Option<i64>,
    /// Maximum open files reported for this group (`maxOpenFiles`); optional.
    pub max_open_files: Option<i64>,
    /// Idle timeout in seconds (`timeout`); optional.
    pub timeout: Option<i64>,
    /// Password timeout in hours (`passwordTimeout`); optional.
    pub password_timeout: Option<i64>,
    /// Whether this group is a subgroup (`isSubGroup`); optional.
    pub is_sub_group: Option<bool>,
    /// Owner role flag reported by the server (`isOwner`); optional.
    pub is_owner: Option<bool>,
    /// User role flag reported by the server (`isUser`); optional.
    pub is_user: Option<bool>,
    /// Maximum memory reported for this group (`maxMemory`); only reported by
    /// some server versions/configurations.
    pub max_memory: Option<i64>,
    /// User associated with this group (`user`, e.g. an LDAP-bound account);
    /// only reported by some server versions/configurations.
    pub user: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopologySnapshot {
    pub provider: String,
    pub summary: TopologySummary,
    pub servers: Vec<ServerNode>,
    /// Servers grouped under each commit server, supporting multi-commit environments.
    pub groups: Vec<CommitServerGroup>,
}

/// True when a node can root its own commit group: a `standard`,
/// `commit-server`, or `depot-master` server with **no** `parent_id`.
///
/// A root-capable role that reports a parent (e.g. a `standard` or
/// `depot-master` server replicating from a commit server) is a downstream
/// member of its parent's tree, never a root of its own group.
fn is_primary_root(node: &ServerNode) -> bool {
    node.parent_id.is_none() && node.role.is_commit_root()
}

/// Returns the effective commit group identifier of `node`.
///
/// Falls back to the node's own `id` when no explicit `commit_group` has been
/// stamped yet, so grouping and de-duplication work on raw provider output.
pub fn commit_group_of(node: &ServerNode) -> &str {
    if node.commit_group.is_empty() {
        &node.id
    } else {
        &node.commit_group
    }
}

/// Walks the `parent_id` chain from `start` toward its commit server root.
///
/// Parent lookups are scoped to the current node's own effective commit
/// group (`commit_group_of`) whenever it has one, so a duplicated downstream
/// `ServerID` (e.g. a `shared-edge` present in two commit groups) can never
/// resolve through a node belonging to a different commit group. Grouped
/// lookups match either the parent's `id` or its effective `server_id`.
/// Nodes without an explicit `commit_group` resolve by `id` alone
/// (legacy/unordered payloads).
///
/// Returns the root [`ServerNode`] itself, or `None` when the chain hits a
/// cycle, a dangling parent reference, or a node that is not a primary root (a
/// parentless commit/standard/depot-master server), so callers can safely skip
/// the node. Root-capable roles that still have a `parent_id` are walked
/// through to the true parentless root.
fn resolve_commit_root_node<'a>(
    servers: &'a [ServerNode],
    start: &'a ServerNode,
) -> Option<&'a ServerNode> {
    let mut current = start;
    // Cycle detection is keyed by the composite `(commitGroup, id)` identity so
    // two nodes sharing a `ServerID` in different commit groups never break
    // each other's traversal.
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    loop {
        if is_primary_root(current) {
            return Some(current);
        }
        if !seen.insert((commit_group_of(current), current.id.as_str())) {
            return None;
        }
        let parent_id = current.parent_id.as_deref()?;
        let current_group = current.commit_group.as_str();
        // A parent may be referenced either by its `id` or by its
        // provider-reported effective `server_id` (mirrors
        // `is_composite_key_of`). Grouped lookups compare against
        // `commit_group_of(s)` (not the raw `commit_group`) so an unstamped
        // commit root still resolves via its own `id`; legacy (unstamped)
        // lookups stay unscoped, matching by `id`/`server_id` alone.
        let matches_parent =
            |s: &&ServerNode| s.id == parent_id || effective_server_id(s) == parent_id;
        current = if current_group.is_empty() {
            servers.iter().find(matches_parent)?
        } else {
            servers
                .iter()
                .filter(|s| commit_group_of(s) == current_group)
                .find(matches_parent)?
        };
    }
}

/// Returns the effective server identity of `node`: its reported `server_id`
/// when the provider reports one separately, otherwise its `id`.
fn effective_server_id(node: &ServerNode) -> &str {
    if node.server_id.is_empty() {
        &node.id
    } else {
        &node.server_id
    }
}

/// Stamps the composite `(commitGroup, serverId)` identity onto every node.
///
/// `commit_group` defaults to the commit root's effective commit group (the
/// root's own `commit_group` when the provider reported one explicitly,
/// otherwise its `ServerID`) for a commit root and for downstream servers;
/// nodes whose root cannot be resolved (cycles, dangling parents,
/// non-root-capable orphans such as P4AUTH services) default to their own
/// `id`. Existing non-empty values are preserved, and `server_id` defaults to
/// the node's `id` when the provider did not report one separately.
pub fn stamp_commit_groups(servers: &mut [ServerNode]) {
    for node in servers.iter_mut() {
        if node.server_id.is_empty() {
            node.server_id.clone_from(&node.id);
        }
    }

    // Resolve every group against the immutable slice first (resolution only
    // reads `id`/`parent_id`, which stamping never rewrites), then apply the
    // results — this avoids borrowing the slice mutably while reading it.
    let resolved: Vec<Option<String>> = servers
        .iter()
        .map(|node| {
            if node.commit_group.is_empty() {
                Some(match resolve_commit_root_node(servers, node) {
                    Some(root) => commit_group_of(root).to_string(),
                    None => node.id.clone(),
                })
            } else {
                None
            }
        })
        .collect();
    for (node, group) in servers.iter_mut().zip(resolved) {
        if let Some(group) = group {
            node.commit_group = group;
        }
    }
}

/// True when `node` **is** the server identified by the composite
/// `(commit_group, server_id)` key (as opposed to merely resolving to it).
///
/// The comparison uses the node's effective `server_id` (falling back to its
/// `id`), never the raw `id`, so providers reporting a `server_id` distinct
/// from `id` still match.
fn is_composite_key_of(node: &ServerNode, commit_group: &str, server_id: &str) -> bool {
    commit_group_of(node) == commit_group && effective_server_id(node) == server_id
}

/// Groups every downstream server under the primary server that roots its parent chain.
///
/// Roots are parentless (`parent_id` is `None`) `standard`, `commit-server`,
/// and `depot-master` servers; in multi-commit environments there are several
/// independent roots, and each edge/replica/proxy/broker/standby tree is
/// attached to its own root. Root-capable roles that report a `parent_id`
/// attach to their parent's tree instead of rooting a group of their own.
/// Servers with unresolvable roots (cycles, dangling parents) are omitted from
/// groups but remain in `servers`.
///
/// Grouping is keyed by the composite `(commitGroup, serverId)` identity, so
/// two commit groups that reuse the same `ServerID` values never collide: a
/// member belongs to a root only when it resolves to that root's composite
/// key, and duplicate copies of the root itself are never listed as members.
pub fn group_by_commit_server(servers: &[ServerNode]) -> Vec<CommitServerGroup> {
    servers
        .iter()
        .filter(|s| is_primary_root(s))
        .map(|commit_server| {
            let root_group = commit_group_of(commit_server).to_string();
            // Key the group by the root's *effective* `server_id` (falling
            // back to `id`), consistent with [`commit_group_of`] and the
            // frontend's `serverKey` identity.
            let root_id = effective_server_id(commit_server).to_string();
            let members: Vec<ServerNode> = servers
                .iter()
                .filter(|s| {
                    !is_composite_key_of(s, &root_group, &root_id)
                        && resolve_commit_root_node(servers, s).is_some_and(|root| {
                            commit_group_of(root) == root_group.as_str()
                                && effective_server_id(root) == root_id
                        })
                })
                .cloned()
                .collect();
            let member_count = members.len();
            CommitServerGroup {
                commit_group: root_group,
                server_id: root_id,
                commit_server: commit_server.clone(),
                members,
                member_count,
            }
        })
        .collect()
}

/// Normalizes a user-supplied depot filter (e.g. `game`, `//game`, `//game/`)
/// to the bare depot name (`game`) used across depots and streams.
pub fn normalize_depot_filter(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("//")
        .trim_end_matches('/')
        .to_string()
}

/// Validates a user-supplied depot filter before it is interpolated into a
/// Perforce file spec (`//<depot>/...`).
///
/// Returns the normalized depot name. An empty or whitespace-only filter
/// normalizes to an empty string, which callers treat as "no filter". Non-empty
/// names containing Perforce metacharacters or path/revision/wildcard
/// specifiers (`/`, `@`, `#`, `*`, `%`, `...`, whitespace, ...) are rejected
/// with [`P4Error::InvalidInput`] so they never reach the `p4` CLI. The
/// relative-path segments `.` and `..` are also rejected: they are valid
/// names for no depot and would produce invalid specs like `//./...`.
pub fn validate_depot_name(raw: &str) -> Result<String, P4Error> {
    let normalized = normalize_depot_filter(raw);
    let safe = !normalized.contains("...")
        && !matches!(normalized.as_str(), "." | "..")
        && normalized
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if normalized.is_empty() || safe {
        Ok(normalized)
    } else {
        Err(P4Error::InvalidInput(format!(
            "invalid depot name {raw:?}: depot names must not contain path, revision, or wildcard specifiers"
        )))
    }
}

/// Normalizes and validates an optional stream spec filter before it is passed
/// to `p4 streamlog <stream>`.
///
/// Returns `Ok(None)` for an empty or whitespace-only filter ("no filter":
/// query every stream). Otherwise returns the canonical `//depot/stream`
/// path. Stream names containing Perforce metacharacters or wildcard/revision
/// specifiers (`*`, `%`, `@`, `#`, `...`, whitespace, a leading `-`) are
/// rejected with [`P4Error::InvalidInput`] so they never reach the `p4` CLI
/// (and so a filter can never be parsed as a CLI flag).
pub fn validate_stream_name(raw: &str) -> Result<Option<String>, P4Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let safe = !trimmed.starts_with('-')
        && !trimmed.contains("...")
        && !trimmed.chars().any(char::is_whitespace)
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.'));
    if !safe {
        return Err(P4Error::InvalidInput(format!(
            "invalid stream name {raw:?}: stream names must not contain wildcard, revision, or flag specifiers"
        )));
    }
    let normalized = if trimmed.starts_with("//") {
        trimmed.trim_end_matches('/').to_string()
    } else {
        format!("//{}", trimmed.trim_start_matches('/'))
    };
    Ok(Some(normalized))
}

/// Validates and normalizes a user-supplied depot/path spec for `p4 -ztag sizes -s`.
///
/// Empty or whitespace-only inputs default to `//...`. Bare depot names such as
/// `game` normalize to `//game/...`. Flag-like inputs (leading `-`), revision/
/// wildcard/control characters (`@`, `#`, `%`, whitespace, control chars), and
/// relative traversal segments (`.` / `..`) are rejected with
/// [`P4Error::InvalidInput`] so they never reach the `p4` CLI.
pub fn validate_sizes_path(raw: &str) -> Result<String, P4Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("//...".to_string());
    }
    if trimmed.starts_with('-') {
        return Err(P4Error::InvalidInput(format!(
            "invalid sizes path {raw:?}: path must not start with '-'"
        )));
    }
    let normalized = if trimmed.starts_with("//") {
        trimmed.to_string()
    } else {
        let bare = normalize_depot_filter(trimmed);
        if bare.is_empty() {
            return Ok("//...".to_string());
        }
        format!("//{bare}/...")
    };
    let rest = normalized.strip_prefix("//").unwrap_or("");
    let bad_segment = rest
        .split('/')
        .any(|seg| matches!(seg, "." | "..") || (seg.contains("..") && seg != "..."));
    let safe_chars = rest
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'));
    if safe_chars && !bad_segment {
        Ok(normalized)
    } else {
        Err(P4Error::InvalidInput(format!(
            "invalid sizes path {raw:?}: path must be a valid depot spec without revision or control characters"
        )))
    }
}

/// Validates a `commitGroup` display label before writing it via `p4 property`.
///
/// Labels are trimmed, must be non-empty, at most [`MAX_COMMIT_GROUP_LEN`]
/// characters, contain only ASCII letters, digits, hyphens, underscores, or
/// dots, must not start with `-` (so they cannot be parsed as CLI flags), and
/// must not contain `..`.
pub fn validate_commit_group_label(raw: &str) -> Result<String, P4Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(P4Error::InvalidInput(
            "commitGroup label must not be empty".to_string(),
        ));
    }
    if trimmed.len() > MAX_COMMIT_GROUP_LEN {
        return Err(P4Error::InvalidInput(format!(
            "commitGroup label must be at most {MAX_COMMIT_GROUP_LEN} characters"
        )));
    }
    if trimmed.starts_with('-') {
        return Err(P4Error::InvalidInput(
            "commitGroup label must not start with '-'".to_string(),
        ));
    }
    if trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(P4Error::InvalidInput(format!(
            "invalid commitGroup label {raw:?}: use only letters, digits, '-', '_', or '.' (no '..')"
        )));
    }
    Ok(trimmed.to_string())
}

#[async_trait]
pub trait P4Client: Send + Sync {
    fn provider_name(&self) -> &'static str;
    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error>;
    /// Lists depots across every configured commit server.
    ///
    /// `commit_servers` optionally limits the fan-out to the given commit
    /// server identifiers; `None` queries every configured server.
    async fn list_depots(&self, commit_servers: Option<&[String]>) -> Result<Vec<Depot>, P4Error>;
    /// Lists streams across every configured commit server, optionally filtered
    /// to one depot and/or a set of commit servers.
    async fn list_streams(
        &self,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Stream>, P4Error>;
    /// Lists recent changelists across every configured commit server, merged
    /// newest-first, optionally filtered by depot and/or commit server.
    async fn list_changes(
        &self,
        limit: usize,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Changelist>, P4Error>;
    /// Queries read-only `p4 -ztag sizes -s <path>` across every configured
    /// commit server, defaulting to `//...` when `path` is `None`.
    async fn list_sizes(
        &self,
        path: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<PathSize>, P4Error>;

    /// Lists the read-only triggers table (`p4 -ztag triggers -o`) across
    /// every configured commit server, optionally filtered to a set of
    /// commit servers.
    ///
    /// Strictly read-only: implementations must never invoke mutating or
    /// interactive `p4` flags.
    async fn list_triggers(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Trigger>, P4Error>;
    /// Reads the protections table (`p4 -ztag protect -o`, strictly read-only)
    /// across every configured commit server, optionally filtered to a set of
    /// commit servers.
    async fn get_protect(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ProtectTable>, P4Error>;

    /// Lists one merged license entry per commit server, combining the
    /// license spec detail (`p4 -ztag license -o`) with the server usage /
    /// limit detail (`p4 -ztag license -u`), each entry attributed to its
    /// commit server.
    ///
    /// Both commands are strictly read-only. An unlicensed server fails
    /// `license -o` but still reports its `license -u` usage, so only a
    /// server where **both** probes fail (e.g. the connected user lacks
    /// `super`/`admin` permission) contributes no entry, and it never
    /// breaks the rest of the fan-out.
    /// `commit_servers` optionally limits the fan-out to the given commit
    /// server identifiers; `None` queries every configured server.
    async fn list_licenses(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<License>, P4Error>;
    /// Lists monitored server processes (`p4 -ztag monitor show -a -l`,
    /// strictly read-only) across every configured commit server, merged
    /// newest-first, optionally filtered by commit server.
    async fn list_monitor(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<MonitorProcess>, P4Error>;
    /// Lists Perforce server upgrade steps (`p4 -ztag upgrades`, strictly
    /// read-only) across every configured commit server, each attributed to
    /// the commit server that reported it.
    ///
    /// `p4 upgrades` requires `super` access, so commit servers that refuse
    /// it are logged and skipped individually and never break the other
    /// servers' results. `commit_servers` optionally limits the fan-out to
    /// the given commit server identifiers; `None` queries every configured
    /// server.
    async fn list_upgrades(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<UpgradeStep>, P4Error>;
    /// Lists Perforce users across every configured commit server, each
    /// attributed to the commit server that reported it.
    ///
    /// `commit_servers` optionally limits the fan-out to the given commit
    /// server identifiers; `None` queries every configured server.
    async fn list_users(&self, commit_servers: Option<&[String]>) -> Result<Vec<P4User>, P4Error>;
    /// Lists Perforce client workspaces across every configured commit server,
    /// each attributed to the commit server that reported it.
    ///
    /// Strictly read-only (`p4 -ztag clients`): never invokes interactive or
    /// mutating flags. `commit_servers` optionally limits the fan-out to the
    /// given commit server identifiers; `None` queries every configured server.
    async fn list_clients(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ClientWorkspace>, P4Error>;
    /// Lists Perforce stream spec histories (`p4 -ztag streamlog <stream>`) for
    /// one stream or every stream of every configured commit server.
    ///
    /// Strictly read-only: never invokes interactive or mutating flags. An
    /// empty or whitespace-only `stream` means "every stream". `commit_servers`
    /// optionally limits the fan-out to the given commit server identifiers;
    /// `None` queries every configured server.
    async fn list_stream_logs(
        &self,
        stream: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<StreamLogEntry>, P4Error>;
    /// Lists Perforce groups across every configured commit server, each
    /// attributed to the commit server that reported it.
    ///
    /// `commit_servers` optionally limits the fan-out to the given commit
    /// server identifiers; `None` queries every configured server.
    async fn list_groups(&self, commit_servers: Option<&[String]>)
        -> Result<Vec<P4Group>, P4Error>;
    /// Persists a new `commitGroup` display label for a commit server via
    /// `p4 property -a -n p4hub.commitGroup -v <new_commit_group>`.
    async fn set_commit_group(
        &self,
        server_id: &str,
        current_commit_group: Option<&str>,
        new_commit_group: &str,
    ) -> Result<SetCommitGroupResult, P4Error>;
}

/// Normalizes and de-duplicates an optional commit server filter.
///
/// Accepts a single identifier or several comma-separated identifiers (e.g.
/// `commit-a, commit-b`), trims surrounding whitespace, drops empty entries,
/// and preserves the caller's order while de-duplicating case-insensitively.
/// Returns `None` when nothing usable remains, meaning "no filter".
pub fn normalize_commit_server_filter(raw: Option<&str>) -> Option<Vec<String>> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    let filters: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|filter| !filter.is_empty())
        .filter(|filter| seen.insert(filter.to_ascii_lowercase()))
        .map(String::from)
        .collect();
    if filters.is_empty() {
        None
    } else {
        Some(filters)
    }
}

/// Normalizes and merges the optional `commitServer` and `commitGroup` filter
/// parameters into a single identifier list.
///
/// Both parameters accept one or comma-separated identifiers; the merged list
/// preserves the caller's order (commitServer entries first), de-duplicates
/// case-insensitively, and returns `None` when nothing usable remains ("no
/// filter"). Entity matching then accepts any identifier equal to the
/// entity's `commitGroup`, `serverId`, or `commitServer`.
pub fn normalize_commit_server_filters(
    commit_server: Option<&str>,
    commit_group: Option<&str>,
) -> Option<Vec<String>> {
    let mut filters = normalize_commit_server_filter(commit_server).unwrap_or_default();
    for extra in normalize_commit_server_filter(commit_group).unwrap_or_default() {
        if !filters
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&extra))
        {
            filters.push(extra);
        }
    }
    if filters.is_empty() {
        None
    } else {
        Some(filters)
    }
}

/// True when no commit server filter is set, or when one of the requested
/// identifiers matches any of the entity's accepted `commitServer`
/// identifiers (case-insensitive).
///
/// Callers pass every identifier an entity may be addressed by (for example a
/// commit server's `ServerID` *and* its `p4 -ztag info` server name), so the
/// filter keeps working for either spelling.
pub fn commit_server_matches(identifiers: &[&str], filters: Option<&[String]>) -> bool {
    match filters {
        None => true,
        Some(filters) => filters.iter().any(|filter| {
            let filter = filter.trim();
            !filter.is_empty()
                && identifiers
                    .iter()
                    .any(|identifier| identifier.eq_ignore_ascii_case(filter))
        }),
    }
}

/// Sorts merged changelists newest-first by submission time, breaking ties by
/// changelist number.
///
/// Changelists from different commit servers are merged before this runs, so
/// the sort is what makes a cross-server `p4 changes` view stable: newest
/// first, and changelists without a reported `time` last.
pub fn sort_changelists_newest_first(changes: &mut [Changelist]) {
    changes.sort_by(|left, right| {
        right
            .time
            .unwrap_or(i64::MIN)
            .cmp(&left.time.unwrap_or(i64::MIN))
            .then_with(|| right.change.cmp(&left.change))
    });
}

/// Sorts merged monitor processes newest-first by process identifier, with a
/// deterministic commit-server tie-break.
///
/// PIDs are independent per commit server, so the merged cross-server list
/// is re-sorted here: larger PIDs (newer processes) first, ties broken by
/// commit server identifier so the merged order stays deterministic.
pub fn sort_monitors_newest_first(monitors: &mut [MonitorProcess]) {
    monitors.sort_by(|left, right| {
        right
            .id
            .cmp(&left.id)
            .then_with(|| left.commit_server.cmp(&right.commit_server))
    });
}

pub fn summarize_servers(provider: &str, mut servers: Vec<ServerNode>) -> TopologySnapshot {
    // Ensure every node carries the composite `(commitGroup, serverId)`
    // identity before grouping and counting.
    stamp_commit_groups(&mut servers);
    let total_servers = servers.len();
    let healthy_servers = servers
        .iter()
        .filter(|s| s.status == HealthStatus::Healthy)
        .count();
    let degraded_servers = servers
        .iter()
        .filter(|s| s.status == HealthStatus::Degraded)
        .count();
    let offline_servers = servers
        .iter()
        .filter(|s| s.status == HealthStatus::Offline)
        .count();
    let total_active_users = servers.iter().map(|s| s.active_users).sum();
    let total_active_commands = servers.iter().map(|s| s.active_commands).sum();
    let max_replication_lag_ms = servers
        .iter()
        .map(|s| s.replication_lag_ms)
        .max()
        .unwrap_or(0);
    let commit_server_count = servers.iter().filter(|s| is_primary_root(s)).count();
    let groups = group_by_commit_server(&servers);

    TopologySnapshot {
        provider: provider.to_string(),
        summary: TopologySummary {
            total_servers,
            commit_server_count,
            healthy_servers,
            degraded_servers,
            offline_servers,
            total_active_users,
            total_active_commands,
            max_replication_lag_ms,
        },
        servers,
        groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, role: ServerRole, parent_id: Option<&str>) -> ServerNode {
        ServerNode {
            id: id.into(),
            name: id.into(),
            commit_group: String::new(),
            server_id: id.into(),
            role,
            region: "test".into(),
            address: "ssl:test:1666".into(),
            version: "P4D/test".into(),
            status: HealthStatus::Healthy,
            parent_id: parent_id.map(Into::into),
            replication_lag_ms: 0,
            active_users: 0,
            active_commands: 0,
            uptime_seconds: 0,
            cpu_percent: 0.0,
            memory_percent: 0.0,
        }
    }

    #[test]
    fn groups_servers_under_their_commit_root() {
        let servers = vec![
            node("commit-1", ServerRole::CommitServer, None),
            node("commit-2", ServerRole::CommitServer, None),
            node("edge-a", ServerRole::EdgeServer, Some("commit-1")),
            node("fwd-a", ServerRole::ForwardingReplica, Some("edge-a")),
            node("edge-b", ServerRole::EdgeServer, Some("commit-2")),
        ];

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 2);

        let group1 = groups
            .iter()
            .find(|g| g.commit_server.id == "commit-1")
            .unwrap();
        let member_ids: Vec<&str> = group1.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["edge-a", "fwd-a"]);
        assert_eq!(group1.member_count, 2);

        let group2 = groups
            .iter()
            .find(|g| g.commit_server.id == "commit-2")
            .unwrap();
        let member_ids: Vec<&str> = group2.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["edge-b"]);
    }

    #[test]
    fn skips_nodes_with_cycles_or_dangling_parents() {
        let servers = vec![
            node("commit-1", ServerRole::CommitServer, None),
            node("edge-cycle-a", ServerRole::EdgeServer, Some("edge-cycle-b")),
            node("edge-cycle-b", ServerRole::EdgeServer, Some("edge-cycle-a")),
            node("edge-dangling", ServerRole::EdgeServer, Some("ghost")),
            node("edge-orphan", ServerRole::EdgeServer, None),
        ];

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].members.is_empty());
    }

    #[test]
    fn groups_downstream_roles_under_standard_and_depot_master_roots() {
        let servers = vec![
            node("standard-sjc", ServerRole::Standard, None),
            node("depot-master-fra", ServerRole::DepotMaster, None),
            node("proxy-sjc", ServerRole::Proxy, Some("standard-sjc")),
            node("standby-sjc", ServerRole::Standby, Some("standard-sjc")),
            node("edge-fra", ServerRole::EdgeServer, Some("depot-master-fra")),
            node(
                "fwd-standby-fra",
                ServerRole::ForwardingStandby,
                Some("edge-fra"),
            ),
            node("replica-a", ServerRole::Replica, Some("edge-fra")),
        ];

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 2);

        let group1 = groups
            .iter()
            .find(|g| g.commit_server.id == "standard-sjc")
            .unwrap();
        assert_eq!(group1.member_count, 2);
        let member_ids: Vec<&str> = group1.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["proxy-sjc", "standby-sjc"]);

        let group2 = groups
            .iter()
            .find(|g| g.commit_server.id == "depot-master-fra")
            .unwrap();
        let member_ids: Vec<&str> = group2.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["edge-fra", "fwd-standby-fra", "replica-a"]);

        // Primary roots also count toward the commit server summary count.
        let snapshot = summarize_servers("mock", servers);
        assert_eq!(snapshot.summary.commit_server_count, 2);
    }

    #[test]
    fn parented_standard_and_depot_master_nodes_do_not_root_their_own_groups() {
        let servers = vec![
            node("commit-1", ServerRole::CommitServer, None),
            // Root-capable roles WITH a parent are downstream members, not roots.
            node("standard-repl", ServerRole::Standard, Some("commit-1")),
            node(
                "depot-master-repl",
                ServerRole::DepotMaster,
                Some("standard-repl"),
            ),
            // Descendants resolve past a parented root-capable role to the
            // true parentless root.
            node("edge-a", ServerRole::EdgeServer, Some("depot-master-repl")),
            // A standard server with a dangling parent stays ungrouped.
            node("standard-dangling", ServerRole::Standard, Some("ghost")),
        ];

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].commit_server.id, "commit-1");
        let member_ids: Vec<&str> = groups[0].members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            member_ids,
            vec!["standard-repl", "depot-master-repl", "edge-a"]
        );

        // Parented standard/depot-master servers do not inflate the summary
        // commit server count.
        let snapshot = summarize_servers("mock", servers);
        assert_eq!(snapshot.summary.commit_server_count, 1);
        assert_eq!(snapshot.groups.len(), 1);
    }

    #[test]
    fn stamps_composite_identity_defaulting_to_the_commit_root_server_id() {
        let mut servers = vec![
            node("p4-commit-01", ServerRole::CommitServer, None),
            node("edge-a", ServerRole::EdgeServer, Some("p4-commit-01")),
            // Two hops below the root: the group is still the root's ServerID.
            node("fwd-a", ServerRole::ForwardingReplica, Some("edge-a")),
            // A root-capable role WITH a parent joins its parent's group.
            node("standard-repl", ServerRole::Standard, Some("p4-commit-01")),
            // Unresolvable nodes default to their own serverId.
            node("auth-svc", ServerRole::P4Auth, None),
            node("edge-dangling", ServerRole::EdgeServer, Some("ghost")),
        ];
        // A provider-reported serverId distinct from `id` is preserved.
        servers[1].server_id = "edge-a-id".into();

        stamp_commit_groups(&mut servers);

        let groups: Vec<(&str, &str, &str)> = servers
            .iter()
            .map(|s| (s.id.as_str(), s.commit_group.as_str(), s.server_id.as_str()))
            .collect();
        assert_eq!(
            groups,
            vec![
                ("p4-commit-01", "p4-commit-01", "p4-commit-01"),
                ("edge-a", "p4-commit-01", "edge-a-id"),
                ("fwd-a", "p4-commit-01", "fwd-a"),
                ("standard-repl", "p4-commit-01", "standard-repl"),
                ("auth-svc", "auth-svc", "auth-svc"),
                ("edge-dangling", "edge-dangling", "edge-dangling"),
            ]
        );

        // Stamping is idempotent and never overwrites explicit values.
        stamp_commit_groups(&mut servers);
        assert_eq!(servers[1].server_id, "edge-a-id");
        assert_eq!(servers[1].commit_group, "p4-commit-01");
    }

    #[test]
    fn stamps_groups_through_unstamped_roots_and_server_id_parents() {
        // The commit root itself is still unstamped (`commit_group` empty)
        // while its 1-hop child already carries `commit_group = <root.id>`
        // and a 2-hop grandchild references its parent by the parent's
        // provider-reported `server_id`, not its `id`. `resolve_commit_root_node`
        // must walk the whole chain via `commit_group_of` + effective
        // `server_id` instead of dropping the nodes.
        let mut servers = vec![
            node("p4-commit-01", ServerRole::CommitServer, None),
            node("edge-a", ServerRole::EdgeServer, Some("p4-commit-01")),
            node("fwd-a", ServerRole::ForwardingReplica, Some("edge-a-id")),
        ];
        servers[1].server_id = "edge-a-id".into();
        servers[1].commit_group = "p4-commit-01".into();
        // Root and grandchild are intentionally left unstamped.

        stamp_commit_groups(&mut servers);

        let groups: Vec<(&str, &str, &str)> = servers
            .iter()
            .map(|s| (s.id.as_str(), s.commit_group.as_str(), s.server_id.as_str()))
            .collect();
        assert_eq!(
            groups,
            vec![
                ("p4-commit-01", "p4-commit-01", "p4-commit-01"),
                ("edge-a", "p4-commit-01", "edge-a-id"),
                // The 2-hop grandchild resolves through the stamped parent's
                // effective `server_id`, never defaulting to its own `id`.
                ("fwd-a", "p4-commit-01", "fwd-a"),
            ]
        );

        // Grouping keeps the unstamped-root descendant as a member of the
        // root's group instead of silently dropping it.
        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 1);
        let member_ids: Vec<&str> = groups[0].members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["edge-a", "fwd-a"]);
    }

    #[test]
    fn duplicate_server_ids_across_commit_groups_never_collide() {
        // Two independent commit groups that reuse the same `ServerID` values
        // for their edge servers: the composite `(commitGroup, serverId)`
        // identity must keep all four servers distinct.
        let servers = vec![
            node("p4-commit-01", ServerRole::CommitServer, None),
            node("shared-edge", ServerRole::EdgeServer, Some("p4-commit-01")),
            node("p4-commit-02", ServerRole::CommitServer, None),
            node("shared-edge", ServerRole::EdgeServer, Some("p4-commit-02")),
        ];

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 2);

        let group1 = groups
            .iter()
            .find(|g| g.commit_group == "p4-commit-01")
            .expect("p4-commit-01 group");
        assert_eq!(group1.server_id, "p4-commit-01");
        let member_ids: Vec<&str> = group1.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["shared-edge"]);
        assert_eq!(group1.member_count, 1);

        let group2 = groups
            .iter()
            .find(|g| g.commit_group == "p4-commit-02")
            .expect("p4-commit-02 group");
        assert_eq!(group2.server_id, "p4-commit-02");
        let member_ids: Vec<&str> = group2.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["shared-edge"]);
        assert_eq!(group2.member_count, 1);

        // The composite identity survives summarization: both duplicate
        // servers are counted and grouped, never collapsed.
        let snapshot = summarize_servers("mock", servers);
        assert_eq!(snapshot.summary.total_servers, 4);
        assert_eq!(snapshot.summary.commit_server_count, 2);
        assert_eq!(snapshot.groups.len(), 2);
        let grouped: Vec<(&str, &str)> = snapshot
            .servers
            .iter()
            .map(|s| (s.commit_group.as_str(), s.server_id.as_str()))
            .collect();
        assert_eq!(
            grouped,
            vec![
                ("p4-commit-01", "p4-commit-01"),
                ("p4-commit-01", "shared-edge"),
                ("p4-commit-02", "p4-commit-02"),
                ("p4-commit-02", "shared-edge"),
            ]
        );
    }

    #[test]
    fn multi_hop_duplicate_server_ids_resolve_within_their_own_commit_group() {
        // Two commit groups reusing `shared-edge`, plus a 2-hop duplicate chain
        // (`p4-commit-02 <- shared-edge <- shared-replica`) next to a 1-hop
        // edge under `p4-commit-01`. Downstream nodes carry their per-port
        // stamped `commit_group` (as `CliP4Client::topology_for_port` stamps
        // before merging ports); parent resolution must stay scoped to each
        // node's own commit group instead of resolving through the first
        // identically named node in another group.
        let mut servers = vec![
            node("p4-commit-01", ServerRole::CommitServer, None),
            node("shared-edge", ServerRole::EdgeServer, Some("p4-commit-01")),
            node(
                "shared-replica",
                ServerRole::ForwardingReplica,
                Some("shared-edge"),
            ),
            node("p4-commit-02", ServerRole::CommitServer, None),
            node("shared-edge", ServerRole::EdgeServer, Some("p4-commit-02")),
            node(
                "shared-replica",
                ServerRole::ForwardingReplica,
                Some("shared-edge"),
            ),
        ];
        servers[1].commit_group = "p4-commit-01".into();
        servers[2].commit_group = "p4-commit-01".into();
        servers[4].commit_group = "p4-commit-02".into();
        servers[5].commit_group = "p4-commit-02".into();

        // Stamping preserves the explicit per-port groups.
        stamp_commit_groups(&mut servers);
        assert_eq!(servers[2].commit_group, "p4-commit-01");
        assert_eq!(servers[5].commit_group, "p4-commit-02");

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 2);

        let group1 = groups
            .iter()
            .find(|g| g.commit_group == "p4-commit-01")
            .expect("p4-commit-01 group");
        let member_ids: Vec<&str> = group1.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["shared-edge", "shared-replica"]);

        // The 2-hop replica resolves through its *own* group's edge, never
        // through p4-commit-01's identically named edge.
        let group2 = groups
            .iter()
            .find(|g| g.commit_group == "p4-commit-02")
            .expect("p4-commit-02 group");
        let member_ids: Vec<&str> = group2.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["shared-edge", "shared-replica"]);
    }

    #[test]
    fn duplicate_root_ids_in_distinct_commit_groups_keep_their_members() {
        // Two commit groups whose commit roots share the same `ServerID` but
        // carry distinct explicit commit groups: members must attach to the
        // root in their own group, never to the first group's identically
        // named root.
        let mut servers = vec![
            node("shared-root", ServerRole::CommitServer, None),
            node("shared-edge", ServerRole::EdgeServer, Some("shared-root")),
            node("shared-root", ServerRole::CommitServer, None),
            node("shared-edge", ServerRole::EdgeServer, Some("shared-root")),
        ];
        servers[0].commit_group = "group-a".into();
        servers[1].commit_group = "group-a".into();
        servers[2].commit_group = "group-b".into();
        servers[3].commit_group = "group-b".into();

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 2);

        let group_ids: Vec<&str> = groups
            .iter()
            .map(|group| {
                group
                    .members
                    .first()
                    .map(|m| m.commit_group.as_str())
                    .unwrap_or("")
            })
            .collect();
        assert_eq!(group_ids, vec!["group-a", "group-b"]);
        for group in &groups {
            assert_eq!(group.member_count, 1);
        }
    }

    #[test]
    fn groups_report_their_composite_identity() {
        let servers = vec![
            node("p4-commit-01", ServerRole::CommitServer, None),
            node("edge-a", ServerRole::EdgeServer, Some("p4-commit-01")),
        ];
        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].commit_group, "p4-commit-01");
        assert_eq!(groups[0].server_id, "p4-commit-01");
        assert_eq!(groups[0].commit_server.id, "p4-commit-01");
    }

    #[test]
    fn merges_commit_server_and_commit_group_filter_parameters() {
        assert_eq!(normalize_commit_server_filters(None, None), None);
        assert_eq!(normalize_commit_server_filters(Some("  "), None), None);
        assert_eq!(
            normalize_commit_server_filters(Some("commit-a"), Some("commit-b")),
            Some(vec!["commit-a".to_string(), "commit-b".to_string()])
        );
        // Case-insensitive de-duplication across both parameters, with the
        // commitServer entries first and caller order preserved.
        assert_eq!(
            normalize_commit_server_filters(
                Some(" commit-b , commit-a "),
                Some("commit-a, COMMIT-C")
            ),
            Some(vec![
                "commit-b".to_string(),
                "commit-a".to_string(),
                "COMMIT-C".to_string(),
            ])
        );
        assert_eq!(
            normalize_commit_server_filters(None, Some("p4-commit-02")),
            Some(vec!["p4-commit-02".to_string()])
        );
    }

    #[test]
    fn server_role_serializes_as_kebab_case_with_legacy_alias() {
        use serde_json::json;

        let cases: &[(&str, ServerRole)] = &[
            ("standard", ServerRole::Standard),
            ("commit-server", ServerRole::CommitServer),
            ("edge-server", ServerRole::EdgeServer),
            ("forwarding-replica", ServerRole::ForwardingReplica),
            ("replica", ServerRole::Replica),
            ("build-server", ServerRole::BuildServer),
            ("standby", ServerRole::Standby),
            ("forwarding-standby", ServerRole::ForwardingStandby),
            ("depot-master", ServerRole::DepotMaster),
            ("depot-standby", ServerRole::DepotStandby),
            ("workspace-server", ServerRole::WorkspaceServer),
            ("p4auth", ServerRole::P4Auth),
            ("p4change", ServerRole::P4Change),
            ("proxy", ServerRole::Proxy),
            ("broker", ServerRole::Broker),
        ];
        for (identifier, role) in cases {
            assert_eq!(
                serde_json::to_string(role).unwrap(),
                format!("\"{identifier}\"")
            );
            let parsed: ServerRole = serde_json::from_value(json!(identifier)).unwrap();
            assert_eq!(&parsed, role);
        }

        // The legacy `build-replica` identifier still deserializes into the
        // Build Server role.
        let legacy: ServerRole = serde_json::from_value(json!("build-replica")).unwrap();
        assert_eq!(legacy, ServerRole::BuildServer);
    }

    #[test]
    fn summary_counts_commit_servers_and_groups() {
        let servers = vec![
            node("commit-1", ServerRole::CommitServer, None),
            node("commit-2", ServerRole::CommitServer, None),
            node("edge-a", ServerRole::EdgeServer, Some("commit-1")),
        ];

        let snapshot = summarize_servers("mock", servers);
        assert_eq!(snapshot.summary.commit_server_count, 2);
        assert_eq!(snapshot.groups.len(), 2);
    }

    #[test]
    fn normalizes_commit_server_filter_lists() {
        assert_eq!(normalize_commit_server_filter(None), None);
        assert_eq!(normalize_commit_server_filter(Some("   ")), None);
        assert_eq!(normalize_commit_server_filter(Some(", ,")), None);
        assert_eq!(
            normalize_commit_server_filter(Some("commit-a")),
            Some(vec!["commit-a".to_string()])
        );
        // Comma-separated, whitespace-tolerant, order preserving, and
        // case-insensitively de-duplicated.
        assert_eq!(
            normalize_commit_server_filter(Some(" commit-b , commit-a ,,commit-B ")),
            Some(vec!["commit-b".to_string(), "commit-a".to_string(),])
        );
    }

    #[test]
    fn commit_server_filter_matches_identifiers_case_insensitively() {
        let filters = normalize_commit_server_filter(Some("commit-eu-central"));
        assert!(commit_server_matches(
            &["commit-eu-central"],
            filters.as_deref()
        ));
        assert!(commit_server_matches(
            &["Commit-EU-Central", "p4-commit-02"],
            filters.as_deref()
        ));
        assert!(!commit_server_matches(
            &["commit-us-west"],
            filters.as_deref()
        ));

        // Unset filters match every server; several identifiers can be requested.
        assert!(commit_server_matches(&["commit-us-west"], None));
        let multiple = normalize_commit_server_filter(Some("commit-us-west,p4-commit-02"));
        assert!(commit_server_matches(
            &["commit-us-west"],
            multiple.as_deref()
        ));
        assert!(commit_server_matches(
            &["commit-eu-central", "p4-commit-02"],
            multiple.as_deref()
        ));
        assert!(!commit_server_matches(
            &["commit-ap-south"],
            multiple.as_deref()
        ));
    }

    #[test]
    fn sorts_merged_changelists_newest_first_with_stable_ties() {
        let change = |server: &str, number: u64, time: Option<i64>| Changelist {
            commit_server: server.to_string(),
            commit_group: server.to_string(),
            server_id: server.to_string(),
            change: number,
            time,
            user: "alice".into(),
            client: "alice_ws".into(),
            status: "submitted".into(),
            change_type: None,
            path: None,
            description: String::new(),
        };

        // Two servers report overlapping numbers; merge order is arbitrary.
        let mut changes = vec![
            change("commit-b", 100, Some(1_740_000_000)),
            change("commit-a", 200, Some(1_740_086_400)),
            change("commit-b", 300, None),
            change("commit-a", 150, Some(1_739_000_000)),
            change("commit-b", 150, Some(1_740_086_400)),
        ];
        sort_changelists_newest_first(&mut changes);

        let order: Vec<(u64, &str)> = changes
            .iter()
            .map(|change| (change.change, change.commit_server.as_str()))
            .collect();
        assert_eq!(
            order,
            vec![
                // Same time: the higher changelist number wins.
                (200, "commit-a"),
                (150, "commit-b"),
                (100, "commit-b"),
                (150, "commit-a"),
                // Changelists without a reported time sort last.
                (300, "commit-b"),
            ]
        );
    }

    #[test]
    fn sorts_merged_monitors_newest_first_with_stable_ties() {
        let process = |server: &str, id: u64| MonitorProcess {
            commit_server: server.to_string(),
            commit_group: server.to_string(),
            server_id: server.to_string(),
            id,
            status: "R".into(),
            user: "alice".into(),
            time: Some("0:00:05".into()),
            prog: "p4".into(),
            args: Some("submit".into()),
        };

        // Two servers report overlapping PIDs; merge order is arbitrary.
        let mut monitors = vec![
            process("commit-b", 100),
            process("commit-a", 200),
            process("commit-b", 300),
            process("commit-a", 150),
            process("commit-b", 150),
        ];
        sort_monitors_newest_first(&mut monitors);

        let order: Vec<(u64, &str)> = monitors
            .iter()
            .map(|monitor| (monitor.id, monitor.commit_server.as_str()))
            .collect();
        assert_eq!(
            order,
            vec![
                // Largest PID (newest process) first.
                (300, "commit-b"),
                (200, "commit-a"),
                // Same PID on different servers: commit server breaks the tie.
                (150, "commit-a"),
                (150, "commit-b"),
                (100, "commit-b"),
            ]
        );
    }

    #[test]
    fn normalizes_depot_filter_variants() {
        assert_eq!(normalize_depot_filter("game"), "game");
        assert_eq!(normalize_depot_filter("//game"), "game");
        assert_eq!(normalize_depot_filter("//game/"), "game");
        assert_eq!(normalize_depot_filter("  //game  "), "game");
    }

    #[test]
    fn validates_depot_names_against_spec_metacharacters() {
        // Safe names pass through normalized.
        assert_eq!(validate_depot_name("game").unwrap(), "game");
        assert_eq!(
            validate_depot_name("//game_dev-1.2").unwrap(),
            "game_dev-1.2"
        );

        // Empty/whitespace/slash-only filters normalize to "" (no filter).
        assert_eq!(validate_depot_name("").unwrap(), "");
        assert_eq!(validate_depot_name("  ").unwrap(), "");
        assert_eq!(validate_depot_name("//").unwrap(), "");

        // Metacharacters and specifiers are rejected.
        for invalid in [
            "game@1",
            "game#have",
            "game*",
            "game%20",
            "game dev",
            "game/...",
            "...",
            ".",
            "..",
        ] {
            assert!(
                matches!(validate_depot_name(invalid), Err(P4Error::InvalidInput(_))),
                "{invalid:?} should be rejected"
            );
        }
    }

    #[test]
    fn validates_stream_names_against_spec_metacharacters() {
        // Empty/whitespace filters mean "no filter".
        assert_eq!(validate_stream_name("").unwrap(), None);
        assert_eq!(validate_stream_name("  ").unwrap(), None);

        // Safe stream paths pass through, canonicalized to `//depot/stream`.
        assert_eq!(
            validate_stream_name("//game/main").unwrap().as_deref(),
            Some("//game/main")
        );
        assert_eq!(
            validate_stream_name("game/main").unwrap().as_deref(),
            Some("//game/main")
        );
        assert_eq!(
            validate_stream_name(" //game/dev-1.2/ ")
                .unwrap()
                .as_deref(),
            Some("//game/dev-1.2")
        );

        // Wildcards, revisions, flags, and whitespace are rejected so they
        // never reach the `p4` CLI.
        for invalid in [
            "//game/...",
            "//game/*",
            "//game/main#have",
            "//game/main@1",
            "//game/main%20",
            "-l",
            "//game /main",
        ] {
            assert!(
                matches!(validate_stream_name(invalid), Err(P4Error::InvalidInput(_))),
                "{invalid:?} should be rejected"
            );
        }
    }

    #[test]
    fn validates_sizes_paths() {
        assert_eq!(validate_sizes_path("").unwrap(), "//...");
        assert_eq!(validate_sizes_path("   ").unwrap(), "//...");
        assert_eq!(validate_sizes_path("//...").unwrap(), "//...");
        assert_eq!(validate_sizes_path("game").unwrap(), "//game/...");
        assert_eq!(
            validate_sizes_path("//game/main/...").unwrap(),
            "//game/main/..."
        );
        assert_eq!(
            validate_sizes_path("//depot_1/sub-dir/file.txt").unwrap(),
            "//depot_1/sub-dir/file.txt"
        );

        for invalid in [
            "-a",
            "--all",
            "//game@1",
            "//game#have",
            "//game*",
            "//game%20/...",
            "//game /...",
            "//game/../secret",
            "//./...",
            "//..",
            "//foo..bar/...",
        ] {
            assert!(
                matches!(validate_sizes_path(invalid), Err(P4Error::InvalidInput(_))),
                "{invalid:?} should be rejected"
            );
        }
    }
}
