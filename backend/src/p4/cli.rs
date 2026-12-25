use std::collections::{HashMap, HashSet};
use tokio::process::Command;

use super::{
    normalize_depot_filter, summarize_servers, Depot, HealthStatus, P4Client, P4Error, ServerNode,
    ServerRole, Stream, TopologySnapshot,
};
use async_trait::async_trait;

/// Official `p4` CLI adapter using `-ztag` structured output.
///
/// Topology discovery runs `p4 -ztag servers` against each configured port and
/// maps the full server list (commit servers, edge servers, forwarding and
/// build replicas) onto typed [`ServerNode`] entries. When `servers` returns no
/// records — or the connected user lacks permission to list servers — the
/// client falls back to a single-node view built from `p4 -ztag info`.
///
/// Multi-commit environments are supported by supplying several ports (comma
/// separated in `P4PORT`); results are de-duplicated by server ID.
#[derive(Debug, Clone)]
pub struct CliP4Client {
    pub p4_binary: String,
    pub p4_ports: Vec<String>,
    pub p4_user: Option<String>,
}

impl CliP4Client {
    pub fn from_env() -> Self {
        let p4_ports = std::env::var("P4PORT")
            .ok()
            .map(|ports| {
                ports
                    .split(',')
                    .map(str::trim)
                    .filter(|port| !port.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            p4_binary: std::env::var("P4_BIN").unwrap_or_else(|_| "p4".into()),
            p4_ports,
            p4_user: std::env::var("P4USER").ok(),
        }
    }

    async fn run_ztag(
        &self,
        port: Option<&str>,
        args: &[&str],
    ) -> Result<Vec<HashMap<String, String>>, P4Error> {
        let mut cmd = Command::new(&self.p4_binary);
        if let Some(port) = port {
            cmd.args(["-p", port]);
        }
        if let Some(user) = &self.p4_user {
            cmd.args(["-u", user]);
        }
        cmd.arg("-ztag");
        cmd.args(args);

        let output = cmd
            .output()
            .await
            .map_err(|e| P4Error::CommandFailed(e.to_string()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(P4Error::CommandFailed(stderr));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(parse_ztag(&stdout))
    }

    /// Discovers the topology visible from one connection: prefers `p4 -ztag
    /// servers`, falling back to a single-node `p4 -ztag info` view when the
    /// servers list is empty or unavailable (e.g. insufficient permissions).
    async fn topology_for_port(&self, port: Option<&str>) -> Result<Vec<ServerNode>, P4Error> {
        let mut nodes = match self.run_ztag(port, &["servers"]).await {
            Ok(records) => records
                .iter()
                .filter_map(server_node_from_record)
                .collect::<Vec<ServerNode>>(),
            Err(err) => {
                tracing::warn!(
                    port = port.unwrap_or("<default>"),
                    %err,
                    "p4 -ztag servers failed; falling back to p4 -ztag info"
                );
                Vec::new()
            }
        };

        if nodes.is_empty() {
            tracing::debug!(
                port = port.unwrap_or("<default>"),
                "p4 -ztag servers returned no usable records; falling back to p4 -ztag info"
            );
            nodes.push(self.info_node(port).await?);
        }

        Ok(nodes)
    }

    /// Builds a single [`ServerNode`] from `p4 -ztag info` for the connected
    /// server; used as the fallback when `p4 -ztag servers` is unavailable.
    async fn info_node(&self, port: Option<&str>) -> Result<ServerNode, P4Error> {
        let info_records = self.run_ztag(port, &["info"]).await?;
        let info = info_records
            .first()
            .ok_or_else(|| P4Error::ParseError("empty p4 info output".into()))?;

        let server_id = info
            .get("serverID")
            .cloned()
            .unwrap_or_else(|| "primary".into());
        let address = info
            .get("serverAddress")
            .cloned()
            .or_else(|| port.map(String::from))
            .unwrap_or_else(|| "unknown".into());
        let version = info
            .get("serverVersion")
            .cloned()
            .unwrap_or_else(|| "unknown".into());

        Ok(ServerNode {
            id: server_id.clone(),
            name: server_id,
            role: ServerRole::CommitServer,
            region: "local".into(),
            address,
            version,
            status: HealthStatus::Healthy,
            parent_id: None,
            replication_lag_ms: 0,
            active_users: 0,
            active_commands: 0,
            uptime_seconds: 0,
            cpu_percent: 0.0,
            memory_percent: 0.0,
        })
    }
}

/// Parses `p4 -ztag` records (`... key value` lines separated by blank lines).
pub fn parse_ztag(input: &str) -> Vec<HashMap<String, String>> {
    let mut records = Vec::new();
    let mut current = HashMap::new();

    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                records.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("... ") {
            if let Some((key, value)) = rest.split_once(' ') {
                current.insert(key.to_string(), value.trim().to_string());
            } else {
                current.insert(rest.to_string(), String::new());
            }
        }
    }
    if !current.is_empty() {
        records.push(current);
    }
    records
}

/// Ensures a Perforce path uses the canonical `//depot/...` form.
///
/// `p4 -ztag` output reports depot names and stream parents without the leading
/// `//` (e.g. `game` or `game/dev`), while our API surface exposes full paths.
fn canonical_path(value: &str) -> String {
    if value.is_empty() || value.starts_with("//") {
        value.to_string()
    } else {
        format!("//{value}")
    }
}

/// Maps one `p4 -ztag depots` record onto a typed [`Depot`].
pub fn depot_from_record(record: &HashMap<String, String>) -> Depot {
    Depot {
        name: canonical_path(record.get("Depot").map(String::as_str).unwrap_or("")),
        depot_type: record
            .get("Type")
            .cloned()
            .unwrap_or_else(|| "local".to_string()),
        map: record.get("Map").cloned().unwrap_or_default(),
        description: record.get("Description").cloned().unwrap_or_default(),
        stream_depth: record
            .get("StreamDepth")
            .and_then(|depth| depth.parse::<u32>().ok()),
    }
}

/// Maps a `p4 -ztag servers` `Type` value onto a typed [`ServerRole`].
///
/// `p4` spells server types inconsistently across versions (`commit`,
/// `standalone`, `edge`, `forward`, `forwarding replica`, `build replica`, ...),
/// so matching is case-insensitive and tolerates spaces, underscores, and
/// hyphens. Unknown or missing types default to [`ServerRole::ForwardingReplica`]:
/// such nodes stay out of commit groups unless their `ReplicatingFrom` chain
/// resolves to a known commit server.
pub fn server_role_from_type(raw: &str) -> ServerRole {
    let normalized = raw.trim().to_ascii_lowercase();
    let normalized = normalized.replace([' ', '_'], "-");
    match normalized.as_str() {
        "commit" | "standalone" => ServerRole::CommitServer,
        "edge" => ServerRole::EdgeServer,
        "build" | "build-replica" => ServerRole::BuildReplica,
        "forward" | "forwarding" | "forward-replica" | "forwarding-replica" | "replica" => {
            ServerRole::ForwardingReplica
        }
        _ => ServerRole::ForwardingReplica,
    }
}

/// Maps one `p4 -ztag servers` record onto a typed [`ServerNode`].
///
/// Returns `None` for records without a `ServerID`. `ReplicatingFrom` becomes
/// the node's `parent_id` (ignored when empty or self-referential), which lets
/// [`group_by_commit_server`](super::group_by_commit_server) attach edges and
/// replicas to the right commit server root. The remaining record fields
/// (`Services`, `Description`, ...) are parsed by [`parse_ztag`] and available
/// for future health/load enrichment; `ServerNode` currently maps only the
/// topology-defining fields.
pub fn server_node_from_record(record: &HashMap<String, String>) -> Option<ServerNode> {
    let id = record
        .get("ServerID")
        .map(String::as_str)
        .unwrap_or_default()
        .trim();
    if id.is_empty() {
        return None;
    }

    let role = server_role_from_type(record.get("Type").map(String::as_str).unwrap_or(""));
    let address = record
        .get("Address")
        .map(String::as_str)
        .map(str::trim)
        .filter(|address| !address.is_empty())
        .unwrap_or("unknown");
    let parent_id = record
        .get("ReplicatingFrom")
        .map(String::as_str)
        .map(str::trim)
        .filter(|parent| !parent.is_empty() && *parent != id)
        .map(String::from);

    Some(ServerNode {
        id: id.to_string(),
        name: id.to_string(),
        role,
        region: "local".into(),
        address: address.to_string(),
        // `p4 -ztag servers` does not report per-server version details; the
        // field is accepted leniently when a future p4 release provides it.
        version: record
            .get("Version")
            .cloned()
            .filter(|version| !version.trim().is_empty())
            .unwrap_or_else(|| "unknown".into()),
        status: HealthStatus::Healthy,
        parent_id,
        replication_lag_ms: 0,
        active_users: 0,
        active_commands: 0,
        uptime_seconds: 0,
        cpu_percent: 0.0,
        memory_percent: 0.0,
    })
}

/// Maps one `p4 -ztag streams` record onto a typed [`Stream`].
pub fn stream_from_record(record: &HashMap<String, String>) -> Stream {
    let raw_stream = record
        .get("Stream")
        .or_else(|| record.get("Name"))
        .map(String::as_str)
        .unwrap_or("");
    let stream = canonical_path(raw_stream);
    let depot = match record.get("Depot").map(String::as_str) {
        Some(depot) if !depot.is_empty() => depot.to_string(),
        _ => stream
            .trim_start_matches("//")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string(),
    };
    let name = record
        .get("Name")
        .cloned()
        .unwrap_or_else(|| stream.rsplit('/').next().unwrap_or_default().to_string());
    let stream_type = match record.get("StreamType").map(String::as_str) {
        Some(value) if !value.is_empty() => value.to_string(),
        _ => "unpublished".to_string(),
    };
    let parent = record
        .get("Parent")
        .map(String::as_str)
        .filter(|parent| !parent.is_empty())
        .map(canonical_path);
    Stream {
        stream,
        name,
        depot,
        stream_type,
        parent,
        owner: record.get("Owner").cloned().unwrap_or_default(),
        description: record.get("Description").cloned().unwrap_or_default(),
    }
}

#[async_trait]
impl P4Client for CliP4Client {
    fn provider_name(&self) -> &'static str {
        "cli"
    }

    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error> {
        let ports: Vec<Option<&str>> = if self.p4_ports.is_empty() {
            vec![None]
        } else {
            self.p4_ports
                .iter()
                .map(|port| Some(port.as_str()))
                .collect()
        };

        let mut servers = Vec::new();
        for port in ports {
            servers.extend(self.topology_for_port(port).await?);
        }

        // Several configured ports can report overlapping server lists (each
        // server knows the full topology); keep the first occurrence of every ID.
        let mut seen = HashSet::new();
        servers.retain(|node| seen.insert(node.id.clone()));

        Ok(summarize_servers(self.provider_name(), servers))
    }

    async fn list_depots(&self) -> Result<Vec<Depot>, P4Error> {
        let records = self.run_ztag(None, &["depots"]).await?;
        Ok(records.iter().map(depot_from_record).collect())
    }

    async fn list_streams(&self, depot: Option<&str>) -> Result<Vec<Stream>, P4Error> {
        let records = self.run_ztag(None, &["streams"]).await?;
        let streams: Vec<Stream> = records.iter().map(stream_from_record).collect();
        Ok(match depot {
            Some(filter) => {
                let filter = normalize_depot_filter(filter);
                streams
                    .into_iter()
                    .filter(|stream| stream.depot == filter)
                    .collect()
            }
            None => streams,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        depot_from_record, parse_ztag, server_node_from_record, server_role_from_type,
        stream_from_record, HealthStatus, ServerRole,
    };
    use crate::p4::{group_by_commit_server, summarize_servers};
    use std::collections::HashMap;

    #[test]
    fn parses_multiple_ztag_records() {
        let sample = "\
... serverID commit-01
... serverAddress ssl:p4.example.com:1666
... serverVersion P4D/LINUX26X86_64/2025.2

... serverID edge-01
... serverAddress ssl:edge.example.com:1666
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].get("serverID").map(String::as_str),
            Some("commit-01")
        );
        assert_eq!(
            records[1].get("serverID").map(String::as_str),
            Some("edge-01")
        );
    }

    #[test]
    fn parses_ztag_depot_records() {
        let sample = "\
... Depot game
... Type stream
... Description Core game content
... Map //game/...
... StreamDepth 2

... Depot spec
... Type spec
... Map //spec/...
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);

        let game = depot_from_record(&records[0]);
        assert_eq!(game.name, "//game");
        assert_eq!(game.depot_type, "stream");
        assert_eq!(game.map, "//game/...");
        assert_eq!(game.description, "Core game content");
        assert_eq!(game.stream_depth, Some(2));

        let spec = depot_from_record(&records[1]);
        assert_eq!(spec.name, "//spec");
        assert_eq!(spec.depot_type, "spec");
        assert_eq!(spec.description, "");
        assert_eq!(spec.stream_depth, None);
    }

    #[test]
    fn parses_ztag_stream_records() {
        let sample = "\
... Stream game/main
... Name main
... Depot game
... Description Mainline game stream
... Owner gamedevs
... StreamDepth 0

... Stream game/dev
... Name dev
... Depot game
... Parent game/main
... StreamType development
... Owner gamedevs
... StreamDepth 1
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);

        let main = stream_from_record(&records[0]);
        assert_eq!(main.stream, "//game/main");
        assert_eq!(main.name, "main");
        assert_eq!(main.depot, "game");
        assert_eq!(main.stream_type, "unpublished");
        assert_eq!(main.parent, None);
        assert_eq!(main.owner, "gamedevs");

        let dev = stream_from_record(&records[1]);
        assert_eq!(dev.stream, "//game/dev");
        assert_eq!(dev.stream_type, "development");
        assert_eq!(dev.parent.as_deref(), Some("//game/main"));
    }

