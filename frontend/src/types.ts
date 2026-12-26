/** Every official Helix Core server/service role (kebab-case JSON identifiers). */
export type ServerRole =
  | 'standard'
  | 'commit-server'
  | 'edge-server'
  | 'forwarding-replica'
  | 'replica'
  | 'build-server'
  | 'standby'
  | 'forwarding-standby'
  | 'depot-master'
  | 'depot-standby'
  | 'workspace-server'
  | 'p4auth'
  | 'p4change'
  | 'proxy'
  | 'broker';

export type HealthStatus = 'healthy' | 'degraded' | 'offline';

export interface ServerNode {
  id: string;
  name: string;
  /**
   * Commit group this server belongs to: the commit root's `ServerID`
   * (e.g. `p4-commit-01`). For a commit root itself this equals its own
   * `serverId`. Together with `serverId` it forms the composite
   * `(commitGroup, serverId)` identity so identical `serverId`s in different
   * commit groups never collide.
   */
  commitGroup: string;
  /** The server's own `ServerID` reported by `p4 -ztag info` / `p4 -ztag servers`. */
  serverId: string;
  role: ServerRole;
  region: string;
  address: string;
  version: string;
  status: HealthStatus;
  parentId: string | null;
  replicationLagMs: number;
  activeUsers: number;
  activeCommands: number;
  uptimeSeconds: number;
  cpuPercent: number;
  memoryPercent: number;
}

export interface TopologySummary {
  totalServers: number;
  commitServerCount: number;
  healthyServers: number;
  degradedServers: number;
  offlineServers: number;
  totalActiveUsers: number;
  totalActiveCommands: number;
  maxReplicationLagMs: number;
}

export interface CommitServerGroup {
  /** Commit group identifier (the commit root's `ServerID`). */
  commitGroup: string;
  /** The commit root's own `ServerID`. */
  serverId: string;
  commitServer: ServerNode;
  members: ServerNode[];
  memberCount: number;
}

export interface TopologySnapshot {
  provider: string;
  summary: TopologySummary;
  servers: ServerNode[];
  groups: CommitServerGroup[];
}

export interface SetCommitGroupRequest {
  serverId: string;
  currentCommitGroup: string;
  newCommitGroup: string;
}

export interface SetCommitGroupResult {
  serverId: string;
  previousCommitGroup: string;
  commitGroup: string;
  property: string;
}

export interface Depot {
  /** Identifier of the commit server this depot lives on (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this depot's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this depot lives on. */
  serverId: string;
  name: string;
  /** Last modification time (unix epoch seconds) reported by `p4 -ztag depots`. */
  time: number | null;
  depotType: string;
  /** Remote server reference (e.g. `public.perforce.com:1666`) for remote depots. */
  extra: string | null;
  map: string;
  description: string;
  streamDepth: number | null;
  /** Spec mapping for spec-type depots. */
  specMap: string | null;
}

export interface Stream {
  /** Identifier of the commit server this stream lives on (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this stream's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this stream lives on. */
  serverId: string;
  stream: string;
  /** Last update time (unix epoch seconds) reported by `p4 -ztag streams`. */
  update: number | null;
  /** Last access time (unix epoch seconds) reported by `p4 -ztag streams`. */
  access: number | null;
  owner: string;
  name: string;
  depot: string;
  parent: string | null;
  streamType: string;
  description: string;
  /** Space-separated stream options (e.g. `allsubmit unlocked`). */
  options: string | null;
  /** Raw `firmerThanParent` flag as reported by p4 (`true`/`false`). */
  firmerThanParent: string | null;
  changeFlowsToParent: boolean | null;
  changeFlowsFromParent: boolean | null;
  baseParent: string | null;
  parentView: string | null;
}

export interface Changelist {
  /** Identifier of the commit server this changelist was submitted to (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this changelist's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this changelist was submitted to. */
  serverId: string;
  /** Changelist number reported by `p4 -ztag changes`. */
  change: number;
  /** Create time (unix epoch seconds); numbered pending changelists report their creation time here (`null` only when `p4` omits it). */
  time: number | null;
  user: string;
  client: string;
  /** Raw status as reported by `p4 changes` (`submitted`, `pending`, ...). */
  status: string;
  /** Change type as reported by p4 (`public`, `restricted`, ...). */
  changeType: string | null;
  /** Depot path associated with the changelist, when reported. */
  path: string | null;
  /** Multiline-safe changelist description. */
  description: string;
}

