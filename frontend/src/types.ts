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

/** One file affected by a changelist, as reported by `p4 -ztag describe -s`. */
export interface ChangeAffectedFile {
  /** File action (`add`, `edit`, `delete`, `integrate`, `branch`, `move`, ...). */
  action: string;
  /** Depot file path with revision (e.g. `//game/main/art/tiles/a.tif#1/none`); `null` when the server omits it. */
  depotFile: string | null;
  /** Raw revision string (e.g. `2/none` or `None`); `null` when the server omits it. */
  rev: string | null;
}

/** Read-only `p4 describe -s` detail for one changelist on one commit server. */
export interface ChangeDetail {
  /** Identifier of the commit server that reported this detail (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this detail's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server that reported this detail. */
  serverId: string;
  /** Changelist number reported by `p4 -ztag describe -s`. */
  change: number;
  /** Submit/create time (unix epoch seconds); `null` when the server omits it. */
  time: number | null;
  /** Author user reported by `p4 -ztag describe -s`. */
  user: string;
  /** Client workspace the change was submitted from. */
  client: string;
  /** Raw status as reported by `p4` (`submitted`, `pending`, ...); `null` when omitted. */
  status: string | null;
  /** Change type as reported by p4 (`public`, `restricted`, ...); `null` when not reported. */
  changeType: string | null;
  /** Multiline-safe changelist description. */
  description: string;
  /** Number of affected files reported by p4 (`#3`); `null` when omitted. */
  affectedFileCount: number | null;
  /** Every file affected by the changelist, in the order `p4` reported them. */
  affectedFiles: ChangeAffectedFile[];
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