    /// Realistic `p4 -ztag servers` fixture: one commit server, one edge, one
    /// forwarding replica two hops below the edge, and one build replica.
    const SERVERS_FIXTURE: &str = "\
... ServerID commit-sjc
... Type commit
... Address 10.0.1.10:1666
... Services r=1 p=1 c=1 l=1
... State idle
... Uptime 864000
... Description Primary commit server (San Jose)
... Platform LINUX 3.10 x86/64

... ServerID edge-iad
... Type edge
... Address 10.0.2.20:1666
... Services r=1 p=1 c=1 l=1
... ReplicatingFrom commit-sjc
... State idle
... Uptime 860000
... Description Edge server (Ashburn)

... ServerID fwd-lhr
... Type forward
... Address 10.0.3.30:1666
... Services r=1 p=1 c=1 l=1
... ReplicatingFrom edge-iad
... State idle
... Uptime 850000
... Description Forwarding replica (London)

... ServerID build-pdx
... Type build replica
... Address 10.0.4.40:1666
... Services r=1 p=1 c=1 l=1
... ReplicatingFrom commit-sjc
... State idle
... Uptime 840000
... Description Build replica (Portland)
";

    #[test]
    fn parses_ztag_server_records() {
        let records = parse_ztag(SERVERS_FIXTURE);
        assert_eq!(records.len(), 4);

        // Raw ztag fields (including Services and Description) survive parsing.
        let commit = &records[0];
        assert_eq!(
            commit.get("ServerID").map(String::as_str),
            Some("commit-sjc")
        );
        assert_eq!(commit.get("Type").map(String::as_str), Some("commit"));
        assert_eq!(
            commit.get("Services").map(String::as_str),
            Some("r=1 p=1 c=1 l=1")
        );
        assert_eq!(
            commit.get("Description").map(String::as_str),
            Some("Primary commit server (San Jose)")
        );
        assert_eq!(commit.get("ReplicatingFrom"), None);

        let edge = &records[1];
        assert_eq!(edge.get("ServerID").map(String::as_str), Some("edge-iad"));
        assert_eq!(edge.get("Type").map(String::as_str), Some("edge"));
        assert_eq!(
            edge.get("ReplicatingFrom").map(String::as_str),
            Some("commit-sjc")
        );

        let fwd = &records[2];
        assert_eq!(fwd.get("ServerID").map(String::as_str), Some("fwd-lhr"));
        assert_eq!(fwd.get("Type").map(String::as_str), Some("forward"));
        assert_eq!(
            fwd.get("ReplicatingFrom").map(String::as_str),
            Some("edge-iad")
        );

        let build = &records[3];
        assert_eq!(build.get("ServerID").map(String::as_str), Some("build-pdx"));
        assert_eq!(build.get("Type").map(String::as_str), Some("build replica"));
        assert_eq!(
            build.get("ReplicatingFrom").map(String::as_str),
            Some("commit-sjc")
        );
    }