export interface PathSize {
  /** Identifier of the commit server this size summary was queried from (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this size summary was queried from. */
  serverId: string;
  /** Depot/path spec reported by `p4 -ztag sizes -s` (`path`). */
  path: string;
  /** Total number of files under `path` (`fileCount`). */
  fileCount: number;
  /** Total size in bytes under `path` (`fileSize`). */
  fileSize: number;
  /** Optional block count (`blockCount`), when reported by `p4 sizes`. */
  blockCount: number | null;
  /** Optional error message if querying this commit server failed (e.g. insufficient permissions). */
  error: string | null;
}

export interface Trigger {
  /** Identifier of the commit server this trigger lives on (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this trigger's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this trigger lives on. */
  serverId: string;
  /** Position of this entry in the commit server's triggers table (from its `TriggersN` `-ztag` field). */
  index: number;
  /** Trigger name (first token of the `TriggersN` entry). May repeat when one trigger maps multiple paths. */
  name: string;
  /** Trigger type (e.g. `change-commit`, `change-content`, `form-in`, `spec-init`). */
  triggerType: string;
  /** Depot/file path the trigger applies to. */
  path: string;
  /** Command invoked by the trigger (may be empty). */
  command: string;
  /** Raw `TriggersN` spec line this entry was parsed from. */
  raw: string;
}

export interface ProtectEntry {
  /** Zero-based entry index from the `p4 -ztag` key (e.g. `Protections0` -> `0`). */
  index: number;
  /** Access level / permission token (e.g. `list`, `read`, `write`, `admin`, `super`, `=open`). */
  access: string;
  /** Entity kind (`user` or `group`). */
  kind: string;
  /** User name, group name, or `*`. */
  name: string;
  /** Host / IP / CIDR specification (e.g. `*`, `10.0.0.0/8`). */
  host: string;
  /** Depot path pattern (including leading `-` exclusion or quotes). */
  path: string;
  /** Verbatim raw value reported by `p4 -ztag protect -o`. */
  raw: string;
}

export interface ProtectTable {
  /** Identifier of the commit server this protections table belongs to (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this protections table belongs to. */
  serverId: string;
  /** Optional `Update` field reported by `p4 -ztag protect -o`. */
  update: string | null;
  /** Optional `Description` field reported by `p4 -ztag protect -o`. */
  description: string | null;
  /** Optional `SubProtections` field reported by `p4 -ztag protect -o`. */
  subProtections: string | null;
  /** Parsed `Protections0..N` entries in table order. */
  protections: ProtectEntry[];
  /** Optional per-server error (e.g. insufficient `super`/`admin` permissions). */
  error: string | null;
}

/**
 * One license entry for a commit server via `GET /api/v1/license`, merging
 * the license spec reported by `p4 -ztag license -o` with the server
 * usage/limit detail reported by `p4 -ztag license -u`. An unlicensed server
 * fails `license -o`, so its spec fields stay `null` while the usage fields
 * still report the free-tier limits.
 */
export interface License {
  /** Identifier of the commit server reporting this license entry (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this license entry's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server reporting this license entry. */
  serverId: string;
  /** License name reported by `p4 -ztag license -o` (`License`), e.g. `osdc`; `null` when unlicensed. */
  license: string | null;
  /** Raw license expiration as reported by p4 (`License-Expires` / `licenseExpires`); `null` when permanent or omitted. */
  licenseExpires: string | null;
  /** Raw support expiration as reported by p4 (`Support-Expires` / `supportExpires`); `null` when omitted. */
  supportExpires: string | null;
  /** Customer name reported by p4 (`Customer`); `null` when unlicensed. */
  customer: string | null;
  /** Application name reported by p4 (`Application`); `null` when unlicensed. */
  application: string | null;
  /** Licensed IP address reported by p4 (`IPaddress`), e.g. `any`; `null` when unlicensed. */
  ipAddress: string | null;
  /** Licensed platform reported by p4 (`Platform`), e.g. `linux-x64`; `null` when unlicensed. */
  platform: string | null;
  /** Raw licensed user count reported by p4 (`Users`); `null` when unlicensed. */
  users: string | null;
  /** Raw licensed client count reported by p4 (`Clients`); `null` when unlicensed. */
  clients: string | null;
  /** Raw licensed file count reported by p4 (`Files`); `null` when unlicensed. */
  files: string | null;
  /** Licensed capabilities reported by p4 (`Capabilities*`); empty when unlicensed. */
  capabilities: string[];
  /** Whether the server is licensed (`p4 -ztag license -u` `isLicensed`); `null` when not reported. */
  isLicensed: boolean | null;
  /** Current user count reported by p4 (`userCount`); `null` when not reported. */
  userCount: number | null;
  /** User limit reported by p4 (`userLimit`); `null` when not reported. */
  userLimit: number | null;
  /** Current client workspace count reported by p4 (`clientCount`); `null` when not reported. */
  clientCount: number | null;
  /** Client workspace limit reported by p4 (`clientLimit`); `null` when not reported. */
  clientLimit: number | null;
  /** Current filed file count reported by p4 (`fileCount`); `null` when not reported. */
  fileCount: number | null;
  /** File limit reported by p4 (`fileLimit`); `null` when not reported. */
  fileLimit: number | null;
  /** Current repository count reported by p4 (`repoCount`); `null` when not reported. */
  repoCount: number | null;
  /** Repository limit reported by p4 (`repoLimit`); `null` when not reported. */
  repoLimit: number | null;
  /** Raw license time remaining as reported by p4 (`licenseTimeRemaining`); `null` when omitted. */
  licenseTimeRemaining: string | null;
}

/** One monitored Perforce server process reported by read-only `p4 -ztag monitor show -a -l`. */
export interface MonitorProcess {
  /** Identifier of the commit server reporting this process (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this process's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server reporting this process. */
  serverId: string;
  /** Process identifier reported by `p4 monitor show` (the PID). */
  id: number;
  /** Raw status character as reported by p4 (`R`, `I`, `B`, `T`, `P`, ...). */
  status: string;
  user: string;
  /** Elapsed run time as `HH:MM:SS`; `null` when `p4` omits `time`. */
  time: string | null;
  /** Program of the monitored process (`prog`, e.g. `p4`). */
  prog: string;
  /** Command arguments reported by `-a` (e.g. `submit -c 48233`); `null` when not reported. */
  args: string | null;
}

/**
 * One Perforce server upgrade step via `GET /api/v1/upgrades`, attributed to
 * the commit server that reported it. Mirrors the real `p4 -ztag upgrades`
 * field set (`upgrade`, `state`, plus the optional `began`/`finished`
 * timestamps servers only report for steps that started or completed).
 */
export interface UpgradeStep {
  /** Identifier of the commit server reporting this step (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this step's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server reporting this step. */
  serverId: string;
  /** Upgrade step name (e.g. `SplitInteg`); not unique — deprecated placeholder steps repeat. */
  upgrade: string;
  /** Raw state as reported by p4: `needed`, `pending`, `running`, `completed`, `isolated`, or `failed`. */
  state: string;
  /** Unix epoch seconds when the step began; `null` when it has not started (or ever ran). */
  began: number | null;
  /** Unix epoch seconds when the step finished; `null` until the step completes. */
  finished: number | null;
}

/**
 * A Perforce user via `GET /api/v1/users`, attributed to the commit server
 * that reported it.
 */
export interface P4User {
  /** Identifier of the commit server that reported this user (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this user's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server that reported this user. */
  serverId: string;
  /** User name reported by `p4 -ztag users`. */
  user: string;
  /** Email address; `null` when the server omits it (common for service accounts). */
  email: string | null;
  /** Full name; `null` when the server omits it. */
  fullName: string | null;
  /** Last update time (unix epoch seconds) reported by `p4 -ztag users`. */
  update: number | null;
  /** Last access time (unix epoch seconds) reported by `p4 -ztag users`. */
  access: number | null;
  /** Number of times the user has accessed the server. */
  accessCount: number | null;
  /** User type (`regular`, `service`, `monitor`, ...); `null` when not reported. */
  userType: string | null;
  /** Authentication method (`perforce`, `ldap`, `winid`, `sso`, `none`, ...); `null` when not reported. */
  authMethod: string | null;
}