    #[test]
    fn maps_server_records_to_roles_and_parents() {
        let records = parse_ztag(SERVERS_FIXTURE);
        let nodes: Vec<_> = records.iter().filter_map(server_node_from_record).collect();
        assert_eq!(nodes.len(), 4);

        let roles: Vec<(&str, ServerRole)> = nodes
            .iter()
            .map(|node| (node.id.as_str(), node.role.clone()))
            .collect();
        assert_eq!(
            roles,
            vec![
                ("commit-sjc", ServerRole::CommitServer),
                ("edge-iad", ServerRole::EdgeServer),
                ("fwd-lhr", ServerRole::ForwardingReplica),
                ("build-pdx", ServerRole::BuildReplica),
            ]
        );

        let parents: Vec<(&str, Option<&str>)> = nodes
            .iter()
            .map(|node| (node.id.as_str(), node.parent_id.as_deref()))
            .collect();
        assert_eq!(
            parents,
            vec![
                ("commit-sjc", None),
                ("edge-iad", Some("commit-sjc")),
                ("fwd-lhr", Some("edge-iad")),
                ("build-pdx", Some("commit-sjc")),
            ]
        );

        assert_eq!(nodes[0].address, "10.0.1.10:1666");
        assert_eq!(nodes[0].name, "commit-sjc");
        assert_eq!(nodes[0].status, HealthStatus::Healthy);
    }

    #[test]
    fn server_records_group_under_commit_roots_via_replicating_from_chain() {
        let records = parse_ztag(SERVERS_FIXTURE);
        let servers: Vec<_> = records.iter().filter_map(server_node_from_record).collect();

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].commit_server.id, "commit-sjc");

        // The forwarding replica hangs two hops below the commit server but is
        // still attached to the commit root via its ReplicatingFrom chain.
        let member_ids: Vec<&str> = groups[0].members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(member_ids, vec!["edge-iad", "fwd-lhr", "build-pdx"]);
        assert_eq!(groups[0].member_count, 3);

        let snapshot = summarize_servers("cli", servers);
        assert_eq!(snapshot.summary.total_servers, 4);
        assert_eq!(snapshot.summary.commit_server_count, 1);
        assert_eq!(snapshot.summary.healthy_servers, 4);
        assert_eq!(snapshot.groups.len(), 1);
    }

    #[test]
    fn maps_server_type_variants_to_roles() {
        let cases: &[(&str, ServerRole)] = &[
            ("commit", ServerRole::CommitServer),
            ("Commit", ServerRole::CommitServer),
            ("standalone", ServerRole::CommitServer),
            ("edge", ServerRole::EdgeServer),
            ("Edge ", ServerRole::EdgeServer),
            ("forward", ServerRole::ForwardingReplica),
            ("forwarding", ServerRole::ForwardingReplica),
            ("forwarding replica", ServerRole::ForwardingReplica),
            ("forwarding-replica", ServerRole::ForwardingReplica),
            ("replica", ServerRole::ForwardingReplica),
            ("build", ServerRole::BuildReplica),
            ("build replica", ServerRole::BuildReplica),
            ("build-replica", ServerRole::BuildReplica),
            ("BUILD_REPLICA", ServerRole::BuildReplica),
            // Unknown types stay out of commit groups unless parented.
            ("broker", ServerRole::ForwardingReplica),
            ("", ServerRole::ForwardingReplica),
        ];
        for (raw, expected) in cases {
            assert_eq!(&server_role_from_type(raw), expected, "type {raw:?}");
        }
    }

    #[test]
    fn server_records_handle_missing_ids_self_parents_and_addresses() {
        // Records without a ServerID are skipped.
        let orphanless = HashMap::from([("Type".to_string(), "edge".to_string())]);
        assert!(server_node_from_record(&orphanless).is_none());

        // A commit server that replicates from itself gets no parent.
        let mut self_parent = HashMap::new();
        self_parent.insert("ServerID".to_string(), "commit-sjc".to_string());
        self_parent.insert("Type".to_string(), "commit".to_string());
        self_parent.insert("ReplicatingFrom".to_string(), "commit-sjc".to_string());
        let node = server_node_from_record(&self_parent).expect("node");
        assert_eq!(node.parent_id, None);
        assert_eq!(node.role, ServerRole::CommitServer);

        // Missing/blank Address falls back to "unknown"; empty ReplicatingFrom
        // stays None.
        let mut blank = HashMap::new();
        blank.insert("ServerID".to_string(), " edge-iad ".to_string());
        blank.insert("Type".to_string(), "edge".to_string());
        blank.insert("Address".to_string(), "  ".to_string());
        blank.insert("ReplicatingFrom".to_string(), String::new());
        let node = server_node_from_record(&blank).expect("node");
        assert_eq!(node.id, "edge-iad");
        assert_eq!(node.address, "unknown");
        assert_eq!(node.parent_id, None);
    }

    /// End-to-end coverage of [`CliP4Client::get_topology`] against a fake `p4`
    /// shell script: the `servers` discovery path plus both fallback paths
    /// (command failure and empty output) to `p4 -ztag info`.
    #[cfg(unix)]
    mod fake_p4_topology {
        use super::*;
        use crate::p4::{cli::CliP4Client, P4Client};
        use std::os::unix::fs::PermissionsExt;
        use std::sync::OnceLock;

        /// Lock serializing creation and execution of the fake `p4` scripts.
        ///
        /// On Linux, a `fork`/`execve` on one test thread can race with another
        /// thread writing one of these temp executables: the child briefly
        /// inherits the open write fd and `execve()` fails with `ETXTBSY`
        /// (Text file busy). Holding this lock while writing *and* executing a
        /// fake script guarantees only one thread touches a script at a time.
        ///
        /// An async mutex is used (rather than `std::sync::Mutex`) because the
        /// lock is intentionally held across the `get_topology()` await; a
        /// tokio guard is `Send` across the await without stalling a worker.
        fn fake_p4_script_lock() -> &'static tokio::sync::Mutex<()> {
            static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
            LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        }

        fn write_fake_p4(name: &str, body: &str) -> String {
            let path = std::env::temp_dir().join(format!("p4hub-fake-p4-{name}"));
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake p4");
            let mut perms = std::fs::metadata(&path)
                .expect("stat fake p4")
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).expect("chmod fake p4");
            path.to_string_lossy().into_owned()
        }

        fn client_with(binary: String) -> CliP4Client {
            CliP4Client {
                p4_binary: binary,
                p4_ports: vec![],
                p4_user: None,
            }
        }

        #[tokio::test]
        async fn get_topology_uses_p4_servers_when_available() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "servers-ok",
                r#"case "$*" in