export interface ClientWorkspace {
  /** Identifier of the commit server that reported this workspace (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this workspace's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server that reported this workspace. */
  serverId: string;
  /** Client workspace name reported by `p4 -ztag clients`. */
  client: string;
  /** Workspace owner reported by `p4 -ztag clients`. */
  owner: string;
  /** Client host; `null` when the server omits it (common for CI/service clients). */
  host: string | null;
  /** Client root path; `null` when the server omits it. */
  root: string | null;
  /** Spec-feed stream for stream clients; `null` for View-based clients. */
  stream: string | null;
  /** Multiline-safe workspace description. */
  description: string;
  /** Space-separated client options (`noallwrite`, `noclobber`, `nocompress`, `unlocked`, ...). */
  options: string | null;
  /** Submit options (`submitunchanged`, `submitready`, `submit+flush`, ...). */
  submitOptions: string | null;
  /** Line-ending policy (`local`, `unicode`, `same`). */
  lineEnd: string | null;
  /** Client type (`writeable`, `readonly`, `partitioned`, or `graph`); `null` when the server omits it. */
  clientType: string | null;
  /** Change the stream client is synced at; `null` when not reported. */
  streamAtChange: number | null;
  /** Backup flag (`enable` or `disable`); `null` when not reported. */
  backup: string | null;
  /** Client-bound `ServerID` (the server the client spec is bound to, which can differ from the reporting commit server); `null` when not reported. */
  clientServerId: string | null;
  /** Last update time (unix epoch seconds) reported by `p4 -ztag clients`. */
  update: number | null;
  /** Last access time (unix epoch seconds) reported by `p4 -ztag clients`. */
  access: number | null;
}

/** One branch/merge provenance entry attached to a stream spec revision. */
export interface StreamLogBranch {
  /** Direction reported by p4 (`branch into` / `branch from`); `null` when omitted. */
  how: string | null;
  /** Peer stream involved in the branch; `null` when omitted. */
  stream: string | null;
  /** Stream spec field carried over (e.g. `Paths`); `null` when omitted. */
  field: string | null;
  /** Starting change (`default` or a change number); `null` when omitted. */
  startFromChange: string | null;
  /** Ending change; `null` when omitted. */
  endFromChange: string | null;
}

/** One revision of a stream spec as reported by `p4 -ztag streamlog <stream>`. */
export interface StreamLogRevision {
  /** Zero-based revision index; p4 reports newest-first, so `0` is the newest. */
  revision: number;
  /** Change number; `null` for revisions p4 does not attribute to a changelist. */
  change: number | null;
  /** Action reported by p4 (`add`, `edit`, `branch`, ...). */
  action: string;
  /** Epoch seconds when the revision was saved; `null` when omitted. */
  time: number | null;
  /** User who saved the revision; `null` when the server omits it. */
  user: string | null;
  /** Client workspace the revision was saved from; `null` when omitted. */
  client: string | null;
  /** Associated changelist; `null` when p4 does not report one. */
  associatedChange: number | null;
  /** Multiline-safe revision description. */
  description: string;
  /** Branch/merge provenance entries; empty for revisions without provenance. */
  branches: StreamLogBranch[];
}

/** The stream spec history of one stream on one commit server. */
export interface StreamLogEntry {
  /** Identifier of the commit server that reported this history (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this stream's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server that reported this history. */
  serverId: string;
  /** Stream spec path (e.g. `//game/main`). */
  stream: string;
  /** Stream spec revisions, newest-first (p4 order). */
  revisions: StreamLogRevision[];
}

/**
 * One flattened stream spec history row: a single revision of one stream's
 * history, used by the compact read-only Stream Log table.
 */
export interface StreamLogRow {
  /** The stream spec history entry this revision belongs to. */
  entry: StreamLogEntry;
  /** The specific revision rendered as this row. */
  revision: StreamLogRevision;
}

/** A Perforce group as reported by `p4 -ztag groups`, tagged with the commit server that reported it. */
export interface P4Group {
  /** Identifier of the commit server that reported this group (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this group's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server that reported this group. */
  serverId: string;
  /** Group name reported by `p4 -ztag groups`. */
  group: string;
  /** Maximum results reported for this group; `null` when not reported. */
  maxResults: number | null;
  /** Maximum scan rows reported for this group; `null` when not reported. */
  maxScanRows: number | null;
  /** Maximum lock time in seconds; `null` when not reported. */
  maxLockTime: number | null;
  /** Maximum open files reported for this group; `null` when not reported. */
  maxOpenFiles: number | null;
  /** Idle timeout in seconds; `null` when not reported. */
  timeout: number | null;
  /** Password timeout in hours; `null` when not reported. */
  passwordTimeout: number | null;
  /** Whether this group is a subgroup; `null` when not reported. */
  isSubGroup: boolean | null;
  /** Owner role flag reported by the server; `null` when not reported. */
  isOwner: boolean | null;
  /** User role flag reported by the server; `null` when not reported. */
  isUser: boolean | null;
  /** Maximum memory; only some server versions/configurations report it. */
  maxMemory: number | null;
  /** User associated with this group (e.g. LDAP-bound account); `null` when not reported. */
  user: string | null;
}