*servers*)
  printf '%s\n' \
    '... ServerID commit-1' \
    '... Type commit' \
    '... Address 10.0.0.1:1666' \
    '' \
    '... ServerID edge-1' \
    '... Type edge' \
    '... Address 10.0.0.2:1666' \
    '... ReplicatingFrom commit-1'
  ;;
*info*)
  printf '%s\n' '... serverID commit-1' '... serverAddress 10.0.0.1:1666'
  ;;
esac"#,
            );
            let snapshot = client_with(binary).get_topology().await.expect("topology");

            assert_eq!(snapshot.summary.total_servers, 2);
            assert_eq!(snapshot.summary.commit_server_count, 1);
            assert_eq!(snapshot.groups.len(), 1);
            assert_eq!(snapshot.groups[0].commit_server.id, "commit-1");

            let edge = snapshot
                .servers
                .iter()
                .find(|server| server.id == "edge-1")
                .expect("edge node");
            assert_eq!(edge.role, ServerRole::EdgeServer);
            assert_eq!(edge.parent_id.as_deref(), Some("commit-1"));
            assert_eq!(edge.address, "10.0.0.2:1666");
            assert_eq!(edge.status, HealthStatus::Healthy);
        }

        #[tokio::test]
        async fn get_topology_falls_back_to_info_when_servers_is_denied() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "servers-denied",
                r#"case "$*" in
*servers*)
  echo 'User not authorized to run "p4 servers".' >&2
  exit 1
  ;;
*info*)
  printf '%s\n' \
    '... serverID commit-1' \
    '... serverAddress ssl:p4.example.com:1666' \
    '... serverVersion P4D/LINUX26X86_64/2025.2'
  ;;
esac"#,
            );
            let snapshot = client_with(binary).get_topology().await.expect("topology");

            assert_eq!(snapshot.summary.total_servers, 1);
            let node = &snapshot.servers[0];
            assert_eq!(node.id, "commit-1");
            assert_eq!(node.role, ServerRole::CommitServer);
            assert_eq!(node.address, "ssl:p4.example.com:1666");
            assert_eq!(node.version, "P4D/LINUX26X86_64/2025.2");
        }

        #[tokio::test]
        async fn get_topology_falls_back_to_info_when_servers_is_empty() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "servers-empty",
                r#"case "$*" in
*servers*)
  exit 0
  ;;
*info*)
  printf '%s\n' '... serverAddress ssl:p4.example.com:1666'
  ;;
esac"#,
            );
            let snapshot = client_with(binary).get_topology().await.expect("topology");

            assert_eq!(snapshot.summary.total_servers, 1);
            let node = &snapshot.servers[0];
            // No serverID reported by info → defaults to "primary".
            assert_eq!(node.id, "primary");
            assert_eq!(node.address, "ssl:p4.example.com:1666");
        }
    }
}
