use std::collections::{BTreeMap, HashMap, HashSet};
use tokio::process::Command;

use super::{
    commit_server_matches, normalize_depot_filter, sort_changelists_newest_first,
    sort_monitors_newest_first, stamp_commit_groups, summarize_servers,
    validate_commit_group_label, validate_depot_name, validate_sizes_path, validate_stream_name,
    Changelist, ClientWorkspace, Depot, HealthStatus, License, MonitorProcess, P4Client, P4Error,
    P4Group, P4User, PathSize, ProtectEntry, ProtectTable, ServerNode, ServerRole,
    SetCommitGroupResult, Stream, StreamLogBranch, StreamLogEntry, StreamLogRevision,
    TopologySnapshot, Trigger, UpgradeStep, COMMIT_GROUP_PROPERTY,
};
use async_trait::async_trait;

/// One configured commit server connection resolved to a stable server ID.
///
/// `port` is the `-p` value used for this connection (`None` for the implicit
/// default `P4PORT`), and `id` is the `ServerID` reported by `p4 -ztag info`
/// for that connection (falling back to the port string when `info` succeeds
/// without a `serverID`). `server_name` is the optional server name reported
/// by the same `info` call; `commitServer` / `commitGroup` filters accept
/// either identifier. Every entity read through this connection is tagged
/// with `id` as its `commitServer` and `serverId`, and with `commit_group`
/// (the commit root `ServerID`, equal to `id` for a directly connected commit
/// server) as its `commitGroup`.
#[derive(Debug, Clone)]
struct CommitServerTarget {
    port: Option<String>,
    id: String,
    commit_group: String,
    server_name: Option<String>,
}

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

    /// Reads the `p4hub.commitGroup` Perforce property on one connection via
    /// `p4 -ztag property -l -n p4hub.commitGroup`.
    ///
    /// Returns `Some((value, sequence))` when a non-empty value is present.
    /// Any failure (missing permission to read properties, unset property, or
    /// older server) logs at debug/warn and returns `None` so callers fall back
    /// cleanly to the commit root's `ServerID`.
    async fn read_commit_group_property(
        &self,
        port: Option<&str>,
    ) -> Option<(String, Option<String>)> {
        let records = match self
            .run_ztag(port, &["property", "-l", "-n", COMMIT_GROUP_PROPERTY])
            .await
        {
            Ok(records) => records,
            Err(err) => {
                tracing::debug!(
                    port = port.unwrap_or("<default>"),
                    %err,
                    "p4 -ztag property -l failed; using ServerID as commitGroup"
                );
                return None;
            }
        };
        commit_group_from_property_records(&records)
    }

    /// Writes `p4hub.commitGroup` via `p4 property -a -n p4hub.commitGroup -v
    /// <value>` (updating `existing_sequence` when present).
    ///
    /// Translates Perforce permission errors into [`P4Error::PermissionDenied`]
    /// so REST callers receive HTTP `403` with guidance explaining that `admin`
    /// or `super` permission is required.
    async fn write_commit_group_property(
        &self,
        port: Option<&str>,
        value: &str,
        existing_sequence: Option<&str>,
    ) -> Result<(), P4Error> {
        let mut cmd = Command::new(&self.p4_binary);
        if let Some(port) = port {
            cmd.args(["-p", port]);
        }
        if let Some(user) = &self.p4_user {
            cmd.args(["-u", user]);
        }
        cmd.args(["property", "-a", "-n", COMMIT_GROUP_PROPERTY, "-v", value]);
        if let Some(sequence) = existing_sequence.filter(|s| !s.is_empty()) {
            cmd.args(["-s", sequence]);
        }

        let output = cmd
            .output()
            .await
            .map_err(|e| P4Error::CommandFailed(e.to_string()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if is_property_permission_error(&stderr) {
                return Err(P4Error::PermissionDenied(format!(
                    "P4USER lacks permission to write p4 property '{COMMIT_GROUP_PROPERTY}'; Perforce 'admin' or 'super' permission is required to persist commitGroup labels ({stderr})"
                )));
            }
            return Err(P4Error::CommandFailed(stderr));
        }

        Ok(())
    }

    /// Discovers the topology visible from one connection: prefers `p4 -ztag
    /// servers`, falling back to a single-node `p4 -ztag info` view when the
    /// servers list is empty or unavailable (e.g. insufficient permissions).
    ///
    /// The `servers` and `info` probes are independent and run concurrently
    /// (Parallelize-First); a failed `info` probe never fails the whole
    /// topology. `p4 -ztag info` also supplies the connected server's
    /// `ServerID` and `serverVersion`, which `p4 -ztag servers` does not
    /// report: the matching commit server node is enriched with the real
    /// `P4D/...` version so neither `version: "unknown"` nor a `ServerID`
    /// fallback occurs when `p4 info` reports them.
    ///
    /// The composite `(commitGroup, serverId)` identity is stamped on this
    /// port's nodes **before** they are merged with other ports' nodes, so a
    /// duplicated `ServerID` can never resolve its parent chain through an
    /// identically named node reported by another commit server's port.
    async fn topology_for_port(&self, port: Option<&str>) -> Result<Vec<ServerNode>, P4Error> {
        // `servers`, `info`, and the `p4hub.commitGroup` property lookup are
        // independent probes of the same connection: fan them out concurrently.
        let (servers_result, info_result, prop_result) = tokio::join!(
            self.run_ztag(port, &["servers"]),
            self.run_ztag(port, &["info"]),
            self.read_commit_group_property(port)
        );
        let commit_group_override = prop_result.map(|(value, _)| value);

        let mut nodes = match servers_result {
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

        // Probe `p4 -ztag info` for the connected server's identity and
        // version. A failed probe never fails the whole topology: the servers
        // records (or the info fallback below) still carry the view.
        let mut info_failure: Option<P4Error> = None;
        let info_record = match info_result {
            Ok(records) => records.into_iter().next(),
            Err(err) => {
                tracing::warn!(
                    port = port.unwrap_or("<default>"),
                    %err,
                    "p4 -ztag info failed; skipping commit server version enrichment"
                );
                info_failure = Some(err);
                None
            }
        };

        if let Some(info) = &info_record {
            enrich_commit_node_from_info(&mut nodes, info);
        }

        if nodes.is_empty() {
            tracing::debug!(
                port = port.unwrap_or("<default>"),
                "p4 -ztag servers returned no usable records; falling back to p4 -ztag info"
            );
            match info_record {
                Some(ref info) => nodes.push(node_from_info(port, info)),
                // Reuse the first `info` probe's failure instead of re-running
                // the CLI against a server that already failed; an `info`
                // probe that succeeded but reported no records is a parse
                // failure either way.
                None => {
                    return Err(info_failure
                        .unwrap_or_else(|| P4Error::ParseError("empty p4 info output".into())))
                }
            }
        }

        // Apply any persisted `p4hub.commitGroup` property label to this
        // connection's commit root before stamping so every downstream member
        // in its tree inherits the operator-chosen label.
        if let Some(label) = commit_group_override {
            let root_id = info_record
                .as_ref()
                .and_then(|record| ztag_field(record, &["serverID", "ServerID"]))
                .filter(|s| !s.is_empty());
            if let Some(root_id) = root_id {
                for node in &mut nodes {
                    if node.id == root_id || node.server_id == root_id {
                        node.commit_group = label.clone();
                    }
                }
            } else {
                for node in &mut nodes {
                    if node.parent_id.is_none() && node.role.is_commit_root() {
                        node.commit_group = label.clone();
                    }
                }
            }
        }

        // Stamp the composite identity per port, before merging, so each
        // port's own server list is the authoritative source of its commit
        // group membership even when `serverId`s are duplicated across ports.
        stamp_commit_groups(&mut nodes);

        Ok(nodes)
    }

    /// Resolves every configured `P4PORT` to the commit server it connects to.
    ///
    /// Each port is probed with `p4 -ztag info` to learn its `ServerID`, which
    /// becomes the `commitServer` attribution for that server's entities. A
    /// probe failure propagates to the caller instead of being swallowed: a
    /// silently failed probe would turn `?commitServer=`-filtered queries into
    /// empty results. Only when `info` succeeds *without* reporting a
    /// `serverID` is the port string (then `"primary"` for the implicit
    /// default) used as the identifier, so attribution stays stable and
    /// queryable. Ports reporting the same `ServerID` are queried once.
    async fn commit_server_targets(&self) -> Result<Vec<CommitServerTarget>, P4Error> {
        let ports: Vec<Option<String>> = if self.p4_ports.is_empty() {
            vec![None]
        } else {
            self.p4_ports.iter().cloned().map(Some).collect()
        };

        let mut targets = Vec::new();
        let mut seen = HashSet::new();
        for port in ports {
            let target = self.commit_server_target(port.as_deref()).await?;
            if seen.insert(target.id.clone()) {
                targets.push(target);
            }
        }
        Ok(targets)
    }

    /// Resolves one connection to a [`CommitServerTarget`] via `p4 -ztag info`.
    ///
    /// Propagates `info` failures (unreachable server, auth/trust failure, or a
    /// non-runnable `p4` binary) so callers never degrade into silently empty
    /// results. Falls back to the port string (then `"primary"` for the
    /// implicit default connection) only when `info` succeeds without a
    /// `serverID` field.
    async fn commit_server_target(
        &self,
        port: Option<&str>,
    ) -> Result<CommitServerTarget, P4Error> {
        let (info_result, prop_result) = tokio::join!(
            self.run_ztag(port, &["info"]),
            self.read_commit_group_property(port)
        );
        let records = info_result?;
        let info = records.first();
        let id = info
            .and_then(|record| ztag_field(record, &["serverID", "ServerID"]))
            .filter(|server_id| !server_id.is_empty())
            .map(String::from);
        let server_name = info
            .and_then(|record| ztag_field(record, &["serverName", "ServerName"]))
            .filter(|server_name| !server_name.is_empty())
            .map(String::from);
        let id = id.unwrap_or_else(|| port.unwrap_or("primary").to_string());
        let commit_group = prop_result
            .map(|(value, _)| value)
            .unwrap_or_else(|| id.clone());
        Ok(CommitServerTarget {
            port: port.map(String::from),
            commit_group,
            id,
            server_name,
        })
    }

    /// Selects the commit servers to query for a list call.
    ///
    /// `None` selects every configured commit server; a filter list selects the
    /// servers whose accepted identifiers — the `ServerID` and, when reported,
    /// the `p4 -ztag info` server name — match one of the requested identifiers.
    fn selected_targets<'a>(
        targets: &'a [CommitServerTarget],
        commit_servers: Option<&[String]>,
    ) -> Vec<&'a CommitServerTarget> {
        match commit_servers {
            None => targets.iter().collect(),
            Some(filters) => targets
                .iter()
                .filter(|target| {
                    let identifiers: Vec<&str> = std::iter::once(target.id.as_str())
                        .chain(std::iter::once(target.commit_group.as_str()))
                        .chain(target.server_name.as_deref())
                        .collect();
                    commit_server_matches(&identifiers, Some(filters))
                })
                .collect(),
        }
    }

    /// Merges the two strictly read-only license probes for one connection
    /// into a single license entry: `p4 -ztag license -o` (license spec
    /// detail) and `p4 -ztag license -u` (server usage / limit detail).
    ///
    /// Both commands are independent, so they are probed concurrently
    /// (Parallelize-First). `p4 license` is `super`/`admin`-gated on most
    /// servers, and an unlicensed server fails `license -o` outright: a
    /// failure on either probe is logged and treated as "no fields from this
    /// probe" instead of failing the whole license fan-out. Only when **both**
    /// probes fail does the commit server contribute no entry.
    async fn licenses_for_port(&self, port: Option<&str>) -> Option<License> {
        let (spec_result, usage_result) = tokio::join!(
            self.run_ztag(port, &["license", "-o"]),
            self.run_ztag(port, &["license", "-u"])
        );

        let probe =
            |result: Result<Vec<HashMap<String, String>>, P4Error>, command: &str| match result {
                Ok(records) => records.iter().find_map(license_from_record),
                Err(err) => {
                    tracing::warn!(
                        port = port.unwrap_or("<default>"),
                        command,
                        %err,
                        "p4 -ztag license probe failed; \
                         merging remaining license fields for this commit server"
                    );
                    None
                }
            };

        let spec = probe(spec_result, "license -o");
        let usage = probe(usage_result, "license -u");
        match (spec, usage) {
            (Some(spec), Some(usage)) => Some(merge_licenses(spec, usage)),
            (Some(spec), None) => Some(spec),
            (None, Some(usage)) => Some(usage),
            (None, None) => None,
        }
    }

    /// Checks whether one commit server hosts a depot before `p4 changes` is
    /// run against it with a `//<depot>/...` file spec.
    ///
    /// Commit servers in a multi-commit deployment host distinct depots, and
    /// `p4 changes //<depot>/...` fails outright on a server that does not
    /// have the depot (for example `//tools/... - must refer to client
    /// '...'`). Probing `p4 -ztag depots` first lets the fan-out skip such
    /// servers instead of failing the whole request.
    async fn hosts_depot(&self, target: &CommitServerTarget, depot: &str) -> Result<bool, P4Error> {
        let records = self.run_ztag(target.port.as_deref(), &["depots"]).await?;
        let wanted = format!("//{depot}");
        Ok(records.iter().any(|record| {
            let name = canonical_path(ztag_field(record, &["name", "Depot"]).unwrap_or(""));
            name == wanted || name.starts_with(&format!("{wanted}/"))
        }))
    }

    /// Runs `p4 -ztag streamlog <stream>` for every stream of one commit
    /// server (or for the single explicitly filtered stream) and maps the
    /// records onto [`StreamLogEntry`] values.
    ///
    /// Strictly read-only: only `streams` enumeration and `streamlog` queries
    /// are issued, never interactive or mutating flags. Every per-stream
    /// `streamlog` query runs concurrently (Parallelize-First). A stream that
    /// does not exist on this server (`Stream '...' doesn't exist.`) is
    /// skipped instead of failing the whole request: commit servers in a
    /// multi-commit deployment legitimately host disjoint streams, and a
    /// stream deleted between enumeration and the log query is a benign race.
    async fn stream_logs_for_target(
        &self,
        target: &CommitServerTarget,
        stream_filter: Option<&str>,
    ) -> Result<Vec<StreamLogEntry>, P4Error> {
        // Resolve which streams to query on this server: the explicit filter,
        // or every stream reported by `p4 -ztag streams`.
        let streams: Vec<String> = match stream_filter {
            Some(filter) => vec![filter.to_string()],
            None => self
                .run_ztag(target.port.as_deref(), &["streams"])
                .await?
                .iter()
                .filter_map(|record| ztag_field(record, &["Stream", "stream"]).map(canonical_path))
                .filter(|stream| !stream.is_empty())
                .collect(),
        };

        // Parallelize-First: query every stream's spec history concurrently.
        let mut queries = tokio::task::JoinSet::new();
        for stream in streams {
            let client = self.clone();
            let port = target.port.clone();
            queries.spawn(async move {
                let outcome = client
                    .run_ztag(port.as_deref(), &["streamlog", stream.as_str()])
                    .await;
                (stream, outcome)
            });
        }

        let mut entries = Vec::new();
        while let Some(joined) = queries.join_next().await {
            let (stream, outcome) = joined.map_err(|err| {
                P4Error::CommandFailed(format!("p4 streamlog probe failed: {err}"))
            })?;
            match outcome {
                Ok(records) => {
                    for record in &records {
                        if let Some(entry) = stream_log_from_record(record) {
                            entries.push(entry);
                        }
                    }
                }
                Err(err) => {
                    let message = err.to_string().to_lowercase();
                    if message.contains("doesn't exist")
                        || message.contains("does not exist")
                        || message.contains("not found")
                    {
                        tracing::debug!(
                            commit_server = target.id,
                            stream = stream,
                            %err,
                            "p4 -ztag streamlog skipped a stream this commit server \
                             does not host"
                        );
                        continue;
                    }
                    return Err(P4Error::CommandFailed(format!(
                        "p4 -ztag streamlog {stream} failed on commit server {}: {err}",
                        target.id
                    )));
                }
            }
        }

        // JoinSet completion order is arbitrary; sort by stream path so the
        // merged output stays deterministic.
        entries.sort_by(|a, b| a.stream.cmp(&b.stream));
        Ok(entries)
    }
}

/// Parses `p4 -ztag` output into records.
///
/// Real `-ztag` output does not reliably separate records with blank lines:
/// multiline fields such as `desc` may contain embedded *and* trailing blank
/// lines, so splitting purely on blank lines chops a single record in half.
/// Instead, a new record starts when a **repeated key** is encountered (every
/// record re-reports its identifying fields, e.g. `name` for depots or
/// `Stream` for streams). Lines that do not start with `... ` (blank lines and
/// continuation text) are appended to the most recent key's value, which keeps
/// multiline `desc` content intact.
///
/// Trailing whitespace (including accumulated blank lines) is trimmed from
/// every value so callers never see phantom trailing newlines.
pub fn parse_ztag(input: &str) -> Vec<HashMap<String, String>> {
    let mut records = Vec::new();
    let mut current = HashMap::new();
    let mut last_key: Option<String> = None;

    for raw in input.lines() {
        let line = raw.trim_end();
        if let Some(rest) = line.trim_start().strip_prefix("... ") {
            let (key, value) = match rest.split_once(char::is_whitespace) {
                Some((key, value)) => (key, value.trim().to_string()),
                None => (rest, String::new()),
            };
            // A repeated key means the previous record is complete.
            if current.contains_key(key) {
                records.push(std::mem::take(&mut current));
            }
            current.insert(key.to_string(), value);
            last_key = Some(key.to_string());
            continue;
        }

        // Non-tag line (blank line or continuation text): extend the most
        // recent multiline field instead of ending the record.
        if let Some(value) = last_key.as_deref().and_then(|key| current.get_mut(key)) {
            if !value.is_empty() {
                value.push('\n');
            }
            value.push_str(line.trim());
        }
    }
    if !current.is_empty() {
        records.push(current);
    }

    // Drop blank lines accumulated at the end of multiline values.
    for record in &mut records {
        for value in record.values_mut() {
            let trimmed = value.trim_end().to_string();
            *value = trimmed;
        }
    }

    records
}

/// Extracts the global `p4hub.commitGroup` property value and sequence from
/// `p4 -ztag property -l -n p4hub.commitGroup` records.
///
/// Prefers an unscoped (global) record when multiple records are returned.
/// The returned sequence is `None` unless the picked record is the unscoped
/// (global) property: `p4 property -a ... -s <sequence>` updates the global
/// sequence, so a user/group-scoped record's sequence must never be handed to
/// the write path.
/// Returns `None` when no record carries a non-empty `value`.
pub fn commit_group_from_property_records(
    records: &[HashMap<String, String>],
) -> Option<(String, Option<String>)> {
    let is_scoped = |record: &HashMap<String, String>| {
        ztag_field(record, &["scope", "Scope", "scopeName", "ScopeName"]).is_some()
    };
    let pick = |record: &HashMap<String, String>| {
        let value = ztag_field(record, &["value", "Value"])?;
        let sequence = if is_scoped(record) {
            None
        } else {
            ztag_field(record, &["sequence", "Sequence"]).map(str::to_string)
        };
        Some((value.to_string(), sequence))
    };

    // Prefer a global (unscoped) property over user/group-scoped overrides.
    for record in records {
        if !is_scoped(record) {
            if let Some(found) = pick(record) {
                return Some(found);
            }
        }
    }

    records.iter().find_map(pick)
}

/// Returns `true` when `p4 property` stderr indicates the configured `P4USER`
/// lacks `admin`/`super` permission to modify properties.
pub fn is_property_permission_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("you don't have permission")
        || lower.contains("permission for this operation")
        || lower.contains("requires super")
        || lower.contains("requires admin")
        || lower.contains("access denied")
        || lower.contains("must have super")
        || lower.contains("must have admin")
}

/// Returns the first non-empty value among the given `-ztag` key spellings.
///
/// `p4` spells fields inconsistently across commands and versions (for example
/// `desc` vs `Description`, `type` vs `Type`, `name` vs `Depot`), so callers
/// pass every known alias for a field.
fn ztag_field<'a>(record: &'a HashMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|key| record.get(*key).map(String::as_str))
        .map(str::trim)
        .find(|value| !value.is_empty())
}

/// Returns the first non-empty value among the given `-ztag` keys, matched
/// case-insensitively.
///
/// `p4 -ztag license` reports spec keys in one spelling (`License`,
/// `License-Expires`, `IPaddress`, ...) and usage keys in another
/// (`isLicensed`, `userCount`, `licenseExpires`, ...), and the casing is not
/// stable across p4 versions, so license callers match every known alias
/// without caring about case.
fn ztag_field_ci<'a>(record: &'a HashMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        record.iter().find_map(|(record_key, value)| {
            record_key
                .eq_ignore_ascii_case(key)
                .then(|| value.trim())
                .filter(|value| !value.is_empty())
        })
    })
}

/// Parses a `-ztag` boolean flag (`true`/`false`, case-insensitive).
fn ztag_bool(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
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

/// Maps one `p4 -ztag depots` record onto a typed [`Depot`], preserving every
/// field reported by real `p4 -ztag depots` output.
///
/// A single record carries no commit server identity, so
/// [`Depot::commit_server`] starts empty and is stamped with the `ServerID` of
/// the connection the record was read from by the
/// [`P4Client::list_depots`](super::P4Client::list_depots) fan-out.
pub fn depot_from_record(record: &HashMap<String, String>) -> Depot {
    Depot {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        name: canonical_path(ztag_field(record, &["name", "Depot"]).unwrap_or("")),
        time: ztag_field(record, &["time", "Time"]).and_then(|time| time.parse::<i64>().ok()),
        depot_type: ztag_field(record, &["type", "Type"])
            .unwrap_or("local")
            .to_string(),
        extra: ztag_field(record, &["extra", "Extra"]).map(str::to_string),
        map: ztag_field(record, &["map", "Map"])
            .unwrap_or_default()
            .to_string(),
        description: ztag_field(record, &["desc", "Description"])
            .unwrap_or_default()
            .to_string(),
        stream_depth: ztag_field(record, &["streamDepth", "StreamDepth", "streamdepth"])
            .and_then(|depth| depth.parse::<u32>().ok()),
        spec_map: ztag_field(record, &["specMap", "SpecMap"]).map(str::to_string),
    }
}

/// Parses one `Protections<N>` line from `p4 -ztag protect -o` into a typed
/// [`ProtectEntry`], preserving the raw text verbatim.
///
/// The first four whitespace-separated tokens are `access`, `kind`, `name`,
/// and `host`; everything remaining (trimmed) is kept as `path` so quoted
/// depot paths with spaces and leading `-` exclusions stay intact.
pub fn parse_protect_entry(index: usize, raw: &str) -> ProtectEntry {
    let trimmed = raw.trim();
    let mut parts = Vec::with_capacity(4);
    let mut rest = trimmed;
    for _ in 0..4 {
        rest = rest.trim_start();
        if let Some(pos) = rest.find(char::is_whitespace) {
            parts.push(&rest[..pos]);
            rest = &rest[pos..];
        } else {
            parts.push(rest);
            rest = "";
            break;
        }
    }
    let path = rest.trim();

    ProtectEntry {
        index,
        access: parts.first().copied().unwrap_or_default().to_string(),
        kind: parts.get(1).copied().unwrap_or_default().to_string(),
        name: parts.get(2).copied().unwrap_or_default().to_string(),
        host: parts.get(3).copied().unwrap_or_default().to_string(),
        path: path.to_string(),
        raw: trimmed.to_string(),
    }
}

/// Maps one `p4 -ztag protect -o` record onto a typed [`ProtectTable`],
/// preserving every field reported by the server (`Update`, `Description`,
/// `SubProtections`, and indexed `Protections<N>` entries sorted numerically).
pub fn protect_table_from_record(record: &HashMap<String, String>) -> ProtectTable {
    let mut indexed_entries: Vec<(usize, ProtectEntry)> = record
        .iter()
        .filter_map(|(key, value)| {
            let suffix = key
                .strip_prefix("Protections")
                .or_else(|| key.strip_prefix("protections"))?;
            let index = suffix.parse::<usize>().ok()?;
            Some((index, parse_protect_entry(index, value)))
        })
        .collect();
    indexed_entries.sort_by_key(|(index, _)| *index);

    ProtectTable {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        update: ztag_field(record, &["Update", "update"]).map(str::to_string),
        description: ztag_field(record, &["Description", "desc", "description"])
            .map(str::to_string),
        sub_protections: ztag_field(record, &["SubProtections", "subProtections"])
            .map(str::to_string),
        protections: indexed_entries
            .into_iter()
            .map(|(_, entry)| entry)
            .collect(),
        error: None,
    }
}

/// Maps one official Perforce `Services:` or `Type` token onto a typed
/// [`ServerRole`], or `None` when the token is not a recognized service name.
///
/// `p4` spells service names inconsistently across commands and versions
/// (`commit`, `standard`, `standalone`, `edge`, `forward`, `forwarding replica`,
/// `replica`, `build replica`, `build-server`, `proxy`, `broker`, `P4AUTH`, ...),
/// so matching is case-insensitive and tolerates spaces, underscores, and
/// hyphens. Capability tokens such as `r=1` or `p=1` never match and return
/// `None`.
pub fn server_role_from_service_token(raw: &str) -> Option<ServerRole> {
    let normalized = raw.trim().to_ascii_lowercase();
    let normalized = normalized.replace([' ', '_'], "-");
    match normalized.as_str() {
        "standard" | "standalone" => Some(ServerRole::Standard),
        "commit" | "commit-server" => Some(ServerRole::CommitServer),
        "edge" | "edge-server" => Some(ServerRole::EdgeServer),
        "forward"
        | "forwarding"
        | "forward-replica"
        | "forwarding-replica"
        | "forward-replication" => Some(ServerRole::ForwardingReplica),
        "replica" => Some(ServerRole::Replica),
        "build" | "build-replica" | "build-server" => Some(ServerRole::BuildServer),
        "standby" => Some(ServerRole::Standby),
        "forward-standby" | "forwarding-standby" => Some(ServerRole::ForwardingStandby),
        "depot-master" => Some(ServerRole::DepotMaster),
        "depot-standby" => Some(ServerRole::DepotStandby),
        "workspace" | "workspace-server" => Some(ServerRole::WorkspaceServer),
        "p4auth" => Some(ServerRole::P4Auth),
        "p4change" => Some(ServerRole::P4Change),
        "proxy" | "p4p" => Some(ServerRole::Proxy),
        "broker" | "p4broker" => Some(ServerRole::Broker),
        _ => None,
    }
}

/// Maps a `p4 -ztag servers` `Type` value onto a typed [`ServerRole`].
///
/// Unknown or missing types default to [`ServerRole::ForwardingReplica`]:
/// such nodes stay out of commit groups unless their `ReplicatingFrom` chain
/// resolves to a primary (commit/standard/depot-master) server.
pub fn server_role_from_type(raw: &str) -> ServerRole {
    server_role_from_service_token(raw).unwrap_or(ServerRole::ForwardingReplica)
}

/// Derives a [`ServerRole`] from a `p4 -ztag servers` `Services` value.
///
/// `Services` may enumerate service role names (e.g. `commit-server standard`)
/// alongside capability flags (e.g. `r=1 p=1 c=1 l=1`) and repeated whitespace.
/// The whole value is first matched as a single (possibly multi-word) service
/// name; capability `key=value` tokens are then stripped, and the remaining
/// words are retried joined as one hyphenated multi-word name (so `r=1
/// forwarding standby` and `forwarding  standby` both match
/// `forwarding-standby`) before falling back to scanning single tokens left to
/// right. Returns `None` when no part of the value names a known service.
pub fn server_role_from_services(raw: &str) -> Option<ServerRole> {
    if let Some(role) = server_role_from_service_token(raw) {
        return Some(role);
    }

    // Drop capability flags and normalize each word so adjacent multi-word
    // phrases survive collapsed/repeated whitespace.
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter(|token| !token.contains('='))
        .map(|token| token.trim().to_ascii_lowercase().replace('_', "-"))
        .collect();

    // Retry the remaining words as one multi-word service name
    // (e.g. `depot master`, `forwarding standby`, `depot standby`).
    if tokens.len() > 1 {
        let joined = tokens.join("-");
        if let Some(role) = server_role_from_service_token(&joined) {
            return Some(role);
        }
    }

    tokens
        .iter()
        .map(String::as_str)
        .find_map(server_role_from_service_token)
}

/// Maps one `p4 -ztag servers` record onto a typed [`ServerNode`].
///
/// Returns `None` for records without a `ServerID`. The role is derived from
/// the `Services` field when it names a known service (e.g. `proxy`, `broker`),
/// otherwise from the `Type` field. `ReplicatingFrom` becomes
/// the node's `parent_id` (ignored when empty or self-referential), which lets
/// [`group_by_commit_server`](super::group_by_commit_server) attach edges,
/// replicas, proxies, brokers, and standbys to the right primary server root.
/// The remaining record fields (`Description`, ...) are parsed by [`parse_ztag`]
/// and available for future health/load enrichment; `ServerNode` currently maps
/// only the topology-defining fields.
pub fn server_node_from_record(record: &HashMap<String, String>) -> Option<ServerNode> {
    let id = record
        .get("ServerID")
        .map(String::as_str)
        .unwrap_or_default()
        .trim();
    if id.is_empty() {
        return None;
    }

    // A recognized service name in `Services` outranks the `Type` field;
    // capability-only `Services` values (e.g. `r=1 p=1`) fall through.
    let role = record
        .get("Services")
        .and_then(|services| server_role_from_services(services))
        .unwrap_or_else(|| {
            server_role_from_type(record.get("Type").map(String::as_str).unwrap_or(""))
        });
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
        // `p4 -ztag servers` reports no commit group membership; the
        // composite `(commitGroup, serverId)` identity is stamped by
        // [`stamp_commit_groups`] from the `ReplicatingFrom` parent chain.
        commit_group: String::new(),
        server_id: id.to_string(),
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

/// Enriches the commit server node matching the connected `p4 -ztag info`
/// server with the `serverVersion` that `p4 -ztag servers` does not report.
///
/// `p4 -ztag servers` omits per-server version details, so without this
/// enrichment every commit server node would report `version: "unknown"`
/// even though `p4 info` on the same port knows the real `P4D/...` version.
/// Nodes are matched by `ServerID`; a missing or blank `serverID` /
/// `serverVersion` simply leaves the node untouched.
fn enrich_commit_node_from_info(nodes: &mut [ServerNode], info: &HashMap<String, String>) {
    let Some(server_id) = ztag_field(info, &["serverID", "ServerID"]) else {
        return;
    };
    let Some(node) = nodes.iter_mut().find(|node| node.id == server_id) else {
        return;
    };
    if let Some(version) = ztag_field(info, &["serverVersion", "ServerVersion"]) {
        node.version = version.to_string();
    }
}

/// Maps one `p4 -ztag info` record onto a single [`ServerNode`] for the
/// connected server, used both for the topology fallback view (when
/// `p4 -ztag servers` is unavailable) and for commit server enrichment.
///
/// The `ServerID` falls back to the port string (then `"primary"` for the
/// implicit default connection) only when `info` succeeds without reporting
/// one — matching [`resolve_commit_target`](CliP4Client::commit_server_target)
/// so `/api/v1/topology` and the `commitServer` attribution of
/// `/api/v1/{depots,streams,changes}` never diverge — and the `serverVersion`
/// to `"unknown"` when `info` omits it.
fn node_from_info(port: Option<&str>, info: &HashMap<String, String>) -> ServerNode {
    let server_id = ztag_field(info, &["serverID", "ServerID"])
        .or_else(|| port.filter(|port| !port.is_empty()))
        .unwrap_or("primary");
    let address = ztag_field(info, &["serverAddress", "ServerAddress"])
        .map(String::from)
        .or_else(|| port.map(String::from))
        .unwrap_or_else(|| "unknown".into());
    let version = ztag_field(info, &["serverVersion", "ServerVersion"]).unwrap_or("unknown");

    ServerNode {
        id: server_id.to_string(),
        name: server_id.to_string(),
        commit_group: String::new(),
        server_id: server_id.to_string(),
        role: ServerRole::CommitServer,
        region: "local".into(),
        address,
        version: version.to_string(),
        status: HealthStatus::Healthy,
        parent_id: None,
        replication_lag_ms: 0,
        active_users: 0,
        active_commands: 0,
        uptime_seconds: 0,
        cpu_percent: 0.0,
        memory_percent: 0.0,
    }
}

/// Maps one `p4 -ztag streams` record onto a typed [`Stream`], preserving every
/// field reported by real `p4 -ztag streams` output.
///
/// Unpublished streams report `Parent none` (or omit the field); both map to
/// [`Stream::parent`] `None`.
pub fn stream_from_record(record: &HashMap<String, String>) -> Stream {
    let raw_stream = ztag_field(record, &["Stream", "stream"]).unwrap_or("");
    let stream = canonical_path(raw_stream);
    let depot = match ztag_field(record, &["Depot", "depot"]) {
        Some(depot) => depot.to_string(),
        None => stream
            .trim_start_matches("//")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string(),
    };
    let name = ztag_field(record, &["Name", "name"])
        .unwrap_or_else(|| stream.rsplit('/').next().unwrap_or_default())
        .to_string();
    let stream_type = ztag_field(record, &["Type", "StreamType", "streamType"])
        .unwrap_or("unpublished")
        .to_string();
    let parent = ztag_field(record, &["Parent", "parent"]).and_then(|parent| {
        let normalized = parent.trim().to_ascii_lowercase();
        if normalized == "none" || normalized == "//none" {
            None
        } else {
            Some(canonical_path(parent))
        }
    });
    Stream {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        stream,
        update: ztag_field(record, &["Update", "update"])
            .and_then(|update| update.parse::<i64>().ok()),
        access: ztag_field(record, &["Access", "access"])
            .and_then(|access| access.parse::<i64>().ok()),
        owner: ztag_field(record, &["Owner", "owner"])
            .unwrap_or_default()
            .to_string(),
        name,
        depot,
        parent,
        stream_type,
        description: ztag_field(record, &["desc", "Description"])
            .unwrap_or_default()
            .to_string(),
        options: ztag_field(record, &["Options", "options"]).map(str::to_string),
        firmer_than_parent: ztag_field(record, &["firmerThanParent", "FirmerThanParent"])
            .map(str::to_string),
        change_flows_to_parent: ztag_bool(ztag_field(
            record,
            &["changeFlowsToParent", "ChangeFlowsToParent"],
        )),
        change_flows_from_parent: ztag_bool(ztag_field(
            record,
            &["changeFlowsFromParent", "ChangeFlowsFromParent"],
        )),
        base_parent: ztag_field(record, &["baseParent", "BaseParent"]).map(str::to_string),
        parent_view: ztag_field(record, &["ParentView", "parentView"]).map(str::to_string),
    }
}

/// Maps one `p4 -ztag changes -l` record onto a typed [`Changelist`],
/// preserving every field reported by real `p4 -ztag changes -l` output.
///
/// Real `p4 changes` never reports `status new` (that value only appears in an
/// unsaved `p4 change -o` form); numbered pending changelists report `status
/// pending` along with their creation `time`, `changeType`, and `desc`. All of
/// `time`, `changeType`, and `path` stay optional. Records without a numeric
/// `change` are skipped. [`Changelist::commit_server`] is stamped by the
/// multi-commit fan-out in [`P4Client::list_changes`](super::P4Client::list_changes).
pub fn changelist_from_record(record: &HashMap<String, String>) -> Option<Changelist> {
    let change = ztag_field(record, &["change", "Change"])?
        .parse::<u64>()
        .ok()?;
    Some(Changelist {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        change,
        time: ztag_field(record, &["time", "Time"]).and_then(|time| time.parse::<i64>().ok()),
        user: ztag_field(record, &["user", "User"])
            .unwrap_or_default()
            .to_string(),
        client: ztag_field(record, &["client", "Client"])
            .unwrap_or_default()
            .to_string(),
        status: ztag_field(record, &["status", "Status"])
            .unwrap_or_default()
            .to_string(),
        change_type: ztag_field(record, &["changeType", "ChangeType"]).map(str::to_string),
        path: ztag_field(record, &["path", "Path"]).map(str::to_string),
        description: ztag_field(record, &["desc", "Description"])
            .unwrap_or_default()
            .to_string(),
    })
}

/// Maps one `p4 -ztag sizes -s <path>` record onto a typed [`PathSize`].
///
/// Mirrors all fields reported by `p4 -ztag sizes -s` (`path`, `fileCount`,
/// `fileSize`, and optional `blockCount`). Falls back to `default_path` when
/// `p4` omits the `path` field. Commit server attribution is stamped by the
/// concurrent fan-out in [`P4Client::list_sizes`](super::P4Client::list_sizes).
pub fn path_size_from_record(record: &HashMap<String, String>, default_path: &str) -> PathSize {
    let path = ztag_field(record, &["path", "Path", "depotFile"])
        .unwrap_or(default_path)
        .to_string();
    let file_count = ztag_field(record, &["fileCount", "FileCount"])
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let file_size = ztag_field(record, &["fileSize", "FileSize"])
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let block_count =
        ztag_field(record, &["blockCount", "BlockCount"]).and_then(|v| v.parse::<u64>().ok());

    PathSize {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        path,
        file_count,
        file_size,
        block_count,
        error: None,
    }
}

/// Returns the next quote-aware token of `s` plus the remaining string.
///
/// Real `p4 -ztag triggers -o` tables double-quote fields that contain
/// spaces (e.g. a depot path like `"//depot/My Project/..."`), so a plain
/// `split_whitespace()` would corrupt them. A quoted token yields its
/// content with the surrounding quotes stripped; an unterminated quote
/// consumes the rest of the string as a single token.
fn next_trigger_token(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('"') {
        return match rest.find('"') {
            Some(end) => Some((&rest[..end], &rest[end + 1..])),
            None => Some((rest, "")),
        };
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    Some((&s[..end], &s[end..]))
}

/// Parses one `TriggersN` triggers-table entry (`<name> <type> <path>
/// <command>`) into a typed [`Trigger`].
///
/// `p4 -ztag triggers -o` reports the triggers spec as a single record whose
/// indexed `Triggers0`, `Triggers1`, ... fields each hold one table entry. The
/// first three tokens are the trigger name, type (e.g. `change-commit`,
/// `change-content`, `form-in`), and path; they are scanned quote-aware
/// because paths containing spaces arrive double-quoted (e.g. `"//depot/My
/// Project/..."`). Everything after the third token is the command, taken
/// verbatim (only trimmed) so consecutive whitespace inside the command --
/// and any quoting Perforce applied to it -- is preserved exactly. Entries
/// with fewer than three tokens are skipped. The entry keeps its table
/// `index` (the numeric suffix of `TriggersN`) so consumers can order and key
/// rows even when the same trigger name repeats on consecutive lines.
fn trigger_from_entry(index: usize, entry: &str) -> Option<Trigger> {
    let (name, rest) = next_trigger_token(entry)?;
    let (trigger_type, rest) = next_trigger_token(rest)?;
    let (path, rest) = next_trigger_token(rest)?;
    let command = rest.trim().to_string();
    Some(Trigger {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        index,
        name: name.to_string(),
        trigger_type: trigger_type.to_string(),
        path: path.to_string(),
        command,
        raw: entry.trim().to_string(),
    })
}

/// Maps one `p4 -ztag triggers -o` spec record onto every [`Trigger`] it
/// carries, in table order.
///
/// The record holds one `TriggersN` field per table entry; entries are
/// collected in numeric `N` order and **all** are preserved (Perforce
/// triggers legitimately repeat a name on consecutive lines to map multiple
/// paths, so entries are never deduplicated). Records without any well-formed
/// `TriggersN` entry yield an empty list. [`Trigger::commit_server`] is
/// stamped by the multi-commit fan-out in
/// [`P4Client::list_triggers`](super::P4Client::list_triggers).
pub fn triggers_from_record(record: &HashMap<String, String>) -> Vec<Trigger> {
    let mut indexed: Vec<(usize, &str)> = record
        .iter()
        .filter_map(|(key, value)| {
            let suffix = key.strip_prefix("Triggers")?;
            suffix
                .parse::<usize>()
                .ok()
                .map(|index| (index, value.as_str()))
        })
        .collect();
    indexed.sort_by_key(|(index, _)| *index);
    indexed
        .into_iter()
        .filter_map(|(index, value)| trigger_from_entry(index, value))
        .collect()
}

/// True when `err` is a per-server privileges refusal (e.g. `triggers` is
/// super/admin-only on that commit server) rather than a transport or
/// execution failure. `p4` reports refusals as "User <name> does not have
/// permission for that command." or "Access for user <name> has been
/// denied."; other error kinds are always treated as real failures.
fn is_permission_denied(err: &P4Error) -> bool {
    match err {
        P4Error::CommandFailed(message) => {
            let lowered = message.to_lowercase();
            lowered.contains("permission") || lowered.contains("access has been denied")
        }
        _ => false,
    }
}

/// Maps one `p4 -ztag license` record (from either the `license -o` spec
/// probe or the `license -u` usage probe) onto a typed [`License`],
/// preserving every field reported by real Perforce output:
///
/// - `p4 -ztag license -o`: `License`, `License-Expires`, `Support-Expires`,
///   `Customer`, `Application`, `IPaddress`, `Platform`, `Users`, `Clients`,
///   `Files`, and the `Capabilities*` family.
/// - `p4 -ztag license -u`: `isLicensed`, `userCount`/`userLimit`,
///   `clientCount`/`clientLimit`, `fileCount`/`fileLimit`,
///   `repoCount`/`repoLimit`, `licenseExpires`, `licenseTimeRemaining`, and
///   `supportExpires`.
///
/// `p4` spells license fields inconsistently across commands and versions
/// (case and hyphenation vary), so every known alias is accepted, matched
/// case-insensitively. A record that reports **no** recognized license field
/// is skipped. Expiration values stay raw strings (`permanent` licenses omit
/// them); [`License::commit_server`] is stamped by the multi-commit fan-out
/// in [`P4Client::list_licenses`](super::P4Client::list_licenses).
pub fn license_from_record(record: &HashMap<String, String>) -> Option<License> {
    let field = |keys: &[&str]| ztag_field_ci(record, keys).map(str::to_string);
    let number = |keys: &[&str]| {
        ztag_field_ci(record, keys).and_then(|value| value.trim().parse::<i64>().ok())
    };

    let license = field(&["License"]);
    let license_expires = field(&["License-Expires", "licenseExpires"]);
    let support_expires = field(&["Support-Expires", "supportExpires"]);
    let customer = field(&["Customer"]);
    let application = field(&["Application"]);
    let ip_address = field(&["IPaddress", "IPAddress"]);
    let platform = field(&["Platform"]);
    let users = field(&["Users"]);
    let clients = field(&["Clients"]);
    let files = field(&["Files"]);
    let is_licensed = ztag_bool(ztag_field_ci(record, &["isLicensed"]));
    let user_count = number(&["userCount"]);
    let user_limit = number(&["userLimit"]);
    let client_count = number(&["clientCount"]);
    let client_limit = number(&["clientLimit"]);
    let file_count = number(&["fileCount"]);
    let file_limit = number(&["fileLimit"]);
    let repo_count = number(&["repoCount"]);
    let repo_limit = number(&["repoLimit"]);
    let license_time_remaining = field(&["licenseTimeRemaining"]);

    // The `Capabilities*` family reports one key per licensed capability
    // (`Capabilities0`, `Capabilities1`, ...); collect them in key order so
    // the merged entry is deterministic.
    let mut capabilities: Vec<(&String, &String)> = record
        .iter()
        .filter(|(key, _)| key.to_ascii_lowercase().starts_with("capabilities"))
        .collect();
    capabilities.sort_by_key(|(left, _)| *left);
    let capabilities = capabilities
        .into_iter()
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect::<Vec<String>>();

    let recognized = license.is_some()
        || license_expires.is_some()
        || support_expires.is_some()
        || customer.is_some()
        || application.is_some()
        || ip_address.is_some()
        || platform.is_some()
        || users.is_some()
        || clients.is_some()
        || files.is_some()
        || is_licensed.is_some()
        || user_count.is_some()
        || user_limit.is_some()
        || client_count.is_some()
        || client_limit.is_some()
        || file_count.is_some()
        || file_limit.is_some()
        || repo_count.is_some()
        || repo_limit.is_some()
        || license_time_remaining.is_some()
        || !capabilities.is_empty();
    if !recognized {
        return None;
    }

    Some(License {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        license,
        license_expires,
        support_expires,
        customer,
        application,
        ip_address,
        platform,
        users,
        clients,
        files,
        capabilities,
        is_licensed,
        user_count,
        user_limit,
        client_count,
        client_limit,
        file_count,
        file_limit,
        repo_count,
        repo_limit,
        license_time_remaining,
    })
}

/// Merges the `p4 -ztag license -o` spec entry and the `p4 -ztag license -u`
/// usage entry for one commit server into a single [`License`]. Spec fields
/// win when both probes report the same field; usage fields fill every gap
/// (e.g. an unlicensed server whose `license -o` probe failed still reports
/// its `license -u` limits).
fn merge_licenses(spec: License, usage: License) -> License {
    License {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        license: spec.license.or(usage.license),
        license_expires: spec.license_expires.or(usage.license_expires),
        support_expires: spec.support_expires.or(usage.support_expires),
        customer: spec.customer.or(usage.customer),
        application: spec.application.or(usage.application),
        ip_address: spec.ip_address.or(usage.ip_address),
        platform: spec.platform.or(usage.platform),
        users: spec.users.or(usage.users),
        clients: spec.clients.or(usage.clients),
        files: spec.files.or(usage.files),
        capabilities: if spec.capabilities.is_empty() {
            usage.capabilities
        } else {
            spec.capabilities
        },
        is_licensed: spec.is_licensed.or(usage.is_licensed),
        user_count: spec.user_count.or(usage.user_count),
        user_limit: spec.user_limit.or(usage.user_limit),
        client_count: spec.client_count.or(usage.client_count),
        client_limit: spec.client_limit.or(usage.client_limit),
        file_count: spec.file_count.or(usage.file_count),
        file_limit: spec.file_limit.or(usage.file_limit),
        repo_count: spec.repo_count.or(usage.repo_count),
        repo_limit: spec.repo_limit.or(usage.repo_limit),
        license_time_remaining: spec.license_time_remaining.or(usage.license_time_remaining),
    }
}

/// Maps one `p4 -ztag monitor show -a -l` record onto a typed
/// [`MonitorProcess`], preserving every field reported by real
/// `p4 -ztag monitor show` output: `id` (PID), `status`, `user`, `time`
/// (elapsed `HH:MM:SS` duration), `prog`, and `args` (reported by `-a`).
/// Fields such as `client`/`host` require `-e`, which this endpoint never
/// passes.
///
/// Records without a numeric `id` are skipped. `time` (not every record
/// reports an elapsed duration) and `args` (empty when the process has no
/// arguments) stay optional. [`MonitorProcess::commit_server`] is stamped by
/// the multi-commit fan-out in [`P4Client::list_monitor`](super::P4Client::list_monitor).
pub fn monitor_from_record(record: &HashMap<String, String>) -> Option<MonitorProcess> {
    let id = ztag_field(record, &["id", "Id"])?.parse::<u64>().ok()?;
    Some(MonitorProcess {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        id,
        status: ztag_field(record, &["status", "Status"])
            .unwrap_or_default()
            .to_string(),
        user: ztag_field(record, &["user", "User"])
            .unwrap_or_default()
            .to_string(),
        time: ztag_field(record, &["time", "Time"]).map(str::to_string),
        prog: ztag_field(record, &["prog", "Prog"])
            .unwrap_or_default()
            .to_string(),
        args: ztag_field(record, &["args", "Args"]).map(str::to_string),
    })
}

/// Maps one `p4 -ztag upgrades` record onto a typed [`UpgradeStep`],
/// preserving every field reported by real `p4 -ztag upgrades` output:
/// `upgrade` (the step name), `state` (`needed`, `pending`, `running`,
/// `completed`, `isolated`, or `failed`), and the `began`/`finished` unix
/// epoch timestamps.
///
/// Servers only report `began`/`finished` for steps that actually started or
/// completed (deprecated placeholder steps report only `state`), so those
/// stay optional. Records without an `upgrade` step name are skipped.
/// [`UpgradeStep::commit_server`] is stamped by the multi-commit fan-out in
/// [`P4Client::list_upgrades`](super::P4Client::list_upgrades).
pub fn upgrade_from_record(record: &HashMap<String, String>) -> Option<UpgradeStep> {
    let upgrade = ztag_field(record, &["upgrade", "Upgrade"])?.to_string();
    Some(UpgradeStep {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        upgrade,
        state: ztag_field(record, &["state", "State"])
            .unwrap_or_default()
            .to_string(),
        began: ztag_field(record, &["began", "Began"]).and_then(|value| value.parse::<i64>().ok()),
        finished: ztag_field(record, &["finished", "Finished"])
            .and_then(|value| value.parse::<i64>().ok()),
    })
}

/// Maps one `p4 -ztag users` record onto a typed [`P4User`], preserving
/// every field reported by real `p4 -ztag users` output.
///
/// Real servers omit some fields for some users (service accounts commonly
/// have no `email` or `FullName`), so those stay optional. Records without a
/// `User` name are skipped. [`P4User::commit_server`] is stamped by the
/// multi-commit fan-out in [`P4Client::list_users`](super::P4Client::list_users).
pub fn user_from_record(record: &HashMap<String, String>) -> Option<P4User> {
    let user = ztag_field(record, &["User", "user"])?.to_string();
    Some(P4User {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        user,
        email: ztag_field(record, &["email", "Email"]).map(str::to_string),
        full_name: ztag_field(record, &["FullName", "fullName", "fullname"]).map(str::to_string),
        update: ztag_field(record, &["Update", "update"])
            .and_then(|update| update.parse::<i64>().ok()),
        access: ztag_field(record, &["Access", "access"])
            .and_then(|access| access.parse::<i64>().ok()),
        access_count: ztag_field(record, &["AccessCount", "accessCount", "accesscount"])
            .and_then(|count| count.parse::<u64>().ok()),
        user_type: ztag_field(record, &["Type", "type", "UserType", "userType"])
            .map(str::to_string),
        auth_method: ztag_field(record, &["AuthMethod", "authMethod", "authmethod"])
            .map(str::to_string),
    })
}

/// Maps one `p4 -ztag clients` record onto a typed [`ClientWorkspace`],
/// mirroring the complete field set real `p4 -ztag clients` output reports:
/// `client`, `Owner`, `Host`, `Root`, `Stream`, `Description`, `Options`,
/// `SubmitOptions`, `LineEnd`, `Update`, and `Access`, plus the optional
/// `Type`, `StreamAtChange`, `Backup`, and client-bound `ServerID` fields
/// real servers only emit under some conditions. Real servers omit some
/// fields for some clients (CI/service workspaces commonly have no `Stream`,
/// `Root`, or `Description`), so those stay optional. Records without a
/// client workspace `client` name are skipped. [`ClientWorkspace::commit_server`]
/// is stamped by the multi-commit fan-out in
/// [`P4Client::list_clients`](super::P4Client::list_clients).
pub fn client_workspace_from_record(record: &HashMap<String, String>) -> Option<ClientWorkspace> {
    // Real `p4 -ztag clients` emits the workspace name under the `client`
    // key; the remaining spellings are tolerated for robustness.
    let client = ztag_field(record, &["client", "Client", "name", "Name"])?.to_string();
    Some(ClientWorkspace {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        client,
        owner: ztag_field(record, &["Owner", "owner"])
            .unwrap_or_default()
            .to_string(),
        host: ztag_field(record, &["Host", "host"]).map(str::to_string),
        root: ztag_field(record, &["Root", "root"]).map(str::to_string),
        stream: ztag_field(record, &["Stream", "stream"]).map(str::to_string),
        description: ztag_field(record, &["Description", "desc", "description"])
            .unwrap_or_default()
            .to_string(),
        options: ztag_field(record, &["Options", "options"]).map(str::to_string),
        submit_options: ztag_field(record, &["SubmitOptions", "submitOptions", "submitoptions"])
            .map(str::to_string),
        line_end: ztag_field(record, &["LineEnd", "lineEnd", "lineend"]).map(str::to_string),
        client_type: ztag_field(record, &["Type", "type"]).map(str::to_string),
        stream_at_change: ztag_field(
            record,
            &["StreamAtChange", "streamAtChange", "streamatchange"],
        )
        .and_then(|change| change.parse::<i64>().ok()),
        backup: ztag_field(record, &["Backup", "backup"]).map(str::to_string),
        client_server_id: ztag_field(record, &["ServerID", "serverID", "serverId", "serverid"])
            .map(str::to_string),
        update: ztag_field(record, &["Update", "update"])
            .and_then(|update| update.parse::<i64>().ok()),
        access: ztag_field(record, &["Access", "access"])
            .and_then(|access| access.parse::<i64>().ok()),
    })
}

/// Splits a `p4 -ztag streamlog` ztag key into `(base, revision, sub-index)`.
///
/// Real `p4 -ztag streamlog` output numbers every per-revision field with the
/// revision index (`change0`, `action1`, `desc12`, ...) and numbers the
/// comma-indexed branch provenance sub-fields with both the revision and the
/// sub-index (`how2,0`, `stream2,0`, `field2,1`, `startFromChange2,0`,
/// `endFromChange2,3`). The record-identifying `stream` key carries no digits
/// and returns `None`. Returns `None` for keys that are not `<base><N>[,<M>]`
/// shaped.
fn split_streamlog_key(key: &str) -> Option<(&str, u32, Option<u32>)> {
    let (head, sub) = match key.split_once(',') {
        Some((head, sub)) => (head, sub.parse::<u32>().ok()),
        None => (key, None),
    };
    let digit_start = head.find(|c: char| c.is_ascii_digit())?;
    let (base, number) = head.split_at(digit_start);
    // The comma sub-index is required for provenance keys but tolerated as
    // `None` here; callers only consult it for branch sub-fields.
    Some((base, number.parse::<u32>().ok()?, sub))
}

/// Mutable per-revision accumulator used while mapping a
/// `p4 -ztag streamlog` record.
#[derive(Default)]
struct StreamLogRevisionParts {
    change: Option<u64>,
    action: String,
    time: Option<i64>,
    user: Option<String>,
    client: Option<String>,
    associated_change: Option<u64>,
    description: String,
}

/// Maps one `p4 -ztag streamlog <stream>` record onto a typed
/// [`StreamLogEntry`], mirroring the complete indexed field set real output
/// reports: the record `stream` spec path plus `change<N>`, `action<N>`,
/// `time<N>`, `user<N>`, `client<N>`, `associatedChange<N>`, `desc<N>`, and
/// the optional comma-indexed branch provenance sub-fields `how<N,M>`,
/// `stream<N,M>`, `field<N,M>`, `startFromChange<N,M>`, and
/// `endFromChange<N,M>`.
///
/// Real servers omit some fields for some revisions (unsubmitted edits report
/// no `change`/`associatedChange`; `user`/`client` appear only when a user
/// saved the spec), so those stay optional. Records without a `stream` spec
/// path are skipped. [`StreamLogEntry::commit_server`] is stamped by the
/// multi-commit fan-out in
/// [`P4Client::list_stream_logs`](super::P4Client::list_stream_logs).
///
/// Revisions keep p4's newest-first order: revision index `0` is the newest
/// revision of the stream spec.
pub fn stream_log_from_record(record: &HashMap<String, String>) -> Option<StreamLogEntry> {
    let stream = canonical_path(ztag_field(record, &["stream", "Stream"]).unwrap_or(""));
    if stream.is_empty() {
        return None;
    }

    let mut revisions: BTreeMap<u32, StreamLogRevisionParts> = BTreeMap::new();
    // Branch provenance keyed by (revision, sub-index) so multiple provenance
    // entries of one revision (e.g. several copied fields) keep p4 order.
    let mut branches: BTreeMap<(u32, u32), StreamLogBranch> = BTreeMap::new();

    for (key, value) in record {
        let Some((base, revision, sub)) = split_streamlog_key(key) else {
            continue;
        };
        match base.to_ascii_lowercase().as_str() {
            "change" => {
                revisions.entry(revision).or_default().change = value.trim().parse::<u64>().ok();
            }
            "action" => {
                revisions.entry(revision).or_default().action = value.trim().to_string();
            }
            "time" => {
                revisions.entry(revision).or_default().time = value.trim().parse::<i64>().ok();
            }
            "user" => {
                revisions.entry(revision).or_default().user = Some(value.trim().to_string());
            }
            "client" => {
                revisions.entry(revision).or_default().client = Some(value.trim().to_string());
            }
            "associatedchange" => {
                revisions.entry(revision).or_default().associated_change =
                    value.trim().parse::<u64>().ok();
            }
            "desc" => {
                revisions.entry(revision).or_default().description = value.trim().to_string();
            }
            "how" | "stream" | "field" | "startfromchange" | "endfromchange" => {
                // Provenance sub-fields are always comma-indexed
                // (`how<N,M>`); a bare `stream` key is the record identity,
                // handled above, and never reaches this arm with a revision.
                let Some(sub_index) = sub else {
                    continue;
                };
                let entry = branches.entry((revision, sub_index)).or_default();
                match base.to_ascii_lowercase().as_str() {
                    "how" => entry.how = Some(value.trim().to_string()),
                    "stream" => entry.stream = Some(value.trim().to_string()),
                    "field" => entry.field = Some(value.trim().to_string()),
                    "startfromchange" => entry.start_from_change = Some(value.trim().to_string()),
                    _ => entry.end_from_change = Some(value.trim().to_string()),
                }
            }
            _ => {}
        }
    }

    let mapped = revisions
        .into_iter()
        .map(|(revision, parts)| StreamLogRevision {
            revision,
            change: parts.change,
            action: parts.action,
            time: parts.time,
            user: parts.user,
            client: parts.client,
            associated_change: parts.associated_change,
            description: parts.description,
            branches: branches
                .iter()
                .filter(|((branch_revision, _), _)| *branch_revision == revision)
                .map(|(_, branch)| branch.clone())
                .collect(),
        })
        .collect();

    Some(StreamLogEntry {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        stream,
        revisions: mapped,
    })
}

/// True when a per-server `p4` failure is a permission restriction (a
/// protected installation or a `super`/`admin`-only command denial) rather
/// than a connectivity, authentication, or configuration failure.
///
/// Permission denials are the only per-server failures [`list_clients`] may
/// skip (and only while other commit servers succeed); everything else must
/// surface to the caller instead of being masked as an empty result.
fn is_permission_error(err: &P4Error) -> bool {
    let message = err.to_string().to_lowercase();
    [
        "not authorized",
        "not permitted",
        "permission",
        "access denied",
        "privileges",
        "protected installation",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// Maps one `p4 -ztag groups` record onto a typed [`P4Group`], preserving
/// every field reported by real `p4 -ztag groups` output.
///
/// Some tags (`maxMemory`, `user`, ...) are only reported by certain server
/// versions/configurations, so those stay optional. Records without a `group`
/// name are skipped. [`P4Group::commit_server`] is stamped by the
/// multi-commit fan-out in [`P4Client::list_groups`](super::P4Client::list_groups).
pub fn group_from_record(record: &HashMap<String, String>) -> Option<P4Group> {
    let group = ztag_field(record, &["group", "Group"])?.to_string();
    Some(P4Group {
        commit_server: String::new(),
        commit_group: String::new(),
        server_id: String::new(),
        group,
        max_results: ztag_field(record, &["maxResults", "MaxResults"])
            .and_then(|value| value.parse::<i64>().ok()),
        max_scan_rows: ztag_field(record, &["maxScanRows", "MaxScanRows"])
            .and_then(|value| value.parse::<i64>().ok()),
        max_lock_time: ztag_field(record, &["maxLockTime", "MaxLockTime"])
            .and_then(|value| value.parse::<i64>().ok()),
        max_open_files: ztag_field(record, &["maxOpenFiles", "MaxOpenFiles"])
            .and_then(|value| value.parse::<i64>().ok()),
        timeout: ztag_field(record, &["timeout", "Timeout"])
            .and_then(|value| value.parse::<i64>().ok()),
        password_timeout: ztag_field(record, &["passwordTimeout", "PasswordTimeout"])
            .and_then(|value| value.parse::<i64>().ok()),
        is_sub_group: ztag_bool(ztag_field(record, &["isSubGroup", "IsSubGroup"])),
        is_owner: ztag_bool(ztag_field(record, &["isOwner", "IsOwner"])),
        is_user: ztag_bool(ztag_field(record, &["isUser", "IsUser"])),
        max_memory: ztag_field(record, &["maxMemory", "MaxMemory"])
            .and_then(|value| value.parse::<i64>().ok()),
        user: ztag_field(record, &["user", "User"]).map(str::to_string),
    })
}

/// True when `version` carries a real server version rather than the
/// `"unknown"` placeholder (or an empty value) reported before a
/// `p4 -ztag info` enrichment ran.
fn is_real_version(version: &str) -> bool {
    !version.is_empty() && version != "unknown"
}

#[async_trait]
impl P4Client for CliP4Client {
    fn provider_name(&self) -> &'static str {
        "cli"
    }

    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error> {
        let ports: Vec<Option<String>> = if self.p4_ports.is_empty() {
            vec![None]
        } else {
            self.p4_ports.iter().cloned().map(Some).collect()
        };

        // Parallelize-First: probe every configured port concurrently instead
        // of awaiting each port sequentially. Completion order is arbitrary,
        // so results are re-ordered by port index to keep merged output
        // deterministic.
        let mut probes = tokio::task::JoinSet::new();
        for (index, port) in ports.into_iter().enumerate() {
            let client = self.clone();
            probes.spawn(async move { (index, client.topology_for_port(port.as_deref()).await) });
        }
        let mut ordered: Vec<(usize, Result<Vec<ServerNode>, P4Error>)> =
            Vec::with_capacity(probes.len());
        while let Some(probed) = probes.join_next().await {
            ordered.push(probed.map_err(|err| {
                P4Error::CommandFailed(format!("p4 topology probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _)| *index);

        let mut servers = Vec::new();
        for (_, result) in ordered {
            servers.extend(result?);
        }

        // The composite `(commitGroup, serverId)` identity is already stamped
        // per port by `topology_for_port`; re-stamping here only fills gaps
        // (e.g. nodes whose group was never resolved) and preserves every
        // existing value. Several configured ports can report overlapping
        // `p4 -ztag servers` lists (each server knows the full topology), and
        // independent commit groups may reuse the same `ServerID` values.
        // Only nodes with the *same* composite identity are merged; identical
        // `serverId` values under different commit groups are both preserved.
        stamp_commit_groups(&mut servers);

        // Merge duplicate `(commitGroup, serverId)` entries instead of
        // dropping later occurrences: when overlapping server lists mean the
        // same server is reported from several ports, only the port that
        // actually connected to it enriched it with a real `serverVersion`,
        // so a real version must overwrite an unenriched `"unknown"` one
        // rather than being discarded as a duplicate.
        let mut merged: Vec<ServerNode> = Vec::with_capacity(servers.len());
        let mut merged_at: HashMap<(String, String), usize> = HashMap::new();
        for node in servers {
            let key = (node.commit_group.clone(), node.server_id.clone());
            match merged_at.get(&key) {
                Some(&index) => {
                    if is_real_version(&node.version) && !is_real_version(&merged[index].version) {
                        merged[index].version.clone_from(&node.version);
                    }
                }
                None => {
                    merged_at.insert(key, merged.len());
                    merged.push(node);
                }
            }
        }

        Ok(summarize_servers(self.provider_name(), merged))
    }

    async fn list_depots(&self, commit_servers: Option<&[String]>) -> Result<Vec<Depot>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let mut depots = Vec::new();
        let mut seen = HashSet::new();
        for target in Self::selected_targets(&targets, commit_servers) {
            let records = self.run_ztag(target.port.as_deref(), &["depots"]).await?;
            for record in &records {
                let mut depot = depot_from_record(record);
                depot.commit_server.clone_from(&target.id);
                depot.commit_group.clone_from(&target.commit_group);
                depot.server_id.clone_from(&target.id);
                // One server can report a depot name only once; other commit
                // servers legitimately report the same name.
                if seen.insert((target.id.clone(), depot.name.clone())) {
                    depots.push(depot);
                }
            }
        }
        Ok(depots)
    }

    async fn list_streams(
        &self,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Stream>, P4Error> {
        let filter = depot.map(normalize_depot_filter);
        let targets = self.commit_server_targets().await?;
        let mut streams = Vec::new();
        let mut seen = HashSet::new();
        for target in Self::selected_targets(&targets, commit_servers) {
            let records = self.run_ztag(target.port.as_deref(), &["streams"]).await?;
            for record in &records {
                let mut stream = stream_from_record(record);
                stream.commit_server.clone_from(&target.id);
                stream.commit_group.clone_from(&target.commit_group);
                stream.server_id.clone_from(&target.id);
                if let Some(filter) = &filter {
                    if stream.depot != *filter {
                        continue;
                    }
                }
                if seen.insert((target.id.clone(), stream.stream.clone())) {
                    streams.push(stream);
                }
            }
        }
        Ok(streams)
    }

    async fn list_changes(
        &self,
        limit: usize,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Changelist>, P4Error> {
        if limit == 0 {
            return Err(P4Error::InvalidInput(
                "changelist limit must be at least 1".to_string(),
            ));
        }
        let limit_arg = limit.to_string();
        let mut args: Vec<String> = vec![
            "changes".to_string(),
            "-l".to_string(),
            "-m".to_string(),
            limit_arg,
        ];
        if let Some(raw_depot) = depot {
            // Reject metacharacters/specifiers before they reach the file spec
            // and skip the path argument entirely for empty filters so p4 is
            // never invoked with an invalid `///...` spec.
            let depot = validate_depot_name(raw_depot)?;
            if !depot.is_empty() {
                args.push(format!("//{depot}/..."));
            }
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();

        // Validate and build the spec before touching the network, then fan the
        // same query out to every selected commit server. When a depot file
        // spec is requested, only servers that actually host the depot are
        // queried: `p4 changes //<depot>/...` errors out on a commit server
        // without that depot, which would otherwise fail the whole request.
        let depot_filter = depot.map(normalize_depot_filter).unwrap_or_default();
        let targets = self.commit_server_targets().await?;
        let mut changes = Vec::new();
        let mut seen = HashSet::new();
        for target in Self::selected_targets(&targets, commit_servers) {
            if !depot_filter.is_empty() && !self.hosts_depot(target, &depot_filter).await? {
                continue;
            }
            let records = self.run_ztag(target.port.as_deref(), &arg_refs).await?;
            for record in &records {
                let Some(mut change) = changelist_from_record(record) else {
                    continue;
                };
                change.commit_server.clone_from(&target.id);
                change.commit_group.clone_from(&target.commit_group);
                change.server_id.clone_from(&target.id);
                if seen.insert((target.id.clone(), change.change)) {
                    changes.push(change);
                }
            }
        }

        // Commit server change numbers are independent, so the merged list is
        // re-sorted newest-first across servers before the limit is applied.
        sort_changelists_newest_first(&mut changes);
        changes.truncate(limit);
        Ok(changes)
    }

    async fn list_sizes(
        &self,
        path: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<PathSize>, P4Error> {
        let spec = validate_sizes_path(path.unwrap_or("//..."))?;
        let targets = self.commit_server_targets().await?;
        let selected: Vec<CommitServerTarget> = Self::selected_targets(&targets, commit_servers)
            .into_iter()
            .cloned()
            .collect();

        // Parallelize-First: run read-only `p4 -ztag sizes -s <spec>` across
        // every selected commit server concurrently. A failure on one commit
        // server (e.g. insufficient permissions or missing path) is captured
        // on that server's entry instead of failing the other servers.
        let mut tasks = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            let spec = spec.clone();
            tasks.spawn(async move {
                let result = client
                    .run_ztag(target.port.as_deref(), &["sizes", "-s", spec.as_str()])
                    .await;
                (index, target, spec, result)
            });
        }

        let mut ordered: Vec<(usize, Vec<PathSize>)> = Vec::with_capacity(tasks.len());
        while let Some(joined) = tasks.join_next().await {
            let (index, target, spec, result) = joined
                .map_err(|err| P4Error::CommandFailed(format!("p4 sizes task failed: {err}")))?;
            let entries = match result {
                Ok(records) => records
                    .iter()
                    .map(|record| {
                        let mut entry = path_size_from_record(record, &spec);
                        entry.commit_server.clone_from(&target.id);
                        entry.commit_group.clone_from(&target.commit_group);
                        entry.server_id.clone_from(&target.id);
                        entry
                    })
                    .collect(),
                Err(err) => {
                    tracing::warn!(
                        commit_server = %target.id,
                        path = %spec,
                        %err,
                        "p4 -ztag sizes -s failed for commit server; returning per-server error"
                    );
                    vec![PathSize {
                        commit_server: target.id.clone(),
                        commit_group: target.commit_group.clone(),
                        server_id: target.id,
                        path: spec,
                        file_count: 0,
                        file_size: 0,
                        block_count: None,
                        error: Some(err.to_string()),
                    }]
                }
            };
            ordered.push((index, entries));
        }

        ordered.sort_by_key(|(index, _)| *index);
        Ok(ordered
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .collect())
    }

    async fn list_triggers(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Trigger>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected = Self::selected_targets(&targets, commit_servers);

        // Parallelize-First: query every selected commit server concurrently
        // instead of awaiting each server sequentially. Completion order is
        // arbitrary, so results are re-assembled in selection order to keep
        // the merged trigger list deterministic.
        let mut probes = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            // Own the target so each spawned probe is independent.
            let target = target.clone();
            probes.spawn(async move {
                // Strictly read-only: `triggers -o` never mutates or prompts.
                // `triggers` can require super/admin privileges on some commit
                // servers, so a per-server failure is returned for the caller
                // to skip gracefully instead of failing the whole request.
                let result = client
                    .run_ztag(target.port.as_deref(), &["triggers", "-o"])
                    .await;
                (index, target, result)
            });
        }

        let mut ordered: Vec<(
            usize,
            CommitServerTarget,
            Result<Vec<HashMap<String, String>>, P4Error>,
        )> = Vec::with_capacity(probes.len());
        while let Some(probed) = probes.join_next().await {
            ordered.push(probed.map_err(|err| {
                P4Error::CommandFailed(format!("p4 triggers probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _, _)| *index);

        let mut triggers = Vec::new();
        let mut succeeded = 0usize;
        // Failures are kept per-server so the total-failure guard below can
        // tell a graceful permission skip from a transport/execution error.
        let mut failures: Vec<(String, P4Error)> = Vec::new();
        for (_, target, result) in ordered {
            match result {
                Ok(records) => {
                    succeeded += 1;
                    for record in &records {
                        // Every `TriggersN` entry is preserved in table order:
                        // a trigger name may legitimately repeat on
                        // consecutive lines (e.g. one mapping per depot path),
                        // so entries are never deduplicated.
                        for mut trigger in triggers_from_record(record) {
                            trigger.commit_server.clone_from(&target.id);
                            trigger.commit_group.clone_from(&target.commit_group);
                            trigger.server_id.clone_from(&target.id);
                            triggers.push(trigger);
                        }
                    }
                }
                Err(err) => failures.push((target.id, err)),
            }
        }

        // Permission-denied commit servers are skipped gracefully so the
        // remaining servers still report their triggers (requirement:
        // `triggers` is super/admin-only on some deployments). But when
        // *every* selected server fails and at least one failure is a
        // transport/execution error rather than a privilege refusal, the
        // failure must surface instead of being swallowed as an empty list
        // (which the cache would persist and the UI would render as
        // "No triggers found." instead of its error banner).
        let mut transport_failures: Vec<String> = Vec::new();
        for (server, err) in &failures {
            if is_permission_denied(err) {
                tracing::warn!(
                    commit_server = %server,
                    %err,
                    "p4 -ztag triggers -o was refused on this commit server (insufficient privileges); skipping it so the remaining commit servers still report their triggers"
                );
            } else {
                transport_failures.push(format!("{server}: {err}"));
                tracing::warn!(
                    commit_server = %server,
                    %err,
                    "p4 -ztag triggers -o failed on this commit server"
                );
            }
        }

        if succeeded == 0 && !transport_failures.is_empty() {
            return Err(P4Error::CommandFailed(format!(
                "p4 -ztag triggers -o failed on every selected commit server: {}",
                transport_failures.join("; ")
            )));
        }

        Ok(triggers)
    }

    async fn get_protect(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ProtectTable>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected: Vec<CommitServerTarget> = Self::selected_targets(&targets, commit_servers)
            .into_iter()
            .cloned()
            .collect();

        // Fan out read-only `p4 -ztag protect -o` queries concurrently across
        // all selected commit servers (Parallelize-First).
        let mut join_set = tokio::task::JoinSet::new();
        for target in selected {
            let client = self.clone();
            join_set.spawn(async move {
                // Strictly read-only: never pass mutating flags such as `-i`.
                let result = client
                    .run_ztag(target.port.as_deref(), &["protect", "-o"])
                    .await;
                let mut table = match result {
                    Ok(records) => records
                        .first()
                        .map(protect_table_from_record)
                        .unwrap_or_else(|| ProtectTable {
                            commit_server: String::new(),
                            commit_group: String::new(),
                            server_id: String::new(),
                            update: None,
                            description: None,
                            sub_protections: None,
                            protections: Vec::new(),
                            error: None,
                        }),
                    Err(err) => {
                        // Gracefully degrade per server (e.g. insufficient
                        // `super`/`admin` permissions) without breaking other
                        // commit servers.
                        tracing::warn!(
                            commit_server = %target.id,
                            %err,
                            "p4 -ztag protect -o failed; returning per-server error"
                        );
                        ProtectTable {
                            commit_server: String::new(),
                            commit_group: String::new(),
                            server_id: String::new(),
                            update: None,
                            description: None,
                            sub_protections: None,
                            protections: Vec::new(),
                            error: Some(err.to_string()),
                        }
                    }
                };
                table.commit_server.clone_from(&target.id);
                table.commit_group.clone_from(&target.commit_group);
                table.server_id.clone_from(&target.id);
                table
            });
        }

        let mut tables = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok(table) => tables.push(table),
                Err(err) => return Err(P4Error::CommandFailed(err.to_string())),
            }
        }
        tables.sort_by(|a, b| a.commit_server.cmp(&b.commit_server));
        Ok(tables)
    }

    async fn list_licenses(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<License>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected = Self::selected_targets(&targets, commit_servers);

        // Parallelize-First: query every selected commit server concurrently
        // instead of awaiting each port sequentially. Completion order is
        // arbitrary, so results are re-ordered by target index to keep merged
        // output deterministic (one merged spec+usage entry per server).
        let mut probes = tokio::task::JoinSet::new();
        // Targets are moved into the probes by value so the fan-out never
        // borrows the resolved target list across await points.
        for (index, target) in selected.into_iter().cloned().enumerate() {
            let client = self.clone();
            probes.spawn(async move {
                let port = target.port.clone();
                let mut license = client.licenses_for_port(port.as_deref()).await;
                if let Some(license) = &mut license {
                    license.commit_server.clone_from(&target.id);
                    license.commit_group.clone_from(&target.commit_group);
                    license.server_id.clone_from(&target.id);
                }
                (index, license)
            });
        }
        let mut ordered: Vec<(usize, Option<License>)> = Vec::with_capacity(probes.len());
        while let Some(probed) = probes.join_next().await {
            ordered.push(probed.map_err(|err| {
                P4Error::CommandFailed(format!("p4 license probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _)| *index);

        // A commit server contributes its merged entry only when at least one
        // of the two probes reported license fields; servers where both
        // probes failed (or that are unlicensed and gated) are skipped.
        let licenses = ordered
            .into_iter()
            .filter_map(|(_, license)| license)
            .collect();
        Ok(licenses)
    }

    async fn list_monitor(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<MonitorProcess>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected = Self::selected_targets(&targets, commit_servers);

        // Parallelize-First: fan the read-only monitor query out to every
        // selected commit server concurrently instead of awaiting each server
        // sequentially. Completion order is arbitrary, so results are
        // re-ordered by target index to keep merged output deterministic.
        let mut probes = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            let port = target.port.clone();
            let id = target.id.clone();
            let commit_group = target.commit_group.clone();
            probes.spawn(async move {
                // Strictly read-only: `p4 monitor show` never invokes the
                // interactive/mutating `p4 monitor -c`/`-k`/`-r` forms.
                let result = client
                    .run_ztag(port.as_deref(), &["monitor", "show", "-a", "-l"])
                    .await;
                (index, id, commit_group, result)
            });
        }
        let mut ordered: Vec<(
            usize,
            String,
            String,
            Result<Vec<HashMap<String, String>>, P4Error>,
        )> = Vec::with_capacity(probes.len());
        while let Some(probed) = probes.join_next().await {
            ordered.push(probed.map_err(|err| {
                P4Error::CommandFailed(format!("p4 monitor probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _, _, _)| *index);

        // `p4 monitor show` may be restricted on some servers (e.g. missing
        // `super`/`admin` rights): a refused or failed commit server is logged
        // and skipped so it never breaks the other servers' results. Only when
        // every commit server failed does the first failure propagate — a
        // healthy server reporting zero processes is a valid `200 []`.
        let mut monitors = Vec::new();
        let mut first_error: Option<P4Error> = None;
        let mut succeeded = 0;
        let mut failed = 0;
        for (_, id, commit_group, result) in ordered {
            match result {
                Ok(records) => {
                    succeeded += 1;
                    for record in &records {
                        let Some(mut process) = monitor_from_record(record) else {
                            continue;
                        };
                        process.commit_server.clone_from(&id);
                        process.commit_group.clone_from(&commit_group);
                        process.server_id.clone_from(&id);
                        monitors.push(process);
                    }
                }
                Err(err) => {
                    failed += 1;
                    tracing::warn!(
                        commit_server = %id,
                        %err,
                        "p4 -ztag monitor show failed; skipping commit server"
                    );
                    first_error.get_or_insert(err);
                }
            }
        }
        if succeeded == 0 && failed > 0 {
            if let Some(err) = first_error {
                return Err(err);
            }
        }

        // PIDs are independent per commit server, so the merged list is
        // re-sorted newest-first across servers.
        sort_monitors_newest_first(&mut monitors);
        Ok(monitors)
    }

    /// Runs `p4 -ztag upgrades` concurrently across every configured commit
    /// server (Parallelize-First) and merges the results in each server's
    /// reported upgrade order, tagging every step with the `ServerID` and
    /// commit group of the connection it came from.
    ///
    /// `p4 upgrades` requires `super` access: a commit server that refuses
    /// the command (or fails for any other reason) is logged and skipped so
    /// it never breaks the other servers' results. Only when **every**
    /// configured commit server failed does the first failure propagate — a
    /// healthy server reporting zero steps is a valid empty result. Strictly
    /// read-only: the query never invokes interactive or mutating flags.
    async fn list_upgrades(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<UpgradeStep>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected = Self::selected_targets(&targets, commit_servers);

        // Parallelize-First: fan the read-only upgrades query out to every
        // selected commit server concurrently instead of awaiting each server
        // sequentially. Completion order is arbitrary, so results are
        // re-ordered by target index to keep merged output deterministic.
        let mut probes = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            let port = target.port.clone();
            let id = target.id.clone();
            let commit_group = target.commit_group.clone();
            probes.spawn(async move {
                // Strictly read-only: `p4 upgrades` only reports upgrade
                // step status; it never triggers or mutates an upgrade.
                let result = client.run_ztag(port.as_deref(), &["upgrades"]).await;
                (index, id, commit_group, result)
            });
        }
        let mut ordered: Vec<(
            usize,
            String,
            String,
            Result<Vec<HashMap<String, String>>, P4Error>,
        )> = Vec::with_capacity(probes.len());
        while let Some(probed) = probes.join_next().await {
            ordered.push(probed.map_err(|err| {
                P4Error::CommandFailed(format!("p4 upgrades probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _, _, _)| *index);

        let mut upgrades = Vec::new();
        let mut first_error: Option<P4Error> = None;
        let mut succeeded = 0;
        let mut failed = 0;
        for (_, id, commit_group, result) in ordered {
            match result {
                Ok(records) => {
                    succeeded += 1;
                    for record in &records {
                        let Some(mut step) = upgrade_from_record(record) else {
                            continue;
                        };
                        step.commit_server.clone_from(&id);
                        step.commit_group.clone_from(&commit_group);
                        step.server_id.clone_from(&id);
                        upgrades.push(step);
                    }
                }
                Err(err) => {
                    failed += 1;
                    tracing::warn!(
                        commit_server = %id,
                        %err,
                        "p4 -ztag upgrades failed; skipping commit server"
                    );
                    first_error.get_or_insert(err);
                }
            }
        }
        if succeeded == 0 && failed > 0 {
            if let Some(err) = first_error {
                return Err(err);
            }
        }

        // Upgrade step order is meaningful (each server reports its steps in
        // upgrade order), so the merged list keeps the per-server order with
        // commit servers concatenated in configured order — unlike monitor
        // PIDs, upgrade steps are never re-sorted across servers.
        Ok(upgrades)
    }

    /// Runs `p4 -ztag users` concurrently across every configured commit
    /// server (Parallelize-First) and merges the results, tagging each user
    /// with the `ServerID` of the connection it came from.
    ///
    /// A server that connects successfully but denies `p4 users` (protected
    /// installations, non-admin connections) is logged and skipped rather
    /// than failing the whole request, so one server's permission gap never
    /// hides the other servers' users. `info` probe failures still propagate
    /// (see [`CliP4Client::commit_server_targets`]) so `?commitServer=`
    /// filters never silently degrade into empty results.
    async fn list_users(&self, commit_servers: Option<&[String]>) -> Result<Vec<P4User>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected: Vec<CommitServerTarget> = Self::selected_targets(&targets, commit_servers)
            .into_iter()
            .cloned()
            .collect();

        // Parallelize-First: query every selected commit server concurrently
        // instead of awaiting each sequentially. Completion order is
        // arbitrary, so results are re-ordered by configured port index to
        // keep merged output deterministic.
        let selected_count = selected.len();
        let mut queries = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            queries.spawn(async move {
                let outcome = client.run_ztag(target.port.as_deref(), &["users"]).await;
                (index, target, outcome)
            });
        }

        let mut ordered = Vec::with_capacity(selected_count);
        while let Some(joined) = queries.join_next().await {
            ordered.push(
                joined.map_err(|err| {
                    P4Error::CommandFailed(format!("p4 users probe failed: {err}"))
                })?,
            );
        }
        ordered.sort_by_key(|(index, _, _)| *index);

        let mut users = Vec::new();
        let mut seen = HashSet::new();
        for (_, target, outcome) in ordered {
            let records = match outcome {
                Ok(records) => records,
                Err(err) => {
                    // Insufficient permissions (or any per-server failure)
                    // must not break the other commit servers: log and skip.
                    tracing::warn!(
                        commit_server = target.id,
                        %err,
                        "p4 -ztag users failed; skipping this commit server"
                    );
                    continue;
                }
            };
            for record in &records {
                let Some(mut user) = user_from_record(record) else {
                    continue;
                };
                user.commit_server.clone_from(&target.id);
                user.commit_group.clone_from(&target.commit_group);
                user.server_id.clone_from(&target.id);
                if seen.insert((target.id.clone(), user.user.clone())) {
                    users.push(user);
                }
            }
        }
        Ok(users)
    }

    /// Runs `p4 -ztag clients` concurrently across every configured commit
    /// server (Parallelize-First) and merges the results, tagging each client
    /// workspace with the `ServerID` of the connection it came from.
    ///
    /// Strictly read-only: the invocation is plain `p4 -ztag clients` with no
    /// interactive or mutating flags. A server that denies `p4 clients` with a
    /// permission error (protected installations, `super`/`admin`-only
    /// restrictions) is logged and skipped **only while other commit servers
    /// succeed**, so one server's permission gap never hides the other commit
    /// servers' workspaces. Any non-permission failure (unreachable `p4d`,
    /// missing `p4` binary, authentication failure) propagates to the caller
    /// instead of being silently cached as an empty workspace list, and an
    /// all-denied fan-out also fails rather than reporting a false empty
    /// result.
    async fn list_clients(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ClientWorkspace>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected: Vec<CommitServerTarget> = Self::selected_targets(&targets, commit_servers)
            .into_iter()
            .cloned()
            .collect();

        // Parallelize-First: query every selected commit server concurrently
        // instead of awaiting each sequentially. Completion order is
        // arbitrary, so results are re-ordered by configured port index to
        // keep merged output deterministic.
        let selected_count = selected.len();
        let mut queries = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            queries.spawn(async move {
                let outcome = client.run_ztag(target.port.as_deref(), &["clients"]).await;
                (index, target, outcome)
            });
        }

        let mut ordered = Vec::with_capacity(selected_count);
        while let Some(joined) = queries.join_next().await {
            ordered.push(joined.map_err(|err| {
                P4Error::CommandFailed(format!("p4 clients probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _, _)| *index);

        let mut clients = Vec::new();
        let mut seen = HashSet::new();
        let mut succeeded = 0usize;
        let mut denied = 0usize;
        for (_, target, outcome) in ordered {
            let records = match outcome {
                Ok(records) => {
                    succeeded += 1;
                    records
                }
                Err(err) if is_permission_error(&err) => {
                    // A permission denial only justifies skipping while other
                    // commit servers succeed; the all-denied case fails below.
                    denied += 1;
                    tracing::warn!(
                        commit_server = target.id,
                        %err,
                        "p4 -ztag clients denied (insufficient permissions); \
                         skipping this commit server"
                    );
                    continue;
                }
                // Non-permission failures (unreachable server, missing
                // binary, auth failure) must surface instead of being masked
                // as an empty, cached workspace list.
                Err(err) => {
                    return Err(P4Error::CommandFailed(format!(
                        "p4 -ztag clients failed on commit server {}: {err}",
                        target.id
                    )));
                }
            };
            for record in &records {
                let Some(mut workspace) = client_workspace_from_record(record) else {
                    continue;
                };
                workspace.commit_server.clone_from(&target.id);
                workspace.commit_group.clone_from(&target.commit_group);
                workspace.server_id.clone_from(&target.id);
                // One server can report a client workspace name only once;
                // other commit servers legitimately report the same name.
                if seen.insert((target.id.clone(), workspace.client.clone())) {
                    clients.push(workspace);
                }
            }
        }
        if succeeded == 0 && denied > 0 {
            // Every selected commit server denied the command: reporting an
            // empty list would mask a fleet-wide permission misconfiguration.
            return Err(P4Error::CommandFailed(
                "p4 -ztag clients was denied by every selected commit server".to_string(),
            ));
        }
        Ok(clients)
    }

    /// Runs `p4 -ztag streamlog` across every selected commit server and
    /// merges the per-stream spec histories, tagging each entry with the
    /// `ServerID` of the connection it came from.
    ///
    /// Strictly read-only: never invokes interactive or mutating flags. An
    /// empty or whitespace-only `stream` filter means "every stream": the
    /// streams of each selected server are enumerated with `p4 -ztag streams`
    /// and every stream's history is queried. Streams a server does not host
    /// are skipped, so a stream that exists on only some commit servers never
    /// fails the whole request.
    ///
    /// A server that denies the query (protected installation, insufficient
    /// permissions) is logged and skipped while other commit servers succeed;
    /// genuine failures (unreachable server, auth error) propagate instead of
    /// being masked as an empty history list.
    async fn list_stream_logs(
        &self,
        stream: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<StreamLogEntry>, P4Error> {
        let stream_filter = validate_stream_name(stream.unwrap_or(""))?;
        let targets = self.commit_server_targets().await?;
        let selected: Vec<CommitServerTarget> = Self::selected_targets(&targets, commit_servers)
            .into_iter()
            .cloned()
            .collect();

        // Parallelize-First: query every selected commit server concurrently
        // instead of awaiting each sequentially. Completion order is
        // arbitrary, so results are re-ordered by configured port index to
        // keep merged output deterministic.
        let selected_count = selected.len();
        let mut queries = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            let stream_filter = stream_filter.clone();
            queries.spawn(async move {
                let outcome = client
                    .stream_logs_for_target(&target, stream_filter.as_deref())
                    .await;
                (index, target, outcome)
            });
        }

        let mut ordered = Vec::with_capacity(selected_count);
        while let Some(joined) = queries.join_next().await {
            ordered.push(joined.map_err(|err| {
                P4Error::CommandFailed(format!("p4 streamlog probe failed: {err}"))
            })?);
        }
        ordered.sort_by_key(|(index, _, _)| *index);

        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut succeeded = 0usize;
        let mut denied = 0usize;
        for (_, target, outcome) in ordered {
            let target_entries = match outcome {
                Ok(entries) => {
                    succeeded += 1;
                    entries
                }
                Err(err) if is_permission_error(&err) => {
                    // A permission denial only justifies skipping while other
                    // commit servers succeed; the all-denied case fails below.
                    denied += 1;
                    tracing::warn!(
                        commit_server = target.id,
                        %err,
                        "p4 -ztag streamlog denied (insufficient permissions); \
                         skipping this commit server"
                    );
                    continue;
                }
                // Non-permission failures (unreachable server, missing
                // binary, auth failure) must surface instead of being masked
                // as an empty, cached history list.
                Err(err) => {
                    return Err(P4Error::CommandFailed(format!(
                        "p4 -ztag streamlog failed on commit server {}: {err}",
                        target.id
                    )));
                }
            };
            for mut entry in target_entries {
                entry.commit_server.clone_from(&target.id);
                entry.commit_group.clone_from(&target.commit_group);
                entry.server_id.clone_from(&target.id);
                // One server reports a stream spec history only once; other
                // commit servers legitimately report the same stream path.
                if seen.insert((target.id.clone(), entry.stream.clone())) {
                    entries.push(entry);
                }
            }
        }
        if succeeded == 0 && denied > 0 {
            // Every selected commit server denied the command: reporting an
            // empty list would mask a fleet-wide permission misconfiguration.
            return Err(P4Error::CommandFailed(
                "p4 -ztag streamlog was denied by every selected commit server".to_string(),
            ));
        }
        Ok(entries)
    }

    /// Runs `p4 -ztag groups` concurrently across every configured commit
    /// server (Parallelize-First) and merges the results, tagging each group
    /// with the `ServerID` of the connection it came from.
    ///
    /// A server that connects successfully but denies `p4 groups` (protected
    /// installations, non-super/admin connections) is logged and skipped
    /// rather than failing the whole request, so one server's permission gap
    /// never hides the other servers' groups. `info` probe failures still
    /// propagate (see [`CliP4Client::commit_server_targets`]) so
    /// `?commitServer=` filters never silently degrade into empty results.
    async fn list_groups(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<P4Group>, P4Error> {
        let targets = self.commit_server_targets().await?;
        let selected: Vec<CommitServerTarget> = Self::selected_targets(&targets, commit_servers)
            .into_iter()
            .cloned()
            .collect();

        // Parallelize-First: query every selected commit server concurrently
        // instead of awaiting each sequentially. Completion order is
        // arbitrary, so results are re-ordered by configured port index to
        // keep merged output deterministic.
        let selected_count = selected.len();
        let mut queries = tokio::task::JoinSet::new();
        for (index, target) in selected.into_iter().enumerate() {
            let client = self.clone();
            queries.spawn(async move {
                let outcome = client.run_ztag(target.port.as_deref(), &["groups"]).await;
                (index, target, outcome)
            });
        }

        let mut ordered = Vec::with_capacity(selected_count);
        while let Some(joined) = queries.join_next().await {
            ordered.push(
                joined.map_err(|err| {
                    P4Error::CommandFailed(format!("p4 groups probe failed: {err}"))
                })?,
            );
        }
        ordered.sort_by_key(|(index, _, _)| *index);

        let mut groups = Vec::new();
        let mut seen = HashSet::new();
        for (_, target, outcome) in ordered {
            let records = match outcome {
                Ok(records) => records,
                Err(err) => {
                    // Insufficient permissions (or any per-server failure)
                    // must not break the other commit servers: log and skip.
                    tracing::warn!(
                        commit_server = target.id,
                        %err,
                        "p4 -ztag groups failed; skipping this commit server"
                    );
                    continue;
                }
            };
            for record in &records {
                let Some(mut group) = group_from_record(record) else {
                    continue;
                };
                group.commit_server.clone_from(&target.id);
                group.commit_group.clone_from(&target.commit_group);
                group.server_id.clone_from(&target.id);
                // One server can report a group name only once; other commit
                // servers legitimately report the same name.
                if seen.insert((target.id.clone(), group.group.clone())) {
                    groups.push(group);
                }
            }
        }
        Ok(groups)
    }

    async fn set_commit_group(
        &self,
        server_id: &str,
        current_commit_group: Option<&str>,
        new_commit_group: &str,
    ) -> Result<SetCommitGroupResult, P4Error> {
        let new_label = validate_commit_group_label(new_commit_group)?;
        let targets = self.commit_server_targets().await?;
        let target = resolve_commit_group_target(&targets, server_id, current_commit_group)?;

        let existing = self
            .read_commit_group_property(target.port.as_deref())
            .await;
        let existing_sequence = existing.as_ref().and_then(|(_, seq)| seq.as_deref());
        let previous = existing
            .as_ref()
            .map(|(value, _)| value.clone())
            .unwrap_or_else(|| target.commit_group.clone());

        self.write_commit_group_property(target.port.as_deref(), &new_label, existing_sequence)
            .await?;

        Ok(SetCommitGroupResult {
            server_id: target.id.clone(),
            previous_commit_group: previous,
            commit_group: new_label,
            property: COMMIT_GROUP_PROPERTY.to_string(),
        })
    }
}

/// Resolves the commit server a `p4hub.commitGroup` relabel targets.
///
/// When `current_commit_group` is provided, a target must match **both** the
/// `server_id` needle and the current commit-group label first: multiple
/// commit servers may share the same `ServerID` across ports (a case
/// explicitly supported by [`CliP4Client::topology_for_port`]), so matching
/// `server_id` alone could silently persist `p4hub.commitGroup` on the wrong
/// Perforce server. Targets are then matched by `server_id` identifiers,
/// falling back to the current commit-group label. If the lookup remains
/// ambiguous across multiple commit servers it is rejected with
/// [`P4Error::InvalidInput`] instead of silently picking the first match.
fn resolve_commit_group_target<'a>(
    targets: &'a [CommitServerTarget],
    server_id: &str,
    current_commit_group: Option<&str>,
) -> Result<&'a CommitServerTarget, P4Error> {
    let needle = server_id.trim();
    let current = current_commit_group
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let matches_server_id = |target: &'a CommitServerTarget| {
        target.id.eq_ignore_ascii_case(needle)
            || target.commit_group.eq_ignore_ascii_case(needle)
            || target
                .server_name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(needle))
    };
    let matches_current = |target: &'a CommitServerTarget, current: &str| {
        target.id.eq_ignore_ascii_case(current) || target.commit_group.eq_ignore_ascii_case(current)
    };

    let mut candidates: Vec<&'a CommitServerTarget> = Vec::new();
    match current {
        Some(current) => {
            // Disambiguate with both identifiers before consulting either alone.
            candidates.extend(
                targets
                    .iter()
                    .filter(|target| matches_server_id(target) && matches_current(target, current)),
            );
            if candidates.is_empty() {
                candidates.extend(targets.iter().filter(|target| matches_server_id(target)));
            }
            if candidates.is_empty() {
                candidates.extend(
                    targets
                        .iter()
                        .filter(|target| matches_current(target, current)),
                );
            }
        }
        None => candidates.extend(targets.iter().filter(|target| matches_server_id(target))),
    }

    match candidates.len() {
        1 => Ok(candidates[0]),
        0 => Err(P4Error::InvalidInput(format!(
            "unknown commit server {server_id:?}"
        ))),
        _ => Err(P4Error::InvalidInput(format!(
            "ambiguous commit server {server_id:?}: {} commit servers match{}; pass a distinguishing currentCommitGroup",
            candidates.len(),
            current.map(|label| format!(" within commit group {label:?}")).unwrap_or_default(),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        changelist_from_record, client_workspace_from_record, commit_group_from_property_records,
        depot_from_record, group_from_record, is_permission_error, is_property_permission_error,
        license_from_record, merge_licenses, monitor_from_record, node_from_info,
        parse_protect_entry, parse_ztag, path_size_from_record, protect_table_from_record,
        resolve_commit_group_target, server_node_from_record, server_role_from_service_token,
        server_role_from_services, server_role_from_type, split_streamlog_key, stream_from_record,
        stream_log_from_record, trigger_from_entry, triggers_from_record, upgrade_from_record,
        user_from_record, CommitServerTarget, HealthStatus, ServerRole,
    };
    use crate::p4::{
        group_by_commit_server, summarize_servers, validate_commit_group_label, P4Error,
    };
    use std::collections::HashMap;

    #[test]
    fn parses_commit_group_property_records_and_prefers_global() {
        let sample = "\
... name p4hub.commitGroup
... sequence 1
... value team-override
... scope user
... scopeName alice

... name p4hub.commitGroup
... sequence 2
... value studio-us-west
... time 1740000000
... modified 1740000000
... modifiedBy p4admin
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);
        assert_eq!(
            commit_group_from_property_records(&records),
            Some(("studio-us-west".into(), Some("2".into())))
        );

        let empty = parse_ztag("... name p4hub.commitGroup\n... sequence 1\n");
        assert_eq!(commit_group_from_property_records(&empty), None);
        assert_eq!(commit_group_from_property_records(&[]), None);
    }

    #[test]
    fn drops_scoped_sequence_so_writes_only_use_global_sequences() {
        // A user/group-scoped record must supply the value but never its
        // sequence: `p4 property -a ... -s <seq>` updates the global sequence,
        // so a scoped sequence must not leak into the write path.
        let scoped_only = parse_ztag(
            "\
... name p4hub.commitGroup
... sequence 7
... value team-override
... scope user
... scopeName alice
",
        );
        assert_eq!(
            commit_group_from_property_records(&scoped_only),
            Some(("team-override".into(), None))
        );

        // When a global record exists alongside scoped records, the global
        // record's own sequence is returned.
        let mixed = parse_ztag(
            "\
... name p4hub.commitGroup
... sequence 3
... value team-override
... scope group
... scopeName artists

... name p4hub.commitGroup
... sequence 9
... value studio-us-west
",
        );
        assert_eq!(
            commit_group_from_property_records(&mixed),
            Some(("studio-us-west".into(), Some("9".into())))
        );
    }

    #[test]
    fn resolves_commit_group_target_across_duplicate_server_ids() {
        // Two commit servers share the same ServerID on different ports —
        // a case explicitly supported by `topology_for_port`. Relabeling
        // must target the server whose commit group matches
        // `currentCommitGroup`, never the first match by ServerID.
        let targets = vec![
            CommitServerTarget {
                port: Some("ssl:commit-a.internal:1666".into()),
                id: "commit-shared".into(),
                commit_group: "group-us-west".into(),
                server_name: Some("p4-commit-01".into()),
            },
            CommitServerTarget {
                port: Some("ssl:commit-b.internal:1666".into()),
                id: "commit-shared".into(),
                commit_group: "group-eu-central".into(),
                server_name: Some("p4-commit-02".into()),
            },
        ];

        // Both identifiers supplied: the pair disambiguates the second server.
        let resolved =
            resolve_commit_group_target(&targets, "commit-shared", Some("group-eu-central"))
                .expect("unambiguous target");
        assert_eq!(resolved.port.as_deref(), Some("ssl:commit-b.internal:1666"));

        let resolved =
            resolve_commit_group_target(&targets, "commit-shared", Some("group-us-west"))
                .expect("unambiguous target");
        assert_eq!(resolved.port.as_deref(), Some("ssl:commit-a.internal:1666"));

        // Current group matches nothing: falls back to the ServerID match,
        // which remains ambiguous across two servers and must be rejected.
        let err = resolve_commit_group_target(&targets, "commit-shared", Some("group-nowhere"))
            .expect_err("ambiguous lookup must be rejected");
        assert!(
            matches!(err, P4Error::InvalidInput(ref message) if message.contains("ambiguous")),
            "expected InvalidInput, got {err:?}"
        );

        // Without a current group the ServerID match is likewise ambiguous.
        let err = resolve_commit_group_target(&targets, "commit-shared", None)
            .expect_err("ambiguous lookup must be rejected");
        assert!(matches!(err, P4Error::InvalidInput(_)));

        // A server name resolves exactly one target.
        let resolved =
            resolve_commit_group_target(&targets, "p4-commit-02", None).expect("unique target");
        assert_eq!(resolved.commit_group, "group-eu-central");

        // Unknown identifiers are reported, not guessed.
        let err = resolve_commit_group_target(&targets, "commit-missing", None)
            .expect_err("unknown server must be rejected");
        assert!(matches!(err, P4Error::InvalidInput(_)));
    }

    #[test]
    fn detects_property_permission_errors() {
        assert!(is_property_permission_error(
            "You don't have permission for this operation."
        ));
        assert!(is_property_permission_error(
            "p4 property requires admin access"
        ));
        assert!(is_property_permission_error("Access denied."));
        assert!(!is_property_permission_error(
            "Connect to server failed; check $P4PORT."
        ));
    }

    #[test]
    fn validates_commit_group_labels() {
        assert_eq!(
            validate_commit_group_label("  studio-us-west_01.prod  ").unwrap(),
            "studio-us-west_01.prod"
        );
        for bad in [
            "",
            "   ",
            "-leading-dash",
            "has space",
            "bad/slash",
            "bad..dots",
            "bad@rev",
        ] {
            assert!(
                matches!(
                    validate_commit_group_label(bad),
                    Err(P4Error::InvalidInput(_))
                ),
                "expected {bad:?} to be rejected"
            );
        }
        let too_long = "a".repeat(65);
        assert!(matches!(
            validate_commit_group_label(&too_long),
            Err(P4Error::InvalidInput(_))
        ));
    }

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
... Time 1700000000

... Depot spec
... Type spec
... Map //spec/...
... SpecMap //spec/forms/...
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);

        let game = depot_from_record(&records[0]);
        assert_eq!(game.name, "//game");
        assert_eq!(game.time, Some(1_700_000_000));
        assert_eq!(game.depot_type, "stream");
        assert_eq!(game.extra, None);
        assert_eq!(game.map, "//game/...");
        assert_eq!(game.description, "Core game content");
        assert_eq!(game.stream_depth, Some(2));
        assert_eq!(game.spec_map, None);

        let spec = depot_from_record(&records[1]);
        assert_eq!(spec.name, "//spec");
        assert_eq!(spec.time, None);
        assert_eq!(spec.depot_type, "spec");
        assert_eq!(spec.description, "");
        assert_eq!(spec.stream_depth, None);
        assert_eq!(spec.spec_map.as_deref(), Some("//spec/forms/..."));
    }

    #[test]
    fn parses_ztag_sizes_records() {
        let sample = "\
... path //game/...
... fileCount 18420
... fileSize 98412056789
... blockCount 192211048

... path //engine/...
... fileCount 5402
... fileSize 4123456789
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);

        let game = path_size_from_record(&records[0], "//...");
        assert_eq!(game.path, "//game/...");
        assert_eq!(game.file_count, 18_420);
        assert_eq!(game.file_size, 98_412_056_789);
        assert_eq!(game.block_count, Some(192_211_048));
        assert_eq!(game.error, None);

        let engine = path_size_from_record(&records[1], "//...");
        assert_eq!(engine.path, "//engine/...");
        assert_eq!(engine.file_count, 5_402);
        assert_eq!(engine.file_size, 4_123_456_789);
        assert_eq!(engine.block_count, None);
        assert_eq!(engine.error, None);

        // Missing optional / defaulted fields fall back cleanly.
        let minimal = HashMap::new();
        let fallback = path_size_from_record(&minimal, "//tools/...");
        assert_eq!(fallback.path, "//tools/...");
        assert_eq!(fallback.file_count, 0);
        assert_eq!(fallback.file_size, 0);
        assert_eq!(fallback.block_count, None);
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
        assert_eq!(main.update, None);
        assert_eq!(main.access, None);
        assert_eq!(main.options, None);

        let dev = stream_from_record(&records[1]);
        assert_eq!(dev.stream, "//game/dev");
        assert_eq!(dev.stream_type, "development");
        assert_eq!(dev.parent.as_deref(), Some("//game/main"));
    }

    /// Verbatim-shaped `p4 -ztag triggers -o` reference output from a real
    /// p4d server: a single spec record whose indexed `Triggers0`,
    /// `Triggers1`, ... fields each hold one `<name> <type> <path> <command>`
    /// entry. The same trigger name repeats on consecutive lines to map an
    /// extra path, and one entry carries a multi-argument command.
    const TRIGGERS_FIXTURE: &str = "\
... Triggers0 change-submit-notify change-submit //depot/... /usr/local/bin/notify-submit %a %g %p
... Triggers1 change-submit-notify change-submit //branch/... /usr/local/bin/notify-submit %a %g
... Triggers2 pre-publish-validate change-content //game/... /opt/scripts/validate.sh %a
... Triggers3 form-in-guard form-in *
";

    #[test]
    fn parses_ztag_triggers_o_spec_record_in_table_order() {
        let records = parse_ztag(TRIGGERS_FIXTURE);
        assert_eq!(
            records.len(),
            1,
            "all `TriggersN` fields belong to a single spec record"
        );

        let triggers = triggers_from_record(&records[0]);
        assert_eq!(
            triggers.len(),
            4,
            "every `TriggersN` entry must be preserved, including repeated names"
        );

        // Entry indices follow the `TriggersN` numeric suffix in table order.
        assert_eq!(
            triggers
                .iter()
                .map(|trigger| trigger.index)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );

        let notify = &triggers[0];
        assert_eq!(notify.name, "change-submit-notify");
        assert_eq!(notify.trigger_type, "change-submit");
        assert_eq!(notify.path, "//depot/...");
        assert_eq!(notify.command, "/usr/local/bin/notify-submit %a %g %p");
        assert_eq!(
            notify.raw,
            "change-submit-notify change-submit //depot/... /usr/local/bin/notify-submit %a %g %p"
        );

        // The repeated name on the next line is a distinct mapping and must
        // not be dropped.
        let repeated = &triggers[1];
        assert_eq!(repeated.name, "change-submit-notify");
        assert_eq!(repeated.path, "//branch/...");
        assert_eq!(repeated.command, "/usr/local/bin/notify-submit %a %g");

        let validate = &triggers[2];
        assert_eq!(validate.name, "pre-publish-validate");
        assert_eq!(validate.trigger_type, "change-content");
        assert_eq!(validate.path, "//game/...");
        assert_eq!(validate.command, "/opt/scripts/validate.sh %a");

        // An entry without a command still parses.
        let guard = &triggers[3];
        assert_eq!(guard.name, "form-in-guard");
        assert_eq!(guard.trigger_type, "form-in");
        assert_eq!(guard.path, "*");
        assert_eq!(guard.command, "");
    }

    /// Real `p4 -ztag triggers -o` tables double-quote depot paths (and may
    /// double-quote commands) that contain spaces; a naive whitespace split
    /// would chop such entries in half.
    #[test]
    fn trigger_from_entry_is_quote_aware_for_paths_and_commands() {
        // Quoted path with embedded spaces stays a single token, and the
        // command after it is preserved verbatim.
        let trigger = trigger_from_entry(
            0,
            "audit-project change-commit \"//depot/My Project/...\" /usr/local/bin/audit %a %g",
        )
        .expect("quoted path entry");
        assert_eq!(trigger.name, "audit-project");
        assert_eq!(trigger.trigger_type, "change-commit");
        assert_eq!(trigger.path, "//depot/My Project/...");
        assert_eq!(trigger.command, "/usr/local/bin/audit %a %g");

        // A quoted command is taken verbatim: the remaining trimmed
        // substring (quotes included) is never re-split or whitespace-collapsed.
        let trigger = trigger_from_entry(
            1,
            "notify change-submit //depot/... \"cmd arg  %a\"   trailing",
        )
        .expect("quoted command entry");
        assert_eq!(trigger.path, "//depot/...");
        assert_eq!(trigger.command, "\"cmd arg  %a\"   trailing");

        // An unquoted path with consecutive whitespace in the command is not
        // collapsed either.
        let trigger =
            trigger_from_entry(2, "guard form-in *   /bin/echo    hello    world").expect("entry");
        assert_eq!(trigger.path, "*");
        assert_eq!(trigger.command, "/bin/echo    hello    world");

        // Entries with fewer than three tokens are still skipped.
        assert!(trigger_from_entry(3, "only-two tokens").is_none());
    }

    #[test]
    fn triggers_from_record_ignores_malformed_and_unrelated_entries() {
        let mut record = HashMap::new();
        // An entry with fewer than three tokens is skipped.
        record.insert("Triggers0".to_string(), "only-two".to_string());
        // Unrelated spec fields never match the `TriggersN` prefix pattern.
        record.insert("ServerID".to_string(), "commit-01".to_string());
        record.insert(
            "Triggers1".to_string(),
            "audit change-commit //depot/... /usr/local/bin/audit".to_string(),
        );
        let triggers = triggers_from_record(&record);
        assert_eq!(triggers.len(), 1);
        assert_eq!(triggers[0].index, 1);
        assert_eq!(triggers[0].name, "audit");

        // A record without any `TriggersN` field yields no triggers.
        assert!(triggers_from_record(&HashMap::new()).is_empty());
    }

    /// Exact `p4 -ztag depots` reference output from a real p4d 2026.2 server.
    /// The first record's `desc` is followed by trailing blank lines before the
    /// next record starts.
    const DEPOTS_FIXTURE: &str = "\
... name HR
... time 1297219747
... type stream
... map HR/...
... desc Stream depot for Doc review


... name Perforce
... time 1163031536
... type remote
... extra public.perforce.com:1666
... map //public/perforce/...
... desc Perforce Public Depot.
";

    /// Exact `p4 -ztag streams` reference output from a real p4d 2026.2 server.
    /// Note the blank line INSIDE a single stream record right after `desc`!
    /// Splitting records purely on blank lines chops every stream record in half.
    const STREAMS_FIXTURE: &str = "\
... Stream //HR/draft
... Update 1305748644
... Access 1297219748
... Owner bruno
... Name draft
... Parent //HR/review
... Type development
... desc HR docs in draft

... Options allsubmit unlocked toparent fromparent mergedown
... firmerThanParent false
... changeFlowsToParent true
... changeFlowsFromParent true
... baseParent //HR/review
... ParentView inherit
";

    #[test]
    fn parse_ztag_depots_fixture_has_no_phantom_records_or_empty_names() {
        let records = parse_ztag(DEPOTS_FIXTURE);
        assert_eq!(
            records.len(),
            2,
            "trailing blank lines inside desc must not split or duplicate records"
        );

        // Zero empty depot names.
        for record in &records {
            let depot = depot_from_record(record);
            assert!(!depot.name.is_empty(), "phantom depot record: {record:?}");
        }

        let hr = depot_from_record(&records[0]);
        assert_eq!(hr.name, "//HR");
        assert_eq!(hr.time, Some(1_297_219_747));
        assert_eq!(hr.depot_type, "stream");
        assert_eq!(hr.extra, None);
        assert_eq!(hr.map, "HR/...");
        assert_eq!(hr.description, "Stream depot for Doc review");

        let perforce = depot_from_record(&records[1]);
        assert_eq!(perforce.name, "//Perforce");
        assert_eq!(perforce.time, Some(1_163_031_536));
        assert_eq!(perforce.depot_type, "remote");
        assert_eq!(perforce.extra.as_deref(), Some("public.perforce.com:1666"));
        assert_eq!(perforce.map, "//public/perforce/...");
        assert_eq!(perforce.description, "Perforce Public Depot.");
    }

    #[test]
    fn parse_ztag_streams_fixture_keeps_one_record_per_stream() {
        let records = parse_ztag(STREAMS_FIXTURE);
        assert_eq!(
            records.len(),
            1,
            "the blank line after desc must not split the stream record in half"
        );

        // Zero phantom blank stream records.
        for record in &records {
            let stream = stream_from_record(record);
            assert!(
                !stream.stream.is_empty(),
                "phantom stream record: {record:?}"
            );
        }

        let draft = &records[0];
        assert_eq!(draft.get("Stream").map(String::as_str), Some("//HR/draft"));
        assert_eq!(
            draft.get("desc").map(String::as_str),
            Some("HR docs in draft")
        );
        // Fields after the embedded blank line belong to the same record.
        assert_eq!(
            draft.get("Options").map(String::as_str),
            Some("allsubmit unlocked toparent fromparent mergedown")
        );
        assert_eq!(
            draft.get("baseParent").map(String::as_str),
            Some("//HR/review")
        );
        assert_eq!(draft.get("ParentView").map(String::as_str), Some("inherit"));
    }

    #[test]
    fn stream_from_record_maps_full_real_streams_fixture() {
        let records = parse_ztag(STREAMS_FIXTURE);
        let draft = stream_from_record(&records[0]);

        assert_eq!(draft.stream, "//HR/draft");
        assert_eq!(draft.update, Some(1_305_748_644));
        assert_eq!(draft.access, Some(1_297_219_748));
        assert_eq!(draft.owner, "bruno");
        assert_eq!(draft.name, "draft");
        assert_eq!(draft.depot, "HR");
        assert_eq!(draft.parent.as_deref(), Some("//HR/review"));
        assert_eq!(draft.stream_type, "development");
        assert_eq!(draft.description, "HR docs in draft");
        assert_eq!(
            draft.options.as_deref(),
            Some("allsubmit unlocked toparent fromparent mergedown")
        );
        assert_eq!(draft.firmer_than_parent.as_deref(), Some("false"));
        assert_eq!(draft.change_flows_to_parent, Some(true));
        assert_eq!(draft.change_flows_from_parent, Some(true));
        assert_eq!(draft.base_parent.as_deref(), Some("//HR/review"));
        assert_eq!(draft.parent_view.as_deref(), Some("inherit"));
    }

    #[test]
    fn parse_ztag_preserves_embedded_blank_lines_in_multiline_desc() {
        let sample = "\
... name embedded
... desc line one

line three
... name next
... desc other
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].get("desc").map(String::as_str),
            Some("line one\n\nline three")
        );
        assert_eq!(records[1].get("desc").map(String::as_str), Some("other"));
    }

    #[test]
    fn stream_parent_none_values_map_to_none() {
        let mut record = HashMap::from([
            ("Stream".to_string(), "//game/main".to_string()),
            ("Parent".to_string(), "none".to_string()),
            ("Type".to_string(), "unpublished".to_string()),
        ]);
        let stream = stream_from_record(&record);
        assert_eq!(stream.parent, None);
        assert_eq!(stream.stream_type, "unpublished");

        record.insert("Parent".to_string(), "//none".to_string());
        assert_eq!(stream_from_record(&record).parent, None);

        // A real parent path is still canonicalized.
        record.insert("Parent".to_string(), "game/main".to_string());
        assert_eq!(
            stream_from_record(&record).parent.as_deref(),
            Some("//game/main")
        );
    }

    /// Realistic `p4 -ztag changes -l` reference output: one submitted
    /// changelist whose multiline `desc` contains an embedded blank line and a
    /// trailing blank line, one submitted changelist missing optional fields,
    /// and one numbered pending changelist. Real `p4 -ztag changes` reports
    /// pending changelists as `status pending` (never `new`, which only appears
    /// in an unsaved `p4 change -o` form), normally with `time`, `changeType`,
    /// and `desc`. Multiline `desc` continuation lines are plain text (no
    /// `... ` prefix), exactly as real `p4 -ztag` output reports them.
    const CHANGES_FIXTURE: &str = "\
... change 48231
... time 1740086400
... user alice
... client game_ws
... status submitted
... changeType public
... path //game/main/...
... desc Added coastal biome terrain tiles and LOD definitions.

Reviewed-by: QA. Fixes #4812.

... change 48230
... time 1740000000
... user bob
... client engine_ws
... status submitted
... desc Fixed platform crash on shutdown.

... change 48229
... time 1739913600
... user carol
... client tools_ws
... status pending
... changeType public
... desc WIP terrain tiles for review.
";

    #[test]
    fn parse_ztag_changes_fixture_keeps_multiline_desc_records() {
        let records = parse_ztag(CHANGES_FIXTURE);
        assert_eq!(
            records.len(),
            3,
            "blank lines inside and after desc must not split changelist records"
        );

        let submitted = changelist_from_record(&records[0]).expect("submitted changelist");
        assert_eq!(submitted.change, 48231);
        assert_eq!(submitted.time, Some(1_740_086_400));
        assert_eq!(submitted.user, "alice");
        assert_eq!(submitted.client, "game_ws");
        assert_eq!(submitted.status, "submitted");
        assert_eq!(submitted.change_type.as_deref(), Some("public"));
        assert_eq!(submitted.path.as_deref(), Some("//game/main/..."));
        assert_eq!(
            submitted.description,
            "Added coastal biome terrain tiles and LOD definitions.\n\nReviewed-by: QA. Fixes #4812."
        );

        let second = changelist_from_record(&records[1]).expect("second changelist");
        assert_eq!(second.change, 48230);
        assert_eq!(second.change_type, None);
        assert_eq!(second.path, None);
        assert_eq!(second.description, "Fixed platform crash on shutdown.");

        // Numbered pending changelists report `status pending` with a real
        // creation `time`, `changeType`, and `desc`.
        let pending = changelist_from_record(&records[2]).expect("pending changelist");
        assert_eq!(pending.change, 48229);
        assert_eq!(pending.time, Some(1_739_913_600));
        assert_eq!(pending.user, "carol");
        assert_eq!(pending.client, "tools_ws");
        assert_eq!(pending.status, "pending");
        assert_eq!(pending.change_type.as_deref(), Some("public"));
        assert_eq!(pending.description, "WIP terrain tiles for review.");
    }

    #[test]
    fn changelist_from_record_maps_missing_optional_fields_to_none() {
        // A minimal record keeps `time`, `changeType`, and `path` optional.
        let record = HashMap::from([
            ("change".to_string(), "48228".to_string()),
            ("status".to_string(), "pending".to_string()),
        ]);
        let change = changelist_from_record(&record).expect("minimal changelist");
        assert_eq!(change.change, 48228);
        assert_eq!(change.time, None);
        assert_eq!(change.change_type, None);
        assert_eq!(change.path, None);
        assert_eq!(change.user, "");
        assert_eq!(change.description, "");
    }

    #[test]
    fn changelist_from_record_skips_records_without_numeric_change() {
        let mut record = HashMap::from([
            ("user".to_string(), "alice".to_string()),
            ("status".to_string(), "submitted".to_string()),
        ]);
        assert!(changelist_from_record(&record).is_none());

        record.insert("change".to_string(), "not-a-number".to_string());
        assert!(changelist_from_record(&record).is_none());
    }

    /// Realistic `p4 -ztag license -o` reference output: one license spec
    /// record with the full field set real p4d reports for a licensed
    /// server, including the `Capabilities*` family and a permanent license
    /// that omits `License-Expires` entirely.
    const LICENSE_SPEC_FIXTURE: &str = "\
... License osdc
... Support-Expires 2027/06/30
... Customer Acme Game Studios
... Application p4d
... IPaddress any
... Platform linux-x64 2023/2
... Users 100
... Clients 200
... Files 500000
... Capabilities0 Perforce
... Capabilities1 PerforceApplication
";

    /// Realistic `p4 -ztag license -u` reference output: one server
    /// usage/limit record with the fields real p4d reports, including an
    /// expiring license.
    const LICENSE_USAGE_FIXTURE: &str = "\
... isLicensed true
... userCount 4
... userLimit 100
... clientCount 12
... clientLimit 200
... fileCount 35000
... fileLimit 500000
... repoCount 2
... repoLimit 10
... licenseExpires 2027/06/30
... licenseTimeRemaining 2027/06/30
... supportExpires 2027/06/30
";

    /// Realistic `p4 -ztag license -u` output for an **unlicensed** server:
    /// `license -o` fails on such servers, but `license -u` still reports the
    /// free-tier usage limits.
    const LICENSE_USAGE_UNLICENSED_FIXTURE: &str = "\
... isLicensed false
... userCount 3
... userLimit 5
... clientCount 4
... clientLimit 20
... fileCount 1200
... fileLimit 50000
... repoCount 1
... repoLimit 1
";

    #[test]
    fn parse_ztag_license_fixtures_map_full_field_set() {
        let spec = parse_ztag(LICENSE_SPEC_FIXTURE);
        assert_eq!(spec.len(), 1, "one license spec record per server");
        let spec = license_from_record(&spec[0]).expect("license spec record");
        assert_eq!(spec.license.as_deref(), Some("osdc"));
        assert_eq!(spec.support_expires.as_deref(), Some("2027/06/30"));
        // A permanent license omits `License-Expires` entirely.
        assert_eq!(spec.license_expires, None);
        assert_eq!(spec.customer.as_deref(), Some("Acme Game Studios"));
        assert_eq!(spec.application.as_deref(), Some("p4d"));
        assert_eq!(spec.ip_address.as_deref(), Some("any"));
        assert_eq!(spec.platform.as_deref(), Some("linux-x64 2023/2"));
        assert_eq!(spec.users.as_deref(), Some("100"));
        assert_eq!(spec.clients.as_deref(), Some("200"));
        assert_eq!(spec.files.as_deref(), Some("500000"));
        assert_eq!(
            spec.capabilities,
            vec!["Perforce".to_string(), "PerforceApplication".to_string()]
        );
        // Spec records carry no usage fields.
        assert_eq!(spec.is_licensed, None);
        assert_eq!(spec.user_count, None);
        // Commit server attribution is stamped by the fan-out, not the record.
        assert_eq!(spec.commit_server, "");
        assert_eq!(spec.commit_group, "");
        assert_eq!(spec.server_id, "");

        let usage = parse_ztag(LICENSE_USAGE_FIXTURE);
        assert_eq!(usage.len(), 1, "one license usage record per server");
        let usage = license_from_record(&usage[0]).expect("license usage record");
        assert_eq!(usage.is_licensed, Some(true));
        assert_eq!(usage.user_count, Some(4));
        assert_eq!(usage.user_limit, Some(100));
        assert_eq!(usage.client_count, Some(12));
        assert_eq!(usage.client_limit, Some(200));
        assert_eq!(usage.file_count, Some(35_000));
        assert_eq!(usage.file_limit, Some(500_000));
        assert_eq!(usage.repo_count, Some(2));
        assert_eq!(usage.repo_limit, Some(10));
        assert_eq!(usage.license_expires.as_deref(), Some("2027/06/30"));
        assert_eq!(usage.license_time_remaining.as_deref(), Some("2027/06/30"));
        assert_eq!(usage.support_expires.as_deref(), Some("2027/06/30"));
        // Usage records carry no spec fields.
        assert_eq!(usage.license, None);
        assert!(usage.capabilities.is_empty());

        // Merging the two probes per commit server keeps every spec field and
        // fills the usage gaps (spec wins on overlapping fields).
        let merged = merge_licenses(spec, usage);
        assert_eq!(merged.license.as_deref(), Some("osdc"));
        assert_eq!(merged.license_expires.as_deref(), Some("2027/06/30"));
        assert_eq!(merged.support_expires.as_deref(), Some("2027/06/30"));
        assert_eq!(merged.customer.as_deref(), Some("Acme Game Studios"));
        assert_eq!(merged.is_licensed, Some(true));
        assert_eq!(merged.user_count, Some(4));
        assert_eq!(merged.file_limit, Some(500_000));
        assert_eq!(merged.license_time_remaining.as_deref(), Some("2027/06/30"));

        // An unlicensed server fails `license -o` but still reports its
        // `license -u` usage: the merged entry keeps the usage fields and
        // leaves the spec fields empty.
        let unlicensed = parse_ztag(LICENSE_USAGE_UNLICENSED_FIXTURE);
        let unlicensed = license_from_record(&unlicensed[0]).expect("unlicensed usage");
        assert_eq!(unlicensed.is_licensed, Some(false));
        assert_eq!(unlicensed.user_limit, Some(5));
        assert_eq!(unlicensed.client_limit, Some(20));
        assert_eq!(unlicensed.license, None);
        assert_eq!(unlicensed.license_expires, None);
        assert!(unlicensed.capabilities.is_empty());
    }

    #[test]
    fn license_from_record_maps_missing_optional_fields_to_none() {
        // A bare spec record keeps every field other than `License` optional.
        let record = HashMap::from([("License".to_string(), "osdc".to_string())]);
        let license = license_from_record(&record).expect("minimal license");
        assert_eq!(license.license.as_deref(), Some("osdc"));
        assert_eq!(license.license_expires, None);
        assert_eq!(license.support_expires, None);
        assert_eq!(license.customer, None);
        assert_eq!(license.application, None);
        assert_eq!(license.ip_address, None);
        assert_eq!(license.platform, None);
        assert_eq!(license.users, None);
        assert_eq!(license.clients, None);
        assert_eq!(license.files, None);
        assert!(license.capabilities.is_empty());
        assert_eq!(license.is_licensed, None);
        assert_eq!(license.user_count, None);
        assert_eq!(license.license_time_remaining, None);

        // Unparseable numeric counts stay `None` instead of failing the
        // record, and key casing variants are accepted.
        let broken = HashMap::from([
            ("license".to_string(), "osdc".to_string()),
            ("userCount".to_string(), "many".to_string()),
            ("ISLICENSED".to_string(), "true".to_string()),
        ]);
        let license = license_from_record(&broken).expect("license with odd counts");
        assert_eq!(license.license.as_deref(), Some("osdc"));
        assert_eq!(license.user_count, None);
        assert_eq!(license.is_licensed, Some(true));
    }

    #[test]
    fn license_from_record_skips_records_without_license_fields() {
        // Neither probe emits changelist-style fields; a record with no
        // recognized license field is skipped rather than mapped to an empty
        // entry.
        let record = HashMap::from([("User".to_string(), "alice".to_string())]);
        assert!(license_from_record(&record).is_none());

        let mut blank = HashMap::from([("License".to_string(), "  ".to_string())]);
        blank.insert("Users".to_string(), "1".to_string());
        assert!(license_from_record(&blank).is_some());

        let blank_only = HashMap::from([("License".to_string(), "  ".to_string())]);
        assert!(license_from_record(&blank_only).is_none());
    }

    /// Realistic `p4 -ztag monitor show -a -l` reference output shaped like
    /// verbatim server output: one fully populated running `submit`, one idle
    /// `verify`, and one `sync` that omits the optional `args` field (a
    /// process started without arguments).
    const MONITOR_FIXTURE: &str = "\
... id 22652
... status R
... user alice
... time 0:02:41
... prog p4
... args submit -c 48233

... id 22410
... status I
... user bob
... time 1:15:03
... prog p4
... args verify -p //engine/... //engine/depot/...

... id 22107
... status R
... user erin
... time 0:00:07
... prog p4
";

    #[test]
    fn parse_ztag_monitor_fixture_keeps_full_field_set() {
        let records = parse_ztag(MONITOR_FIXTURE);
        assert_eq!(
            records.len(),
            3,
            "blank lines must not split monitor records"
        );

        let submit = monitor_from_record(&records[0]).expect("running submit");
        assert_eq!(submit.id, 22652);
        assert_eq!(submit.status, "R");
        assert_eq!(submit.user, "alice");
        assert_eq!(submit.time.as_deref(), Some("0:02:41"));
        assert_eq!(submit.prog, "p4");
        assert_eq!(submit.args.as_deref(), Some("submit -c 48233"));

        let verify = monitor_from_record(&records[1]).expect("idle verify");
        assert_eq!(verify.id, 22410);
        assert_eq!(verify.status, "I");
        assert_eq!(verify.time.as_deref(), Some("1:15:03"));
        assert_eq!(
            verify.args.as_deref(),
            Some("verify -p //engine/... //engine/depot/...")
        );

        // Optional fields stay optional when the server omits them.
        let sync = monitor_from_record(&records[2]).expect("running sync");
        assert_eq!(sync.id, 22107);
        assert_eq!(sync.prog, "p4");
        assert_eq!(sync.args, None);
    }

    /// Realistic `p4 -ztag upgrades` fixture shaped like verbatim Helix Core
    /// server output: a fully populated completed step, a deprecated
    /// placeholder step that only reports `state`, and a running step that
    /// reports `began` but no `finished` yet.
    const UPGRADES_FIXTURE: &str = "\
... upgrade SplitInteg
... state completed
... began 1798248565
... finished 1798248565

... upgrade DeprecatedUpgradeStep
... state completed

... upgrade BuildShelfStorageIndex
... state running
... began 1798248600
";

    #[test]
    fn parse_ztag_upgrades_fixture_keeps_full_field_set() {
        let records = parse_ztag(UPGRADES_FIXTURE);
        assert_eq!(
            records.len(),
            3,
            "blank lines must not split upgrade records"
        );

        // Fully populated record: every real tag maps through.
        let split_integ = upgrade_from_record(&records[0]).expect("SplitInteg");
        assert_eq!(split_integ.upgrade, "SplitInteg");
        assert_eq!(split_integ.state, "completed");
        assert_eq!(split_integ.began, Some(1_798_248_565));
        assert_eq!(split_integ.finished, Some(1_798_248_565));

        // Deprecated placeholder steps report only `state`.
        let deprecated = upgrade_from_record(&records[1]).expect("DeprecatedUpgradeStep");
        assert_eq!(deprecated.upgrade, "DeprecatedUpgradeStep");
        assert_eq!(deprecated.state, "completed");
        assert_eq!(deprecated.began, None);
        assert_eq!(deprecated.finished, None);

        // A running step reports `began` but no `finished` yet.
        let running = upgrade_from_record(&records[2]).expect("running step");
        assert_eq!(running.upgrade, "BuildShelfStorageIndex");
        assert_eq!(running.state, "running");
        assert_eq!(running.began, Some(1_798_248_600));
        assert_eq!(running.finished, None);
    }

    #[test]
    fn upgrade_from_record_maps_missing_optional_fields_and_skips_records_without_name() {
        // A minimal record keeps `began`/`finished` optional; a non-numeric
        // timestamp stays `None` instead of failing the record.
        let record = HashMap::from([
            ("upgrade".to_string(), "SplitHave".to_string()),
            ("state".to_string(), "needed".to_string()),
            ("began".to_string(), "not-a-number".to_string()),
        ]);
        let step = upgrade_from_record(&record).expect("minimal upgrade");
        assert_eq!(step.upgrade, "SplitHave");
        assert_eq!(step.state, "needed");
        assert_eq!(step.began, None);
        assert_eq!(step.finished, None);

        // Records without an `upgrade` step name are skipped.
        let nameless = HashMap::from([("state".to_string(), "completed".to_string())]);
        assert!(upgrade_from_record(&nameless).is_none());
    }

    #[test]
    fn monitor_from_record_maps_missing_optional_fields_and_skips_records_without_id() {
        // A minimal record keeps `time` and `args` optional.
        let record = HashMap::from([
            ("id".to_string(), "22651".to_string()),
            ("status".to_string(), "R".to_string()),
        ]);
        let process = monitor_from_record(&record).expect("minimal monitor");
        assert_eq!(process.id, 22651);
        assert_eq!(process.status, "R");
        assert_eq!(process.time, None);
        assert_eq!(process.args, None);
        assert_eq!(process.user, "");
        assert_eq!(process.prog, "");

        // Records without a numeric `id` are skipped.
        let orphanless = HashMap::from([("user".to_string(), "alice".to_string())]);
        assert!(monitor_from_record(&orphanless).is_none());

        let mut bad_id = HashMap::from([("id".to_string(), "not-a-number".to_string())]);
        bad_id.insert("status".to_string(), "R".to_string());
        assert!(monitor_from_record(&bad_id).is_none());
    }

    /// Realistic `p4 -ztag users` fixture: one fully populated regular user
    /// and one service account omitting the optional `email`/`FullName`
    /// fields, shaped like verbatim server output.
    const USERS_FIXTURE: &str = "\
... User alice
... email alice@example.com
... FullName Alice Anderson
... Update 1740000000
... Access 1740086400
... AccessCount 4521
... Type regular
... AuthMethod perforce

... User build-service
... Update 1736480000
... Access 1740000000
... AccessCount 12
... Type service
... AuthMethod none
";

    #[test]
    fn parses_ztag_user_records() {
        let records = parse_ztag(USERS_FIXTURE);
        assert_eq!(records.len(), 2);

        let alice = user_from_record(&records[0]).expect("alice");
        assert_eq!(alice.user, "alice");
        assert_eq!(alice.email.as_deref(), Some("alice@example.com"));
        assert_eq!(alice.full_name.as_deref(), Some("Alice Anderson"));
        assert_eq!(alice.update, Some(1_740_000_000));
        assert_eq!(alice.access, Some(1_740_086_400));
        assert_eq!(alice.access_count, Some(4_521));
        assert_eq!(alice.user_type.as_deref(), Some("regular"));
        assert_eq!(alice.auth_method.as_deref(), Some("perforce"));

        // Optional fields real servers omit for service accounts stay `None`
        // instead of failing the record.
        let service = user_from_record(&records[1]).expect("build-service");
        assert_eq!(service.user, "build-service");
        assert_eq!(service.email, None);
        assert_eq!(service.full_name, None);
        assert_eq!(service.access_count, Some(12));
        assert_eq!(service.user_type.as_deref(), Some("service"));
        assert_eq!(service.auth_method.as_deref(), Some("none"));
    }

    #[test]
    fn user_from_record_skips_records_without_a_user_name() {
        let record = HashMap::from([("Update".to_string(), "1740000000".to_string())]);
        assert!(user_from_record(&record).is_none());
    }

    /// Realistic `p4 -ztag clients` fixture shaped like verbatim server
    /// output: one fully populated stream-fed workspace (including the
    /// optional `Type`, `StreamAtChange`, `Backup`, and client-bound
    /// `ServerID` fields and a multiline `Description` continuation) and one
    /// CI/service workspace omitting every optional field.
    const CLIENTS_FIXTURE: &str = "\
... client alice_game_ws
... Owner alice
... Host alice-workstation
... Description Alice's main game workspace.
\tUsed for daily terrain work.
... Root /home/alice/game
... Options noallwrite noclobber nocompress unlocked nomodtime normdir
... SubmitOptions submitunchanged
... LineEnd local
... Type writeable
... Update 1740000000
... Access 1740086400
... StreamAtChange 48100
... Stream //game/main
... Backup enable
... ServerID commit-a

... client ci_build_ws
... Owner build-service
... Description CI build workspace
... Options nocompress unlocked
... SubmitOptions submitunchanged+flush
... LineEnd local
... Update 1736480000
... Access 1740000000
";

    #[test]
    fn parses_ztag_client_workspace_records() {
        let records = parse_ztag(CLIENTS_FIXTURE);
        assert_eq!(records.len(), 2);

        let alice = client_workspace_from_record(&records[0]).expect("alice_game_ws");
        assert_eq!(alice.client, "alice_game_ws");
        assert_eq!(alice.owner, "alice");
        assert_eq!(alice.host.as_deref(), Some("alice-workstation"));
        assert_eq!(alice.root.as_deref(), Some("/home/alice/game"));
        assert_eq!(alice.stream.as_deref(), Some("//game/main"));
        assert_eq!(
            alice.description,
            "Alice's main game workspace.\nUsed for daily terrain work."
        );
        assert_eq!(
            alice.options.as_deref(),
            Some("noallwrite noclobber nocompress unlocked nomodtime normdir")
        );
        assert_eq!(alice.submit_options.as_deref(), Some("submitunchanged"));
        assert_eq!(alice.line_end.as_deref(), Some("local"));
        assert_eq!(alice.client_type.as_deref(), Some("writeable"));
        assert_eq!(alice.stream_at_change, Some(48_100));
        assert_eq!(alice.backup.as_deref(), Some("enable"));
        assert_eq!(alice.client_server_id.as_deref(), Some("commit-a"));
        assert_eq!(alice.update, Some(1_740_000_000));
        assert_eq!(alice.access, Some(1_740_086_400));

        // Optional fields real servers omit for CI/service workspaces stay
        // `None` instead of failing the record.
        let ci = client_workspace_from_record(&records[1]).expect("ci_build_ws");
        assert_eq!(ci.client, "ci_build_ws");
        assert_eq!(ci.owner, "build-service");
        assert_eq!(ci.host, None);
        assert_eq!(ci.root, None);
        assert_eq!(ci.stream, None);
        assert_eq!(ci.description, "CI build workspace");
        assert_eq!(ci.options.as_deref(), Some("nocompress unlocked"));
        assert_eq!(ci.submit_options.as_deref(), Some("submitunchanged+flush"));
        assert_eq!(ci.line_end.as_deref(), Some("local"));
        assert_eq!(ci.client_type, None);
        assert_eq!(ci.stream_at_change, None);
        assert_eq!(ci.backup, None);
        assert_eq!(ci.client_server_id, None);
        assert_eq!(ci.update, Some(1_736_480_000));
        assert_eq!(ci.access, Some(1_740_000_000));
    }

    #[test]
    fn client_workspace_from_record_skips_records_without_a_client_name() {
        let record = HashMap::from([("Owner".to_string(), "alice".to_string())]);
        assert!(client_workspace_from_record(&record).is_none());
    }

    /// Realistic `p4 -ztag streamlog` reference output shaped like verbatim
    /// server output: one stream spec history whose indexed revision fields
    /// (`change<N>` ... `desc<N>`) all belong to a single record, a multiline
    /// `desc` continuation line, and comma-indexed branch provenance
    /// sub-fields (`how<N,M>`, `stream<N,M>`, `field<N,M>`,
    /// `startFromChange<N,M>`, `endFromChange<N,M>`) on the oldest revision.
    const STREAMLOG_FIXTURE: &str = "\
... stream //game/proj/main
... change0 8
... action0 edit
... time0 1798244846
... user0 init
... client0 b1007e853779
... associatedChange0 8
... desc0 Stream //game/proj/main saved.
... change1 7
... action1 edit
... time1 1798244846
... user1 init
... client1 b1007e853779
... associatedChange1 7
... desc1 Branch from //game/proj/main at change 2.
Reviewed-by: release-eng.
... change2 1
... action2 add
... time2 1798244795
... user2 init
... client2 b1007e853779
... associatedChange2 1
... desc2 Stream //game/proj/main saved.
... how2,0 branch into
... stream2,0 //game/proj/dev
... field2,0 Paths
... startFromChange2,0 default
... endFromChange2,0 2
";

    #[test]
    fn split_streamlog_key_splits_indexed_keys() {
        // Plain indexed revision fields.
        assert_eq!(split_streamlog_key("change0"), Some(("change", 0, None)));
        assert_eq!(split_streamlog_key("change12"), Some(("change", 12, None)));
        // Comma-indexed provenance sub-fields carry a second index.
        assert_eq!(split_streamlog_key("how2,0"), Some(("how", 2, Some(0))));
        assert_eq!(
            split_streamlog_key("startFromChange1,3"),
            Some(("startFromChange", 1, Some(3)))
        );
        // The record identity key (no digits) and malformed keys are skipped.
        assert_eq!(split_streamlog_key("stream"), None);
        assert_eq!(split_streamlog_key("change"), None);
        assert_eq!(split_streamlog_key("how2,x"), Some(("how", 2, None)));
    }

    #[test]
    fn parses_ztag_streamlog_records() {
        let records = parse_ztag(STREAMLOG_FIXTURE);
        assert_eq!(
            records.len(),
            1,
            "indexed streamlog keys (change0, change1, ...) belong to one record"
        );

        let entry = stream_log_from_record(&records[0]).expect("stream log entry");
        assert_eq!(entry.stream, "//game/proj/main");
        // Attribution is stamped by the multi-commit fan-out, not the mapper.
        assert_eq!(entry.commit_server, "");

        // Revisions keep p4's newest-first order.
        let revisions = &entry.revisions;
        assert_eq!(revisions.len(), 3);

        let newest = &revisions[0];
        assert_eq!(newest.revision, 0);
        assert_eq!(newest.change, Some(8));
        assert_eq!(newest.action, "edit");
        assert_eq!(newest.time, Some(1_798_244_846));
        assert_eq!(newest.user.as_deref(), Some("init"));
        assert_eq!(newest.client.as_deref(), Some("b1007e853779"));
        assert_eq!(newest.associated_change, Some(8));
        assert_eq!(newest.description, "Stream //game/proj/main saved.");
        assert!(newest.branches.is_empty());

        // Multiline `desc` continuation lines stay intact on indexed keys.
        assert_eq!(
            revisions[1].description,
            "Branch from //game/proj/main at change 2.\nReviewed-by: release-eng."
        );

        // The oldest revision reports the branch provenance sub-fields.
        let oldest = &revisions[2];
        assert_eq!(oldest.revision, 2);
        assert_eq!(oldest.action, "add");
        assert_eq!(oldest.change, Some(1));
        assert_eq!(oldest.branches.len(), 1);
        let branch = &oldest.branches[0];
        assert_eq!(branch.how.as_deref(), Some("branch into"));
        assert_eq!(branch.stream.as_deref(), Some("//game/proj/dev"));
        assert_eq!(branch.field.as_deref(), Some("Paths"));
        assert_eq!(branch.start_from_change.as_deref(), Some("default"));
        assert_eq!(branch.end_from_change.as_deref(), Some("2"));
    }

    #[test]
    fn stream_log_from_record_skips_records_without_a_stream() {
        let record = HashMap::from([("change0".to_string(), "8".to_string())]);
        assert!(stream_log_from_record(&record).is_none());
    }

    #[test]
    fn classifies_permission_denials_as_permission_errors() {
        use crate::p4::P4Error;

        assert!(is_permission_error(&P4Error::CommandFailed(
            "Client not authorized to run this command.".to_string()
        )));
        assert!(is_permission_error(&P4Error::CommandFailed(
            "User 'ci' does not have permission to run 'clients'.".to_string()
        )));
        // Connectivity / authentication / configuration failures are NOT
        // permission errors and must propagate.
        assert!(!is_permission_error(&P4Error::CommandFailed(
            "Connect to server failed; check P4PORT configuration.".to_string()
        )));
        assert!(!is_permission_error(&P4Error::CommandFailed(
            "p4: Command not found.".to_string()
        )));
    }

    /// Realistic `p4 -ztag groups` fixture: one fully populated group and one
    /// group omitting the optional `maxMemory`/`user` tags some server
    /// versions/configurations do not report, shaped like verbatim server
    /// output.
    const GROUPS_FIXTURE: &str = "\
... group gamedevs
... maxResults 50000
... maxScanRows 1000
... maxLockTime 120
... maxOpenFiles 100
... timeout 300
... passwordTimeout 0
... isSubGroup false
... isOwner true
... isUser false
... maxMemory 0
... user gamedevs-owner

... group ci-builders
... maxResults 50000
... maxScanRows 1000
... maxLockTime 120
... maxOpenFiles 100
... timeout 300
... passwordTimeout 0
... isSubGroup false
... isOwner false
... isUser false
";

    #[test]
    fn parses_ztag_group_records() {
        let records = parse_ztag(GROUPS_FIXTURE);
        assert_eq!(records.len(), 2);

        let gamedevs = group_from_record(&records[0]).expect("gamedevs");
        assert_eq!(gamedevs.group, "gamedevs");
        assert_eq!(gamedevs.max_results, Some(50_000));
        assert_eq!(gamedevs.max_scan_rows, Some(1_000));
        assert_eq!(gamedevs.max_lock_time, Some(120));
        assert_eq!(gamedevs.max_open_files, Some(100));
        assert_eq!(gamedevs.timeout, Some(300));
        assert_eq!(gamedevs.password_timeout, Some(0));
        assert_eq!(gamedevs.is_sub_group, Some(false));
        assert_eq!(gamedevs.is_owner, Some(true));
        assert_eq!(gamedevs.is_user, Some(false));
        assert_eq!(gamedevs.max_memory, Some(0));
        assert_eq!(gamedevs.user.as_deref(), Some("gamedevs-owner"));

        // Optional tags some servers omit for other groups stay `None`
        // instead of failing the record.
        let builders = group_from_record(&records[1]).expect("ci-builders");
        assert_eq!(builders.group, "ci-builders");
        assert_eq!(builders.max_results, Some(50_000));
        assert_eq!(builders.is_owner, Some(false));
        assert_eq!(builders.max_memory, None);
        assert_eq!(builders.user, None);
    }

    #[test]
    fn group_from_record_skips_records_without_a_group_name() {
        let record = HashMap::from([("maxResults".to_string(), "50000".to_string())]);
        assert!(group_from_record(&record).is_none());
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
                ("build-pdx", ServerRole::BuildServer),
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
            ("standard", ServerRole::Standard),
            ("Standard ", ServerRole::Standard),
            ("commit", ServerRole::CommitServer),
            ("Commit", ServerRole::CommitServer),
            ("standalone", ServerRole::Standard),
            ("commit-server", ServerRole::CommitServer),
            ("edge", ServerRole::EdgeServer),
            ("Edge ", ServerRole::EdgeServer),
            ("edge-server", ServerRole::EdgeServer),
            ("forward", ServerRole::ForwardingReplica),
            ("forwarding", ServerRole::ForwardingReplica),
            ("forwarding replica", ServerRole::ForwardingReplica),
            ("forwarding-replica", ServerRole::ForwardingReplica),
            ("replica", ServerRole::Replica),
            ("build", ServerRole::BuildServer),
            ("build replica", ServerRole::BuildServer),
            ("build-replica", ServerRole::BuildServer),
            ("build-server", ServerRole::BuildServer),
            ("BUILD_REPLICA", ServerRole::BuildServer),
            ("standby", ServerRole::Standby),
            ("forwarding standby", ServerRole::ForwardingStandby),
            ("forwarding-standby", ServerRole::ForwardingStandby),
            ("depot master", ServerRole::DepotMaster),
            ("depot-master", ServerRole::DepotMaster),
            ("depot_standby", ServerRole::DepotStandby),
            ("depot-standby", ServerRole::DepotStandby),
            ("workspace-server", ServerRole::WorkspaceServer),
            ("workspace", ServerRole::WorkspaceServer),
            ("P4AUTH", ServerRole::P4Auth),
            ("p4auth", ServerRole::P4Auth),
            ("P4CHANGE", ServerRole::P4Change),
            ("p4change", ServerRole::P4Change),
            ("proxy", ServerRole::Proxy),
            ("p4p", ServerRole::Proxy),
            ("broker", ServerRole::Broker),
            ("p4broker", ServerRole::Broker),
            // Unknown types stay out of commit groups unless parented.
            ("publish", ServerRole::ForwardingReplica),
            ("", ServerRole::ForwardingReplica),
        ];
        for (raw, expected) in cases {
            assert_eq!(&server_role_from_type(raw), expected, "type {raw:?}");
        }
    }

    #[test]
    fn services_field_maps_known_service_names_and_skips_capability_flags() {
        // Capability-only flags (r/p/c/l) never name a role.
        assert_eq!(server_role_from_services("r=1 p=1 c=1 l=1"), None);
        assert_eq!(server_role_from_services("local"), None);
        assert_eq!(server_role_from_services(""), None);

        // A recognized role token wins; capability tokens are skipped.
        assert_eq!(
            server_role_from_services("commit-server standard"),
            Some(ServerRole::CommitServer)
        );
        assert_eq!(
            server_role_from_services("r=1 p=1 proxy"),
            Some(ServerRole::Proxy)
        );
        assert_eq!(
            server_role_from_services("c=1 broker p4broker"),
            Some(ServerRole::Broker)
        );
        assert_eq!(
            server_role_from_services("P4AUTH"),
            Some(ServerRole::P4Auth)
        );
        assert_eq!(
            server_role_from_services("Depot_Standby"),
            Some(ServerRole::DepotStandby)
        );
        assert_eq!(
            server_role_from_services("Forwarding Standby"),
            Some(ServerRole::ForwardingStandby)
        );

        // Multi-word service names must not be split apart by capability
        // flags or repeated whitespace: the joined phrase wins over any
        // single-token prefix such as `forwarding` or `depot`.
        assert_eq!(
            server_role_from_services("r=1 forwarding standby"),
            Some(ServerRole::ForwardingStandby)
        );
        assert_eq!(
            server_role_from_services("forwarding  standby"),
            Some(ServerRole::ForwardingStandby)
        );
        assert_eq!(
            server_role_from_services("r=1 depot standby"),
            Some(ServerRole::DepotStandby)
        );
        assert_eq!(
            server_role_from_services("depot  standby"),
            Some(ServerRole::DepotStandby)
        );
        assert_eq!(
            server_role_from_services("r=1 depot master"),
            Some(ServerRole::DepotMaster)
        );
        assert_eq!(
            server_role_from_services("depot  master"),
            Some(ServerRole::DepotMaster)
        );

        // A parentless multi-role enumeration still resolves its first
        // recognized token (commit-server beats standard).
        assert_eq!(
            server_role_from_services("commit-server standard"),
            Some(ServerRole::CommitServer)
        );

        // Token-level lookup returns None for unrecognized names.
        assert_eq!(server_role_from_service_token("r=1"), None);
        assert_eq!(
            server_role_from_service_token("Standby"),
            Some(ServerRole::Standby)
        );
    }

    /// `p4 -ztag servers` output from a topology exercising every supported
    /// official service role: a standard server fronted by a proxy, a commit
    /// server with a broker, a standby/forwarding-standby pair, a
    /// depot-master/depot-standby pair, a replica, a build server, and
    /// dedicated P4AUTH/P4CHANGE/workspace services.
    ///
    /// Role records carry verbatim `Type server` output (as `p4d` reports)
    /// so the role can only be recovered from `Services` — a regression in
    /// `Services` parsing cannot hide behind a duplicated `Type` value. Two
    /// extra records omit `Services` entirely and must fall back to their
    /// `Type: proxy` / `Type: broker` values.
    const SERVERS_ROLES_FIXTURE: &str = "\
... ServerID standard-sjc
... Type server
... Address 10.0.1.10:1666
... Services standard r=1 p=1 c=1 l=1
... State idle
... Description Standard server (San Jose)

... ServerID proxy-sjc
... Type server
... Address 10.0.1.11:1666
... Services proxy r=1 p=1
... ReplicatingFrom standard-sjc
... State idle
... Description Proxy (p4p, San Jose)

... ServerID proxy-lhr
... Type proxy
... Address 10.0.3.29:1666
... ReplicatingFrom commit-fra
... State idle
... Description Proxy without a Services field (London)

... ServerID commit-fra
... Type server
... Address 10.0.2.20:1666
... Services commit-server standard
... State idle
... Description Commit server (Frankfurt)

... ServerID broker-fra
... Type server
... Address 10.0.2.21:1666
... Services broker
... ReplicatingFrom commit-fra
... State idle
... Description Broker (Frankfurt)

... ServerID broker-sin
... Type broker
... Address 10.0.5.49:1666
... ReplicatingFrom broker-fra
... State idle
... Description Broker without a Services field (Singapore)

... ServerID standby-fra
... Type server
... Address 10.0.2.22:1666
... Services standby
... ReplicatingFrom commit-fra
... State idle
... Description Standby (Frankfurt)

... ServerID fwd-standby-fra
... Type server
... Address 10.0.2.23:1666
... Services forwarding-standby
... ReplicatingFrom standby-fra
... State idle
... Description Forwarding standby (Frankfurt)

... ServerID depot-master-iad
... Type server
... Address 10.0.3.30:1666
... Services depot-master
... State idle
... Description Depot master (Ashburn)

... ServerID depot-standby-iad
... Type server
... Address 10.0.3.31:1666
... Services depot-standby
... ReplicatingFrom depot-master-iad
... State idle
... Description Depot standby (Ashburn)

... ServerID replica-lhr
... Type server
... Address 10.0.4.40:1666
... Services replica
... ReplicatingFrom commit-fra
... State idle
... Description Replica (London)

... ServerID build-pdx
... Type server
... Address 10.0.4.41:1666
... Services build-server
... ReplicatingFrom commit-fra
... State idle
... Description Build server (Portland)

... ServerID auth-sjc
... Type server
... Address 10.0.1.12:1666
... Services P4AUTH
... Description P4AUTH service (San Jose)

... ServerID change-sjc
... Type server
... Address 10.0.1.13:1666
... Services P4CHANGE
... Description P4CHANGE service (San Jose)

... ServerID ws-nrt
... Type server
... Address 10.0.5.50:1666
... Services workspace-server
... ReplicatingFrom standard-sjc
... State idle
... Description Workspace server (Tokyo)
";

    #[test]
    fn maps_every_official_service_role_from_servers_records() {
        let records = parse_ztag(SERVERS_ROLES_FIXTURE);
        assert_eq!(records.len(), 15);

        let nodes: Vec<_> = records.iter().filter_map(server_node_from_record).collect();
        assert_eq!(nodes.len(), 15);

        // Every role record carries `Type server`; only the `Services` field
        // (or the `Type` fallback on records without `Services`) names the role.
        let roles: Vec<(&str, ServerRole)> = nodes
            .iter()
            .map(|node| (node.id.as_str(), node.role.clone()))
            .collect();
        assert_eq!(
            roles,
            vec![
                ("standard-sjc", ServerRole::Standard),
                ("proxy-sjc", ServerRole::Proxy),
                // Falls back to `Type proxy` with no `Services` field.
                ("proxy-lhr", ServerRole::Proxy),
                ("commit-fra", ServerRole::CommitServer),
                ("broker-fra", ServerRole::Broker),
                // Falls back to `Type broker` with no `Services` field.
                ("broker-sin", ServerRole::Broker),
                ("standby-fra", ServerRole::Standby),
                ("fwd-standby-fra", ServerRole::ForwardingStandby),
                ("depot-master-iad", ServerRole::DepotMaster),
                ("depot-standby-iad", ServerRole::DepotStandby),
                ("replica-lhr", ServerRole::Replica),
                ("build-pdx", ServerRole::BuildServer),
                ("auth-sjc", ServerRole::P4Auth),
                ("change-sjc", ServerRole::P4Change),
                ("ws-nrt", ServerRole::WorkspaceServer),
            ]
        );

        // Proxy/broker/standby nodes attach via ReplicatingFrom chains.
        let parents: Vec<(&str, Option<&str>)> = nodes
            .iter()
            .map(|node| (node.id.as_str(), node.parent_id.as_deref()))
            .collect();
        assert_eq!(
            parents,
            vec![
                ("standard-sjc", None),
                ("proxy-sjc", Some("standard-sjc")),
                ("proxy-lhr", Some("commit-fra")),
                ("commit-fra", None),
                ("broker-fra", Some("commit-fra")),
                ("broker-sin", Some("broker-fra")),
                ("standby-fra", Some("commit-fra")),
                ("fwd-standby-fra", Some("standby-fra")),
                ("depot-master-iad", None),
                ("depot-standby-iad", Some("depot-master-iad")),
                ("replica-lhr", Some("commit-fra")),
                ("build-pdx", Some("commit-fra")),
                ("auth-sjc", None),
                ("change-sjc", None),
                ("ws-nrt", Some("standard-sjc")),
            ]
        );
    }

    #[test]
    fn groups_full_service_role_topology_under_primary_roots() {
        let records = parse_ztag(SERVERS_ROLES_FIXTURE);
        let servers: Vec<_> = records.iter().filter_map(server_node_from_record).collect();

        let groups = group_by_commit_server(&servers);
        assert_eq!(groups.len(), 3);

        let group_ids: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|group| {
                (
                    group.commit_server.id.as_str(),
                    group.members.iter().map(|m| m.id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            group_ids,
            vec![
                // Standard server roots proxy + workspace server members.
                ("standard-sjc", vec!["proxy-sjc", "ws-nrt"]),
                // Commit server roots broker, standby, forwarding standby,
                // replica, build server, and the Services-less proxy/broker
                // fallback nodes.
                (
                    "commit-fra",
                    vec![
                        "proxy-lhr",
                        "broker-fra",
                        "broker-sin",
                        "standby-fra",
                        "fwd-standby-fra",
                        "replica-lhr",
                        "build-pdx"
                    ]
                ),
                // Depot master roots its depot standby.
                ("depot-master-iad", vec!["depot-standby-iad"]),
            ]
        );

        // P4AUTH/P4CHANGE services have no parent and are not primary roots,
        // so they stay in `servers` but out of groups.
        let snapshot = summarize_servers("cli", servers);
        assert_eq!(snapshot.summary.total_servers, 15);
        assert_eq!(snapshot.summary.commit_server_count, 3);
        let grouped: usize = groups.iter().map(|group| group.member_count).sum();
        assert_eq!(grouped, 10);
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

    /// `node_from_info` identity fallbacks: the reported `serverID` wins;
    /// without one, the connection's port string is used (matching
    /// `commit_server_target` attribution for `/api/v1/{depots,streams,changes}`);
    /// without a port either, the implicit default reports `"primary"`. Two
    /// ports falling back to different identifiers never collide during
    /// topology de-duplication.
    #[test]
    fn node_from_info_falls_back_to_port_string_then_primary() {
        let no_server_id = parse_ztag("... serverVersion P4D/LINUX26X86_64/2025.2\n");
        let info = no_server_id.first().expect("info record");

        // A reported `serverID` always wins over the port.
        let mut with_id = HashMap::from([("serverID".to_string(), "commit-1".to_string())]);
        with_id.insert("serverVersion".to_string(), "P4D/test".to_string());
        let node = node_from_info(Some("ssl:p4a:1666"), &with_id);
        assert_eq!(node.id, "commit-1");
        assert_eq!(node.server_id, "commit-1");

        // No `serverID`: the port string is the stable identifier, so
        // topology attribution matches the entity attribution.
        let node = node_from_info(Some("ssl:p4a:1666"), info);
        assert_eq!(node.id, "ssl:p4a:1666");
        assert_eq!(node.server_id, "ssl:p4a:1666");
        let other = node_from_info(Some("ssl:p4b:1666"), info);
        assert_eq!(other.id, "ssl:p4b:1666");
        assert_ne!(node.id, other.id);

        // Implicit default connection (and empty port strings) report
        // `"primary"`.
        assert_eq!(node_from_info(None, info).id, "primary");
        assert_eq!(node_from_info(Some(""), info).id, "primary");

        // The version fallback is unchanged.
        let bare = parse_ztag("... serverAddress ssl:p4.example.com:1666\n");
        assert_eq!(
            node_from_info(None, bare.first().expect("info")).version,
            "unknown"
        );
    }

    /// End-to-end coverage of [`CliP4Client::get_topology`] against a fake `p4`
    /// shell script: the `servers` discovery path plus both fallback paths
    /// (command failure and empty output) to `p4 -ztag info`.
    #[cfg(unix)]
    mod fake_p4_topology {
        use super::*;
        use crate::p4::{cli::CliP4Client, normalize_commit_server_filter, P4Client, P4Error};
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

        fn depot_names(depots: &[crate::p4::Depot]) -> Vec<&str> {
            depots.iter().map(|depot| depot.name.as_str()).collect()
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
            assert_eq!(snapshot.groups[0].commit_group, "commit-1");
            assert_eq!(snapshot.groups[0].server_id, "commit-1");

            let edge = snapshot
                .servers
                .iter()
                .find(|server| server.id == "edge-1")
                .expect("edge node");
            assert_eq!(edge.role, ServerRole::EdgeServer);
            assert_eq!(edge.parent_id.as_deref(), Some("commit-1"));
            assert_eq!(edge.address, "10.0.0.2:1666");
            assert_eq!(edge.status, HealthStatus::Healthy);
            assert_eq!(edge.commit_group, "commit-1");
            assert_eq!(edge.server_id, "edge-1");
        }

        #[tokio::test]
        async fn get_topology_enriches_versions_and_keeps_duplicate_server_ids() {
            // Serialize fake-`p4` script writes with every other fake-p4 test:
            // concurrent `write_fake_p4` + subprocess spawns otherwise fail
            // intermittently with `ETXTBSY` on Linux CI.
            let _guard = fake_p4_script_lock().lock().await;
            // Two commit groups that reuse the same `ServerID` (`shared-edge`)
            // on their downstream servers, with `p4 -ztag servers` reporting
            // no versions: the composite `(commitGroup, serverId)` identity
            // must keep all four servers, and `p4 -ztag info` on each port
            // must supply the real `P4D/...` versions (no `"primary"` ids,
            // no `"unknown"` versions).
            let binary = write_fake_p4(
                "servers-duplicate-groups",
                r#"case "$*" in
*"-ztag servers"*)
  case "$*" in
  *p4a*)
    printf '%s\n' \
      '... ServerID p4-commit-01' \
      '... Type commit' \
      '... Address ssl:p4a.example.com:1666' \
      '' \
      '... ServerID shared-edge' \
      '... Type edge' \
      '... Address ssl:edge-a.example.com:1666' \
      '... ReplicatingFrom p4-commit-01' \
      '' ;;
  *)
    printf '%s\n' \
      '... ServerID p4-commit-02' \
      '... Type commit' \
      '... Address ssl:p4b.example.com:1666' \
      '' \
      '... ServerID shared-edge' \
      '... Type edge' \
      '... Address ssl:edge-b.example.com:1666' \
      '... ReplicatingFrom p4-commit-02' \
      '' ;;
  esac ;;
*"-ztag info"*)
  case "$*" in
  *p4a*)
    printf '%s\n' \
      '... serviceLevel 2' \
      '... serverID p4-commit-01' \
      '... serverVersion P4D/LINUX26X86_64/2025.2/2714820 (2025/11/12)' ;;
  *)
    printf '%s\n' \
      '... serviceLevel 2' \
      '... serverID p4-commit-02' \
      '... serverVersion P4D/LINUX26X86_64/2026.1/2800000 (2026/05/01)' ;;
  esac ;;
esac"#,
            );
            let snapshot = multi_commit_client(binary)
                .get_topology()
                .await
                .expect("topology");

            // All four servers survive: the duplicate `shared-edge` ServerIDs
            // are distinct under their composite `(commitGroup, serverId)`
            // identity, and neither commit root was collapsed into the other.
            assert_eq!(snapshot.summary.total_servers, 4);
            assert_eq!(snapshot.summary.commit_server_count, 2);
            assert_eq!(snapshot.groups.len(), 2);

            let group_ids: Vec<(&str, &str)> = snapshot
                .groups
                .iter()
                .map(|group| (group.commit_group.as_str(), group.server_id.as_str()))
                .collect();
            assert_eq!(
                group_ids,
                vec![
                    ("p4-commit-01", "p4-commit-01"),
                    ("p4-commit-02", "p4-commit-02"),
                ]
            );
            for group in &snapshot.groups {
                assert_eq!(group.member_count, 1);
                assert_eq!(group.members[0].id, "shared-edge");
                assert_eq!(group.members[0].commit_group, group.commit_group);
            }

            let identities: Vec<(&str, &str)> = snapshot
                .servers
                .iter()
                .map(|node| (node.commit_group.as_str(), node.server_id.as_str()))
                .collect();
            assert_eq!(
                identities,
                vec![
                    ("p4-commit-01", "p4-commit-01"),
                    ("p4-commit-01", "shared-edge"),
                    ("p4-commit-02", "p4-commit-02"),
                    ("p4-commit-02", "shared-edge"),
                ]
            );

            // Real versions come from `p4 -ztag info` on each port; neither
            // `"primary"` ids nor `"unknown"` versions remain.
            let version_of = |id: &str| {
                snapshot
                    .servers
                    .iter()
                    .find(|node| node.id == id)
                    .expect("server")
                    .version
                    .clone()
            };
            assert_eq!(
                version_of("p4-commit-01"),
                "P4D/LINUX26X86_64/2025.2/2714820 (2025/11/12)"
            );
            assert_eq!(
                version_of("p4-commit-02"),
                "P4D/LINUX26X86_64/2026.1/2800000 (2026/05/01)"
            );
            // Commit server nodes never report `"unknown"`; `"primary"` only
            // appears when `info` succeeds without a `serverID`, which is not
            // the case here.
            assert!(snapshot
                .servers
                .iter()
                .filter(|node| node.role.is_commit_root())
                .all(|node| node.version != "unknown"));
            assert!(snapshot.servers.iter().all(|node| node.id != "primary"));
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

        /// Empty `p4 -ztag servers` output with explicit ports: the info
        /// fallback identifies each connection by its port string (not a
        /// colliding `"primary"`), so both commit servers survive and match
        /// the `commitServer` attribution used by the list endpoints.
        #[tokio::test]
        async fn get_topology_info_fallback_uses_port_strings_for_explicit_ports() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "servers-empty-ports",
                r#"case "$*" in
*servers*)
  exit 0
  ;;
*info*)
  printf '%s\n' '... serverAddress ssl:p4.example.com:1666' '... serverVersion P4D/LINUX26X86_64/2026.2'
  ;;
esac"#,
            );
            let snapshot = multi_commit_client(binary)
                .get_topology()
                .await
                .expect("topology");

            let ids: Vec<&str> = snapshot
                .servers
                .iter()
                .map(|node| node.id.as_str())
                .collect();
            assert_eq!(ids, vec!["ssl:p4a:1666", "ssl:p4b:1666"]);
            let groups: Vec<&str> = snapshot
                .groups
                .iter()
                .map(|group| group.commit_group.as_str())
                .collect();
            assert_eq!(groups, vec!["ssl:p4a:1666", "ssl:p4b:1666"]);
        }

        /// Overlapping `p4 -ztag servers` output across ports: port p4a
        /// reports the full topology (both commit servers) but its `p4 -ztag
        /// info` only enriches p4-commit-01, while port p4b enriches
        /// p4-commit-02. Duplicate `(commitGroup, serverId)` entries must be
        /// *merged*, not dropped, so p4-commit-02 keeps the real `P4D/...`
        /// version from port p4b's enrichment instead of the unenriched
        /// `"unknown"` version reported by p4a.
        #[tokio::test]
        async fn get_topology_merges_overlapping_server_lists_and_keeps_enriched_versions() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "servers-overlapping-versions",
                r#"case "$*" in
*"-ztag servers"*)
  case "$*" in
  *p4a*)
    printf '%s\n' \
      '... ServerID p4-commit-01' \
      '... Type commit' \
      '... Address ssl:p4a.example.com:1666' \
      '' \
      '... ServerID p4-commit-02' \
      '... Type commit' \
      '... Address ssl:p4b.example.com:1666' \
      '' ;;
  *)
    printf '%s\n' \
      '... ServerID p4-commit-02' \
      '... Type commit' \
      '... Address ssl:p4b.example.com:1666' \
      '' ;;
  esac ;;
*"-ztag info"*)
  case "$*" in
  *p4a*)
    printf '%s\n' \
      '... serverID p4-commit-01' \
      '... serverVersion P4D/LINUX26X86_64/2025.2/2714820 (2025/11/12)' ;;
  *)
    printf '%s\n' \
      '... serverID p4-commit-02' \
      '... serverVersion P4D/LINUX26X86_64/2026.1/2800000 (2026/05/01)' ;;
  esac ;;
esac"#,
            );
            let snapshot = multi_commit_client(binary)
                .get_topology()
                .await
                .expect("topology");

            // Exactly two servers: the overlapping p4-commit-02 records were
            // merged into one, not duplicated or dropped.
            assert_eq!(snapshot.summary.total_servers, 2);
            let version_of = |id: &str| {
                snapshot
                    .servers
                    .iter()
                    .find(|node| node.id == id)
                    .expect("server")
                    .version
                    .clone()
            };
            // p4-commit-02 was only enriched from port p4b's `p4 info`, and
            // the merge kept that real version over p4a's "unknown" one.
            assert_eq!(
                version_of("p4-commit-01"),
                "P4D/LINUX26X86_64/2025.2/2714820 (2025/11/12)"
            );
            assert_eq!(
                version_of("p4-commit-02"),
                "P4D/LINUX26X86_64/2026.1/2800000 (2026/05/01)"
            );
            assert!(snapshot
                .servers
                .iter()
                .all(|node| node.version != "unknown"));
        }

        /// Multi-hop duplicate `ServerID`s (`p4-commit-02 <- shared-edge <-
        /// shared-replica`): each port's list is stamped per port before
        /// merging, so the 2-hop replica resolves through its own commit
        /// group's `shared-edge` and is never misassigned to (and collapsed
        /// with) p4-commit-01's identically named edge.
        #[tokio::test]
        async fn get_topology_stamps_groups_per_port_for_multi_hop_duplicates() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "servers-multihop-duplicates",
                r#"case "$*" in
*"-ztag servers"*)
  case "$*" in
  *p4a*)
    printf '%s\n' \
      '... ServerID p4-commit-01' \
      '... Type commit' \
      '... Address ssl:p4a.example.com:1666' \
      '' \
      '... ServerID shared-edge' \
      '... Type edge' \
      '... Address ssl:edge-a.example.com:1666' \
      '... ReplicatingFrom p4-commit-01' \
      '' ;;
  *)
    printf '%s\n' \
      '... ServerID p4-commit-02' \
      '... Type commit' \
      '... Address ssl:p4b.example.com:1666' \
      '' \
      '... ServerID shared-edge' \
      '... Type edge' \
      '... Address ssl:edge-b.example.com:1666' \
      '... ReplicatingFrom p4-commit-02' \
      '' \
      '... ServerID shared-replica' \
      '... Type forward' \
      '... Address ssl:rep-b.example.com:1666' \
      '... ReplicatingFrom shared-edge' \
      '' ;;
  esac ;;
*"-ztag info"*)
  case "$*" in
  *p4a*)
    printf '%s\n' \
      '... serverID p4-commit-01' \
      '... serverVersion P4D/LINUX26X86_64/2025.2' ;;
  *)
    printf '%s\n' \
      '... serverID p4-commit-02' \
      '... serverVersion P4D/LINUX26X86_64/2026.1' ;;
  esac ;;
esac"#,
            );
            let snapshot = multi_commit_client(binary)
                .get_topology()
                .await
                .expect("topology");

            // All five servers survive with distinct composite identities.
            assert_eq!(snapshot.summary.total_servers, 5);
            assert_eq!(snapshot.groups.len(), 2);

            let identities: Vec<(&str, &str)> = snapshot
                .servers
                .iter()
                .map(|node| (node.commit_group.as_str(), node.id.as_str()))
                .collect();
            assert_eq!(
                identities,
                vec![
                    ("p4-commit-01", "p4-commit-01"),
                    ("p4-commit-01", "shared-edge"),
                    ("p4-commit-02", "p4-commit-02"),
                    ("p4-commit-02", "shared-edge"),
                    // The 2-hop replica stayed in p4-commit-02's group.
                    ("p4-commit-02", "shared-replica"),
                ]
            );

            let group2 = snapshot
                .groups
                .iter()
                .find(|group| group.commit_group == "p4-commit-02")
                .expect("p4-commit-02 group");
            let member_ids: Vec<&str> = group2.members.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(member_ids, vec!["shared-edge", "shared-replica"]);
        }

        /// Verifies `list_changes` shells out to `p4 -ztag changes -l -m <limit>
        /// [//<depot>/...]` and parses the changelist records it emits, including
        /// the unfiltered path, empty-depot skipping, and input validation.
        /// The `depots` probe answers the depot-host check that guards
        /// depot-filtered queries.
        #[tokio::test]
        async fn list_changes_runs_ztag_changes_with_limit_and_depot_filter() {
            let _guard = fake_p4_script_lock().lock().await;
            let args_file = std::env::temp_dir().join("p4hub-fake-p4-changes-args.txt");
            let _ = std::fs::remove_file(&args_file);
            // Quoted so temp paths with spaces cannot break the shell command.
            let args_path = args_file.to_string_lossy();
            let binary = write_fake_p4(
                "changes-args",
                &format!(
                    r#"case "$*" in
*changes*) printf '%s\n' "$*" >> '{args_path}'
  printf '%s\n' \
    '... change 48231' \
    '... time 1740086400' \
    '... user alice' \
    '... client game_ws' \
    '... status submitted' \
    '... desc Added terrain.' ;;
*info*) printf '%s\n' '... serverID commit-primary' ;;
*depots*) printf '%s\n' '... name game' '... type stream' '... map game/...' ;;
esac"#
                ),
            );
            let client = client_with(binary);

            let changes = client
                .list_changes(50, Some("//game"), None)
                .await
                .expect("changes");
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].change, 48231);
            assert_eq!(changes[0].description, "Added terrain.");
            // A single (implicit) connection is attributed to its ServerID.
            assert_eq!(changes[0].commit_server, "commit-primary");

            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            assert_eq!(args.trim(), "-ztag changes -l -m 50 //game/...");

            // Unfiltered call: no file spec argument at all.
            let _ = std::fs::remove_file(&args_file);
            client
                .list_changes(25, None, None)
                .await
                .expect("unfiltered changes");
            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            assert_eq!(args.trim(), "-ztag changes -l -m 25");

            // Empty / slash-only filters normalize to nothing: the invalid
            // `///...` spec must never reach p4.
            let _ = std::fs::remove_file(&args_file);
            client
                .list_changes(10, Some("//"), None)
                .await
                .expect("empty depot filter");
            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            assert_eq!(args.trim(), "-ztag changes -l -m 10");

            // Invalid input is rejected before p4 is invoked.
            assert!(matches!(
                client.list_changes(0, None, None).await,
                Err(P4Error::InvalidInput(_))
            ));
            assert!(matches!(
                client.list_changes(10, Some("bad@name"), None).await,
                Err(P4Error::InvalidInput(_))
            ));
            assert!(matches!(
                client.list_changes(10, Some("depot#1"), None).await,
                Err(P4Error::InvalidInput(_))
            ));

            let _ = std::fs::remove_file(&args_file);
        }

        /// `p4` stub modelling a two-commit-server deployment: every connection
        /// reports its own `ServerID` through `p4 -ztag info` and its own depots,
        /// streams, and changelists.
        fn write_multi_commit_p4(name: &str) -> String {
            write_fake_p4(
                name,
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s
' '... serverID commit-a' ;;
  *) printf '%s
' '... serverID commit-b' ;;
  esac
  ;;
*depots*)
  case "$*" in
  *p4a*) printf '%s
' '... name game' '... type stream' '... map game/...' ;;
  *) printf '%s
' '... name tools' '... type spec' '... map tools/...' ;;
  esac
  ;;
*streams*)
  case "$*" in
  *p4a*) printf '%s
'     '... Stream //game/main' '... Type mainline' '... Depot game'     '... Stream //game/dev' '... Type development' '... Depot game' ;;
  *) printf '%s
' '... Stream //tools/main' '... Type mainline' '... Depot tools' ;;
  esac
  ;;
*changes*)
  case "$*" in
  *p4a*) printf '%s
'     '... change 48100' '... time 1740000000' '... user alice' '... status submitted'     '... desc US west terrain' ;;
  *) printf '%s
'     '... change 48200' '... time 1739500000' '... user franz' '... status submitted'     '... desc EU tools'     '... change 48000' '... time 1739000000' '... user lara' '... status pending'     '... desc EU spec' ;;
  esac
  ;;
*users*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... User alice' '... email alice@example.com' '... FullName Alice Anderson' \
    '... Update 1740000000' '... Access 1740086400' '... AccessCount 4521' \
    '... Type regular' '... AuthMethod perforce' \
    '... User build-service' '... Update 1736480000' '... Access 1740000000' \
    '... AccessCount 12' '... Type service' '... AuthMethod none' ;;
  *) printf '%s\n' \
    '... User franz' '... email franz@example.com' '... FullName Franz Huber' \
    '... Update 1739500000' '... Access 1740000000' '... AccessCount 812' \
    '... Type regular' '... AuthMethod ldap' ;;
  esac
  ;;
*clients*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... client alice_game_ws' '... Owner alice' '... Host alice-workstation' \
    '... Description Alice game workspace' '... Root /home/alice/game' \
    '... Options noallwrite noclobber nocompress unlocked nomodtime normdir' \
    '... SubmitOptions submitunchanged' '... LineEnd local' '... Type writeable' \
    '... Update 1740000000' '... Access 1740086400' '... StreamAtChange 48100' \
    '... Stream //game/main' '... Backup enable' '... ServerID commit-a' \
    '... client ci_build_ws' '... Owner build-service' '... Description CI build workspace' \
    '... Options nocompress unlocked' '... SubmitOptions submitunchanged+flush' '... LineEnd local' \
    '... Update 1736480000' '... Access 1740000000' ;;
  *) printf '%s\n' \
    '... client franz_tools_ws' '... Owner franz' '... Host franz-mbp' \
    '... Description Franz tools workspace' '... Root /Users/franz/tools' \
    '... Options noallwrite noclobber nocompress unlocked nomodtime normdir' \
    '... SubmitOptions submitunchanged' '... LineEnd local' '... Type writeable' \
    '... Update 1739500000' '... Access 1740000000' \
    '... Stream //tools/main' '... ServerID commit-b' ;;
  esac
  ;;
*groups*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... group gamedevs' '... maxResults 50000' '... maxScanRows 1000' \
    '... maxLockTime 120' '... maxOpenFiles 100' '... timeout 300' \
    '... passwordTimeout 0' '... isSubGroup false' '... isOwner true' \
    '... isUser false' '... maxMemory 0' ;;
  *) printf '%s\n' \
    '... group tools-team' '... maxResults 50000' '... maxScanRows 1000' \
    '... maxLockTime 120' '... maxOpenFiles 100' '... timeout 300' \
    '... passwordTimeout 0' '... isSubGroup false' '... isOwner false' \
    '... isUser false' '... user franz' ;;
  esac
  ;;
esac"#,
            )
        }

        fn multi_commit_client(binary: String) -> CliP4Client {
            CliP4Client {
                p4_binary: binary,
                p4_ports: vec!["ssl:p4a:1666".into(), "ssl:p4b:1666".into()],
                p4_user: None,
            }
        }

        /// Normalizes a raw `commitServer` filter the same way the REST and MCP
        /// surfaces do.
        fn filters(raw: &str) -> Vec<String> {
            normalize_commit_server_filter(Some(raw)).unwrap_or_default()
        }

        /// Depots and streams are read from every configured commit server, each
        /// tagged with the `ServerID` of the connection it came from.
        #[tokio::test]
        async fn depots_and_streams_fan_out_across_configured_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_multi_commit_p4("multi-commit-list"));

            let depots = client.list_depots(None).await.expect("depots");
            let depots: Vec<(&str, &str)> = depots
                .iter()
                .map(|depot| (depot.name.as_str(), depot.commit_server.as_str()))
                .collect();
            assert_eq!(
                depots,
                vec![("//game", "commit-a"), ("//tools", "commit-b"),]
            );

            let streams = client.list_streams(None, None).await.expect("streams");
            let streams: Vec<(&str, &str)> = streams
                .iter()
                .map(|stream| (stream.stream.as_str(), stream.commit_server.as_str()))
                .collect();
            assert_eq!(
                streams,
                vec![
                    ("//game/main", "commit-a"),
                    ("//game/dev", "commit-a"),
                    ("//tools/main", "commit-b"),
                ]
            );

            // The depot filter still applies on top of the per-server fan-out.
            let streams = client
                .list_streams(Some("//tools"), None)
                .await
                .expect("filtered streams");
            assert_eq!(streams.len(), 1);
            assert_eq!(streams[0].commit_server, "commit-b");
        }

        /// `commitServer` filters narrow the fan-out to the requested commit
        /// servers; unknown identifiers simply match nothing.
        #[tokio::test]
        async fn list_calls_filter_by_commit_server() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_multi_commit_p4("multi-commit-filter"));

            let depots = client
                .list_depots(Some(&filters("commit-b")))
                .await
                .expect("filtered depots");
            assert_eq!(depots.len(), 1);
            assert_eq!(depot_names(&depots), vec!["//tools"]);

            let streams = client
                .list_streams(None, Some(&filters(" commit-a , commit-b ")))
                .await
                .expect("both commit servers");
            assert_eq!(streams.len(), 3);

            let changes = client
                .list_changes(50, None, Some(&filters("commit-a")))
                .await
                .expect("filtered changes");
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].change, 48100);
            assert_eq!(changes[0].commit_server, "commit-a");

            // `None` means "no filter"; an empty filter list matches nothing,
            // and an unknown commit server matches nothing either.
            assert_eq!(client.list_depots(None).await.unwrap().len(), 2);
            assert!(client
                .list_depots(Some(&[]))
                .await
                .expect("no matching commit server")
                .is_empty());
            assert!(client
                .list_depots(Some(&filters("commit-zzz")))
                .await
                .expect("unknown commit server")
                .is_empty());
        }

        /// `list_users` shells out to `p4 -ztag users` on every configured
        /// commit server, tagging each user with the `ServerID` of the
        /// connection it came from, preserving the full field set, and
        /// honoring `commitServer` filters.
        #[tokio::test]
        async fn list_users_fans_out_across_configured_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_multi_commit_p4("multi-commit-users"));

            let users = client.list_users(None).await.expect("users");
            let users: Vec<(&str, &str)> = users
                .iter()
                .map(|user| (user.user.as_str(), user.commit_server.as_str()))
                .collect();
            // Results are re-ordered by configured port index, so commit-a's
            // users always precede commit-b's regardless of completion order.
            assert_eq!(
                users,
                vec![
                    ("alice", "commit-a"),
                    ("build-service", "commit-a"),
                    ("franz", "commit-b"),
                ]
            );

            // The complete `p4 -ztag users` field set survives parsing.
            let alice = client
                .list_users(None)
                .await
                .expect("users")
                .into_iter()
                .find(|user| user.user == "alice")
                .expect("alice");
            assert_eq!(alice.email.as_deref(), Some("alice@example.com"));
            assert_eq!(alice.full_name.as_deref(), Some("Alice Anderson"));
            assert_eq!(alice.update, Some(1_740_000_000));
            assert_eq!(alice.access, Some(1_740_086_400));
            assert_eq!(alice.access_count, Some(4_521));
            assert_eq!(alice.user_type.as_deref(), Some("regular"));
            assert_eq!(alice.auth_method.as_deref(), Some("perforce"));
            // Composite commit-server identity is stamped per connection.
            assert_eq!(alice.commit_group, "commit-a");
            assert_eq!(alice.server_id, "commit-a");

            // Optional fields service accounts omit stay `None`.
            let service = client
                .list_users(None)
                .await
                .expect("users")
                .into_iter()
                .find(|user| user.user == "build-service")
                .expect("build-service");
            assert_eq!(service.email, None);
            assert_eq!(service.full_name, None);
            assert_eq!(service.user_type.as_deref(), Some("service"));
            assert_eq!(service.auth_method.as_deref(), Some("none"));

            // `commitServer` filters narrow the fan-out; an empty filter list
            // and unknown identifiers match nothing.
            let filtered = client
                .list_users(Some(&filters("commit-b")))
                .await
                .expect("filtered users");
            let names: Vec<&str> = filtered.iter().map(|user| user.user.as_str()).collect();
            assert_eq!(names, vec!["franz"]);
            assert!(client.list_users(Some(&[])).await.unwrap().is_empty());
            assert!(client
                .list_users(Some(&filters("commit-zzz")))
                .await
                .unwrap()
                .is_empty());
        }

        /// A commit server that denies `p4 users` (protected installation,
        /// non-admin connection) must not fail the whole request: the other
        /// commit servers' users are still returned.
        #[tokio::test]
        async fn list_users_skips_servers_that_deny_the_command() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "users-denied",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*users*)
  case "$*" in
  *p4a*) printf '%s\n' '... User alice' '... email alice@example.com' ;;
  *) echo 'User not authorized to run this command.' >&2; exit 1 ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let users = client.list_users(None).await.expect("users");
            let users: Vec<&str> = users.iter().map(|user| user.user.as_str()).collect();
            assert_eq!(users, vec!["alice"]);
        }

        /// `list_clients` shells out to `p4 -ztag clients` on every configured
        /// commit server, tagging each workspace with the `ServerID` of the
        /// connection it came from, preserving the full field set, and
        /// honoring `commitServer` filters.
        #[tokio::test]
        async fn list_clients_fans_out_across_configured_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_multi_commit_p4("multi-commit-clients"));

            let clients = client.list_clients(None).await.expect("clients");
            let clients: Vec<(&str, &str)> = clients
                .iter()
                .map(|workspace| (workspace.client.as_str(), workspace.commit_server.as_str()))
                .collect();
            // Results are re-ordered by configured port index, so commit-a's
            // workspaces always precede commit-b's regardless of completion
            // order.
            assert_eq!(
                clients,
                vec![
                    ("alice_game_ws", "commit-a"),
                    ("ci_build_ws", "commit-a"),
                    ("franz_tools_ws", "commit-b"),
                ]
            );

            // The complete `p4 -ztag clients` field set survives parsing.
            let alice = client
                .list_clients(None)
                .await
                .expect("clients")
                .into_iter()
                .find(|workspace| workspace.client == "alice_game_ws")
                .expect("alice_game_ws");
            assert_eq!(alice.owner, "alice");
            assert_eq!(alice.host.as_deref(), Some("alice-workstation"));
            assert_eq!(alice.root.as_deref(), Some("/home/alice/game"));
            assert_eq!(alice.stream.as_deref(), Some("//game/main"));
            assert_eq!(alice.description, "Alice game workspace");
            assert_eq!(
                alice.options.as_deref(),
                Some("noallwrite noclobber nocompress unlocked nomodtime normdir")
            );
            assert_eq!(alice.submit_options.as_deref(), Some("submitunchanged"));
            assert_eq!(alice.line_end.as_deref(), Some("local"));
            assert_eq!(alice.client_type.as_deref(), Some("writeable"));
            assert_eq!(alice.stream_at_change, Some(48_100));
            assert_eq!(alice.backup.as_deref(), Some("enable"));
            // The client-bound `ServerID` is distinct from the reporting
            // commit server attribution stamped below.
            assert_eq!(alice.client_server_id.as_deref(), Some("commit-a"));
            assert_eq!(alice.update, Some(1_740_000_000));
            assert_eq!(alice.access, Some(1_740_086_400));
            // Composite commit-server identity is stamped per connection.
            assert_eq!(alice.commit_group, "commit-a");
            assert_eq!(alice.server_id, "commit-a");

            // Optional fields CI/service workspaces omit stay `None`.
            let ci = client
                .list_clients(None)
                .await
                .expect("clients")
                .into_iter()
                .find(|workspace| workspace.client == "ci_build_ws")
                .expect("ci_build_ws");
            assert_eq!(ci.host, None);
            assert_eq!(ci.root, None);
            assert_eq!(ci.stream, None);
            assert_eq!(ci.description, "CI build workspace");
            assert_eq!(ci.options.as_deref(), Some("nocompress unlocked"));
            assert_eq!(ci.submit_options.as_deref(), Some("submitunchanged+flush"));
            assert_eq!(ci.line_end.as_deref(), Some("local"));
            assert_eq!(ci.client_type, None);
            assert_eq!(ci.stream_at_change, None);
            assert_eq!(ci.backup, None);
            assert_eq!(ci.client_server_id, None);

            // `commitServer` filters narrow the fan-out; an empty filter list
            // and unknown identifiers match nothing.
            let filtered = client
                .list_clients(Some(&filters("commit-b")))
                .await
                .expect("filtered clients");
            let names: Vec<&str> = filtered
                .iter()
                .map(|workspace| workspace.client.as_str())
                .collect();
            assert_eq!(names, vec!["franz_tools_ws"]);
            assert!(client.list_clients(Some(&[])).await.unwrap().is_empty());
            assert!(client
                .list_clients(Some(&filters("commit-zzz")))
                .await
                .unwrap()
                .is_empty());
        }

        /// `list_groups` shells out to `p4 -ztag groups` on every configured
        /// commit server, tagging each group with the `ServerID` of the
        /// connection it came from, preserving the full field set, and
        /// honoring `commitServer` filters.
        #[tokio::test]
        async fn list_groups_fans_out_across_configured_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_multi_commit_p4("multi-commit-groups"));

            let groups = client.list_groups(None).await.expect("groups");
            let attributed: Vec<(&str, &str)> = groups
                .iter()
                .map(|group| (group.group.as_str(), group.commit_server.as_str()))
                .collect();
            // Results are re-ordered by configured port index, so commit-a's
            // groups always precede commit-b's regardless of completion order.
            assert_eq!(
                attributed,
                vec![("gamedevs", "commit-a"), ("tools-team", "commit-b")]
            );

            // The complete `p4 -ztag groups` field set survives parsing.
            let gamedevs = &groups[0];
            assert_eq!(gamedevs.max_results, Some(50_000));
            assert_eq!(gamedevs.max_scan_rows, Some(1_000));
            assert_eq!(gamedevs.max_lock_time, Some(120));
            assert_eq!(gamedevs.max_open_files, Some(100));
            assert_eq!(gamedevs.timeout, Some(300));
            assert_eq!(gamedevs.password_timeout, Some(0));
            assert_eq!(gamedevs.is_sub_group, Some(false));
            assert_eq!(gamedevs.is_owner, Some(true));
            assert_eq!(gamedevs.is_user, Some(false));
            assert_eq!(gamedevs.max_memory, Some(0));
            assert_eq!(gamedevs.user, None);
            // Composite commit-server identity is stamped per connection.
            assert_eq!(gamedevs.commit_group, "commit-a");
            assert_eq!(gamedevs.server_id, "commit-a");

            // `commitServer` filters narrow the fan-out; an empty filter list
            // and unknown identifiers match nothing.
            let filtered = client
                .list_groups(Some(&filters("commit-b")))
                .await
                .expect("filtered groups");
            let names: Vec<&str> = filtered.iter().map(|group| group.group.as_str()).collect();
            assert_eq!(names, vec!["tools-team"]);
            // Optional tags only some servers report parse when present.
            assert_eq!(filtered[0].user.as_deref(), Some("franz"));
            assert_eq!(filtered[0].max_memory, None);
            assert!(client.list_groups(Some(&[])).await.unwrap().is_empty());
            assert!(client
                .list_groups(Some(&filters("commit-zzz")))
                .await
                .unwrap()
                .is_empty());
        }

        /// A commit server that denies `p4 clients` with a permission error
        /// (protected installation, `super`/`admin`-only restriction) must
        /// not fail the whole request while other servers succeed: the other
        /// commit servers' workspaces are still returned.
        #[tokio::test]
        async fn list_clients_skips_servers_that_deny_the_command() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "clients-denied",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*clients*)
  case "$*" in
  *p4a*) printf '%s\n' '... client alice_game_ws' '... Owner alice' ;;
  *) echo 'Client not authorized to run this command.' >&2; exit 1 ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let clients = client.list_clients(None).await.expect("clients");
            let names: Vec<&str> = clients
                .iter()
                .map(|workspace| workspace.client.as_str())
                .collect();
            assert_eq!(names, vec!["alice_game_ws"]);
        }

        /// A fleet-wide permission denial (every selected commit server
        /// refuses `p4 clients`) must fail the request instead of reporting a
        /// misleading empty workspace list.
        #[tokio::test]
        async fn list_clients_fails_when_every_server_denies_the_command() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "clients-all-denied",
                r#"case "$*" in
*"-ztag info"*)
  printf '%s\n' '... serverID commit-a'
  ;;
*clients*)
  echo 'Client not authorized to run this command.' >&2
  exit 1
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let err = client.list_clients(None).await.expect_err("all-denied");
            assert!(
                err.to_string()
                    .contains("denied by every selected commit server"),
                "unexpected error: {err}"
            );
        }

        /// A non-permission failure (unreachable `p4d`, connection refused)
        /// must propagate to the caller instead of being silently masked as
        /// an empty result and cached.
        #[tokio::test]
        async fn list_clients_propagates_non_permission_failures() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "clients-unreachable",
                r#"case "$*" in
*"-ztag info"*)
  printf '%s\n' '... serverID commit-a'
  ;;
*clients*)
  echo 'Connect to server failed; check P4PORT configuration.' >&2
  exit 1
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let err = client
                .list_clients(None)
                .await
                .expect_err("unreachable servers");
            assert!(
                err.to_string().contains("Connect to server failed"),
                "unexpected error: {err}"
            );
            assert!(
                err.to_string().contains("commit-a") || err.to_string().contains("commit-b"),
                "error should name the failing commit server: {err}"
            );
        }

        /// A commit server that denies `p4 groups` (protected installation,
        /// non-super/admin connection) must not fail the whole request: the
        /// other commit servers' groups are still returned.
        #[tokio::test]
        async fn list_groups_skips_servers_that_deny_the_command() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "groups-denied",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*groups*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... group gamedevs' '... maxResults 50000' '... isSubGroup false' \
    '... isOwner true' '... isUser false' ;;
  *) echo 'User not authorized to run this command.' >&2; exit 1 ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let groups = client.list_groups(None).await.expect("groups");
            let names: Vec<&str> = groups.iter().map(|group| group.group.as_str()).collect();
            assert_eq!(names, vec!["gamedevs"]);
        }

        /// Changelists from independent commit servers are merged newest-first
        /// and only then truncated to `limit`.
        #[tokio::test]
        async fn list_changes_merges_commit_servers_newest_first() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_multi_commit_p4("multi-commit-changes"));

            let changes = client.list_changes(50, None, None).await.expect("changes");
            let changes: Vec<(u64, &str)> = changes
                .iter()
                .map(|change| (change.change, change.commit_server.as_str()))
                .collect();
            // 1740000000 (commit-a) > 1739500000 (commit-b) > 1739000000, so the
            // per-server ordering is re-sorted across servers.
            assert_eq!(
                changes,
                vec![
                    (48100, "commit-a"),
                    (48200, "commit-b"),
                    (48000, "commit-b")
                ]
            );

            let limited = client
                .list_changes(2, None, None)
                .await
                .expect("limited changes");
            let numbers: Vec<u64> = limited.iter().map(|change| change.change).collect();
            assert_eq!(numbers, vec![48100, 48200]);
        }

        /// A failing `p4 -ztag info` probe (unreachable server, auth/trust
        /// failure, or non-runnable binary) must propagate to the caller
        /// instead of turning `?commitServer=`-filtered list calls into
        /// silently empty `200 OK []` results.
        #[tokio::test]
        async fn list_calls_propagate_info_probe_failures() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "info-fails",
                r#"case "$*" in
*"-ztag info"*)
  echo 'P4PASSWD: invalid or unset' >&2
  exit 1
  ;;
esac
exit 0"#,
            );
            let client = multi_commit_client(binary.clone());

            assert!(matches!(
                client.list_depots(None).await,
                Err(P4Error::CommandFailed(_))
            ));
            assert!(matches!(
                client.list_depots(Some(&filters("commit-a"))).await,
                Err(P4Error::CommandFailed(_))
            ));
            assert!(matches!(
                client.list_streams(None, None).await,
                Err(P4Error::CommandFailed(_))
            ));
            assert!(matches!(
                client.list_changes(50, None, None).await,
                Err(P4Error::CommandFailed(_))
            ));

            // A single (implicit default) connection propagates the same way.
            let client = client_with(binary);
            assert!(matches!(
                client.list_depots(None).await,
                Err(P4Error::CommandFailed(_))
            ));
        }

        /// When `p4 -ztag info` succeeds but reports no `serverID`, attribution
        /// falls back to the configured port string (or `"primary"` for the
        /// implicit default connection), and filters match that fallback.
        #[tokio::test]
        async fn missing_server_id_falls_back_to_port_string() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "info-no-server-id",
                r#"case "$*" in
*"-ztag info"*)
  printf '%s\n' '... serverVersion P4D/LINUX26X86_64/2026.2' '... serverAddress ssl:p4.example.com:1666' ;;
*depots*)
  printf '%s\n' '... name game' '... type stream' '... map game/...' ;;
esac"#,
            );

            // Explicit ports: the port strings are the stable identifiers.
            let client = multi_commit_client(binary.clone());
            let depots = client.list_depots(None).await.expect("depots");
            let attributed: Vec<(&str, &str)> = depots
                .iter()
                .map(|depot| (depot.name.as_str(), depot.commit_server.as_str()))
                .collect();
            assert_eq!(
                attributed,
                vec![("//game", "ssl:p4a:1666"), ("//game", "ssl:p4b:1666"),]
            );
            let filtered = client
                .list_depots(Some(&filters("ssl:p4a:1666")))
                .await
                .expect("port-string filter");
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].commit_server, "ssl:p4a:1666");

            // Implicit default connection with no reported serverID.
            let client = client_with(binary);
            let depots = client.list_depots(None).await.expect("depots");
            assert_eq!(depots.len(), 1);
            assert_eq!(depots[0].commit_server, "primary");
        }

        /// Two `P4PORT` entries that resolve to the same `ServerID` describe
        /// one commit server and are queried exactly once.
        #[tokio::test]
        async fn duplicate_server_ids_are_queried_once() {
            let _guard = fake_p4_script_lock().lock().await;
            let args_file = std::env::temp_dir().join("p4hub-fake-p4-dup-id-args.txt");
            let _ = std::fs::remove_file(&args_file);
            let args_path = args_file.to_string_lossy();
            let binary = write_fake_p4(
                "dup-server-id",
                &format!(
                    r#"printf '%s\n' "$*" >> '{args_path}'
case "$*" in
*"-ztag info"*) printf '%s\n' '... serverID commit-a' ;;
*depots*) printf '%s\n' '... name game' '... type stream' '... map game/...' ;;
esac"#
                ),
            );
            let client = multi_commit_client(binary);

            let depots = client.list_depots(None).await.expect("depots");
            assert_eq!(depot_names(&depots), vec!["//game"]);
            assert_eq!(depots[0].commit_server, "commit-a");

            // Both ports are probed, but `depots` runs only for the single
            // resolved target.
            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            let depots_calls = args.lines().filter(|line| line.contains("depots")).count();
            assert_eq!(
                depots_calls, 1,
                "duplicate ServerIDs must be queried once: {args}"
            );

            let _ = std::fs::remove_file(&args_file);
        }

        /// Two commit servers may legitimately report the same depot name or
        /// the same changelist number (their counters are independent); both
        /// entries must survive the merge, and `commitServer` filters accept
        /// the `p4 -ztag info` server name as well as the `ServerID`.
        #[tokio::test]
        async fn overlapping_depots_and_colliding_change_numbers_are_preserved() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "overlapping-commit-servers",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' '... serverName p4-commit-01' ;;
  *) printf '%s\n' '... serverID commit-b' '... serverName p4-commit-02' ;;
  esac ;;
*depots*)
  case "$*" in
  *p4a*) printf '%s\n' '... name game' '... type stream' '... map game/...' ;;
  *) printf '%s\n' '... name game' '... type stream' '... map game/...' '... name tools' '... type spec' '... map tools/...' ;;
  esac ;;
*changes*)
  case "$*" in
  *p4a*) printf '%s\n' '... change 48100' '... time 1740000000' '... user alice' '... status submitted' ;;
  *) printf '%s\n' '... change 48100' '... time 1739000000' '... user franz' '... status submitted' ;;
  esac ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            // Both servers report a depot named `game`; both entries survive.
            let depots = client.list_depots(None).await.expect("depots");
            let attributed: Vec<(&str, &str)> = depots
                .iter()
                .map(|depot| (depot.name.as_str(), depot.commit_server.as_str()))
                .collect();
            assert_eq!(
                attributed,
                vec![
                    ("//game", "commit-a"),
                    ("//game", "commit-b"),
                    ("//tools", "commit-b"),
                ]
            );

            // Both servers report changelist 48100; both entries survive and
            // stay sorted newest-first by time.
            let changes = client.list_changes(50, None, None).await.expect("changes");
            let merged: Vec<(u64, &str)> = changes
                .iter()
                .map(|change| (change.change, change.commit_server.as_str()))
                .collect();
            assert_eq!(merged, vec![(48100, "commit-a"), (48100, "commit-b")]);

            // The depot-host guard skips servers without the depot: only
            // commit-b hosts `tools`, so only it is queried for changes.
            let changes = client
                .list_changes(50, Some("//tools"), None)
                .await
                .expect("tools changes");
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].commit_server, "commit-b");

            // Filters match the `p4 -ztag info` server name, not just the
            // ServerID.
            let depots = client
                .list_depots(Some(&filters("p4-commit-02")))
                .await
                .expect("server name filter");
            assert_eq!(depot_names(&depots), vec!["//game", "//tools"]);
            let depots = client
                .list_depots(Some(&filters("p4-commit-01")))
                .await
                .expect("server name filter");
            assert_eq!(depot_names(&depots), vec!["//game"]);
        }

        /// `p4` stub modelling a two-commit-server deployment with stream
        /// spec histories: commit-a hosts `//game/main` and `//game/dev`,
        /// commit-b hosts `//tools/main`. Streams a server does not host
        /// produce the same `doesn't exist` error a real p4d reports.
        fn write_streamlog_p4(name: &str) -> String {
            write_fake_p4(
                name,
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*streams*)
  case "$*" in
  *p4a*) printf '%s\n' '... Stream //game/main' '... Type mainline' '... Depot game' '... Stream //game/dev' '... Type development' '... Depot game' ;;
  *) printf '%s\n' '... Stream //tools/main' '... Type mainline' '... Depot tools' ;;
  esac
  ;;
*streamlog*)
  case "$*" in
  *p4a*)
    case "$*" in
    *"//game/main"*) printf '%s\n' \
      '... stream //game/main' \
      '... change0 48100' '... action0 edit' '... time0 1740000000' \
      '... user0 alice' '... client0 alice_game_ws' '... associatedChange0 48100' \
      '... desc0 Locked Options after the milestone freeze.' \
      '... change1 46000' '... action1 add' '... time1 1700000000' \
      '... user1 init' '... associatedChange1 46000' \
      '... desc1 Stream //game/main saved.' ;;
    *"//game/dev"*) printf '%s\n' \
      '... stream //game/dev' \
      '... change0 48020' '... action0 edit' '... time0 1739913600' \
      '... user0 erin' '... client0 erin_game_ws' '... associatedChange0 48020' \
      '... desc0 Relaxed lockdesc for daytime integration work.' \
      '... change1 45200' '... action1 add' '... time1 1735000000' \
      '... user1 gamedevs' '... client1 bob_engine_ws' '... associatedChange1 45200' \
      '... desc1 Stream //game/dev saved.' \
      '... how1,0 branch into' '... stream1,0 //game/main' \
      '... field1,0 Paths' '... startFromChange1,0 default' '... endFromChange1,0 45199' ;;
    *)
      printf "Stream '%s' doesn't exist.\n" "${*##* }" >&2
      exit 1 ;;
    esac ;;
  *)
    case "$*" in
    *"//tools/main"*) printf '%s\n' \
      '... stream //tools/main' \
      '... change0 47300' '... action0 edit' '... time0 1733888000' \
      '... user0 franz' '... client0 franz_tools_ws' '... associatedChange0 47300' \
      '... desc0 Enabled lockdesc on the tools mainline.' ;;
    *)
      printf "Stream '%s' doesn't exist.\n" "${*##* }" >&2
      exit 1 ;;
    esac ;;
  esac
  ;;
esac"#,
            )
        }

        /// Stream spec histories fan out across every configured commit
        /// server: each stream on each server is queried concurrently, every
        /// entry carries the originating commit server attribution, and a
        /// stream a server does not host is skipped instead of failing the
        /// whole request.
        #[tokio::test]
        async fn stream_logs_fan_out_across_configured_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let client = multi_commit_client(write_streamlog_p4("streamlog-fanout"));

            // No stream filter: every stream on every commit server, with
            // the `(commitGroup, serverId)` composite identity stamped from
            // the connection each history was read through.
            let entries = client
                .list_stream_logs(None, None)
                .await
                .expect("stream logs");
            let attributed: Vec<(&str, &str)> = entries
                .iter()
                .map(|entry| (entry.stream.as_str(), entry.commit_server.as_str()))
                .collect();
            assert_eq!(
                attributed,
                vec![
                    ("//game/dev", "commit-a"),
                    ("//game/main", "commit-a"),
                    ("//tools/main", "commit-b"),
                ]
            );
            assert!(entries.iter().all(|entry| {
                entry.commit_group == entry.commit_server && entry.server_id == entry.commit_server
            }));

            // The branch provenance of a branched stream survives the fan-out.
            let dev = entries
                .iter()
                .find(|entry| entry.stream == "//game/dev")
                .expect("//game/dev");
            let added = dev.revisions.last().expect("add revision");
            assert_eq!(added.action, "add");
            assert_eq!(added.branches.len(), 1);
            assert_eq!(added.branches[0].stream.as_deref(), Some("//game/main"));
            assert_eq!(
                added.branches[0].start_from_change.as_deref(),
                Some("default")
            );

            // An explicit stream filter queries only that stream; commit
            // servers that do not host it are skipped, not failed.
            let entries = client
                .list_stream_logs(Some("//tools/main"), None)
                .await
                .expect("filtered stream logs");
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].stream, "//tools/main");
            assert_eq!(entries[0].commit_server, "commit-b");

            // commitServer filters narrow the fan-out.
            let entries = client
                .list_stream_logs(None, Some(&filters("commit-b")))
                .await
                .expect("filtered by commit server");
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].stream, "//tools/main");

            // Unknown commit servers match nothing (an empty list, not an
            // error).
            let entries = client
                .list_stream_logs(None, Some(&filters("commit-nowhere")))
                .await
                .expect("unknown commit server");
            assert!(entries.is_empty());

            // Invalid stream specs are rejected before p4 is invoked: they
            // can never be parsed as a CLI flag or wildcard.
            assert!(matches!(
                client.list_stream_logs(Some("//game/..."), None).await,
                Err(P4Error::InvalidInput(_))
            ));
            assert!(matches!(
                client.list_stream_logs(Some("-l"), None).await,
                Err(P4Error::InvalidInput(_))
            ));
            assert!(matches!(
                client
                    .list_stream_logs(Some("//game/main#have"), None)
                    .await,
                Err(P4Error::InvalidInput(_))
            ));
        }

        /// A commit server that denies `p4 streamlog` (insufficient
        /// permissions, e.g. a `super`/`admin`-only installation) is skipped
        /// while other commit servers succeed; only an all-denied fan-out
        /// fails instead of returning a misleading empty history list.
        #[tokio::test]
        async fn stream_logs_skip_permission_denied_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "streamlog-permissions",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*streams*)
  case "$*" in
  *p4a*) printf '%s\n' '... Stream //game/main' '... Type mainline' '... Depot game' ;;
  *) printf '%s\n' '... Stream //tools/main' '... Type mainline' '... Depot tools' ;;
  esac
  ;;
*streamlog*)
  case "$*" in
  *p4a*) printf "User '%s' doesn't have permission for operation.\n" "${*##* }" >&2; exit 1 ;;
  *) printf '%s\n' \
    '... stream //tools/main' \
    '... change0 47300' '... action0 edit' '... time0 1733888000' \
    '... user0 franz' '... client0 franz_tools_ws' '... associatedChange0 47300' \
    '... desc0 Enabled lockdesc on the tools mainline.' ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            // commit-a denies the query; commit-b still reports its history.
            let entries = client
                .list_stream_logs(None, None)
                .await
                .expect("stream logs");
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].stream, "//tools/main");
            assert_eq!(entries[0].commit_server, "commit-b");

            // If every selected commit server denies the query, the request
            // fails instead of returning a misleading empty history list.
            let err = client
                .list_stream_logs(None, Some(&filters("commit-a")))
                .await
                .expect_err("all-denied must fail");
            assert!(
                err.to_string()
                    .contains("denied by every selected commit server"),
                "{err}"
            );
        }

        /// Genuine failures (unreachable server, auth error) propagate as
        /// errors instead of being masked as an empty history list.
        #[tokio::test]
        async fn stream_logs_propagate_non_permission_failures() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "streamlog-failures",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*streams*)
  case "$*" in
  *p4a*) printf '%s\n' '... Stream //game/main' '... Type mainline' '... Depot game' ;;
  *) printf '%s\n' '... Stream //tools/main' '... Type mainline' '... Depot tools' ;;
  esac
  ;;
*streamlog*)
  case "$*" in
  *p4a*) printf "Connect to server failed; check P4PORT configuration.\n" >&2; exit 1 ;;
  *) printf '%s\n' \
    '... stream //tools/main' \
    '... change0 47300' '... action0 edit' '... time0 1733888000' \
    '... user0 franz' '... client0 franz_tools_ws' '... associatedChange0 47300' \
    '... desc0 Enabled lockdesc on the tools mainline.' ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let err = client
                .list_stream_logs(None, None)
                .await
                .expect_err("connectivity failure must propagate");
            assert!(err.to_string().contains("commit-a"), "{err}");
        }

        /// Verifies `list_triggers` shells out to the strictly read-only
        /// `p4 -ztag triggers -o`, parses the trigger records, and attributes
        /// each trigger to the `ServerID` of the connection it came from.
        #[tokio::test]
        async fn list_triggers_runs_read_only_ztag_triggers_o() {
            let _guard = fake_p4_script_lock().lock().await;
            let args_file = std::env::temp_dir().join("p4hub-fake-p4-triggers-args.txt");
            let _ = std::fs::remove_file(&args_file);
            // Quoted so temp paths with spaces cannot break the shell command.
            let args_path = args_file.to_string_lossy();
            let binary = write_fake_p4(
                "triggers-args",
                &format!(
                    r#"case "$*" in
*triggers*) printf '%s\n' "$*" >> '{args_path}'
  printf '%s\n' \
    '... Triggers0 change-submit-notify change-submit //depot/... /usr/local/bin/notify-submit %a %g %p' \
    '... Triggers1 pre-publish-validate change-content //game/... /opt/scripts/validate.sh %a' ;;
*info*) printf '%s\n' '... serverID commit-primary' ;;
esac"#
                ),
            );
            let client = client_with(binary);

            let triggers = client.list_triggers(None).await.expect("triggers");
            assert_eq!(triggers.len(), 2);
            // A single (implicit) connection is attributed to its ServerID.
            assert_eq!(triggers[0].commit_server, "commit-primary");
            assert_eq!(triggers[0].commit_group, "commit-primary");
            assert_eq!(triggers[0].server_id, "commit-primary");
            assert_eq!(triggers[0].name, "change-submit-notify");
            assert_eq!(triggers[0].trigger_type, "change-submit");
            assert_eq!(triggers[0].path, "//depot/...");
            assert_eq!(triggers[0].command, "/usr/local/bin/notify-submit %a %g %p");
            assert_eq!(triggers[1].name, "pre-publish-validate");
            assert_eq!(triggers[1].trigger_type, "change-content");
            assert_eq!(triggers[1].index, 1);

            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            // Exactly one `triggers` invocation with the read-only `-o` flag.
            assert_eq!(args.trim(), "-ztag triggers -o");

            let _ = std::fs::remove_file(&args_file);
        }

        /// `p4` stub modelling a two-commit-server deployment where every
        /// connection reports its own `ServerID` and trigger table, except
        /// commit-b which rejects the privileged `triggers` command.
        fn write_multi_commit_triggers_p4(name: &str) -> String {
            write_fake_p4(
                name,
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*triggers*)
  case "$*" in
  *p4a*) printf '%s\n' '... Triggers0 change-submit-notify change-submit //game/... /usr/local/bin/notify' '... Triggers1 change-submit-notify change-submit //branch/... /usr/local/bin/notify' ;;
  *) echo 'User admin does not have permission for that command.' >&2
      exit 1 ;;
  esac
  ;;
esac"#,
            )
        }

        /// Triggers fan out across every configured commit server; a commit
        /// server that rejects the (super/admin-only) `triggers -o` command is
        /// skipped gracefully instead of failing the whole request, and
        /// `commitServer` filters narrow the fan-out.
        #[tokio::test]
        async fn list_triggers_fans_out_and_skips_permission_denied_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let client =
                multi_commit_client(write_multi_commit_triggers_p4("multi-commit-triggers"));

            // commit-b rejects `triggers -o`; commit-a still reports.
            let triggers = client.list_triggers(None).await.expect("triggers");
            let attributed: Vec<(&str, &str)> = triggers
                .iter()
                .map(|trigger| (trigger.name.as_str(), trigger.commit_server.as_str()))
                .collect();
            // Both `TriggersN` entries of commit-a are preserved, including
            // the repeated trigger name mapping a second path.
            assert_eq!(
                attributed,
                vec![
                    ("change-submit-notify", "commit-a"),
                    ("change-submit-notify", "commit-a")
                ]
            );

            // The commitServer filter still applies on top of the fan-out.
            assert!(client
                .list_triggers(Some(&filters("commit-a")))
                .await
                .expect("filtered triggers")
                .iter()
                .all(|trigger| trigger.commit_server == "commit-a"));
            // Filtering to the failing server yields an empty list, not an error.
            assert!(client
                .list_triggers(Some(&filters("commit-b")))
                .await
                .expect("permission-denied server")
                .is_empty());
            // An empty filter list matches no commit server at all.
            assert!(client
                .list_triggers(Some(&[]))
                .await
                .expect("no matching commit server")
                .is_empty());
        }

        /// When **every** selected commit server fails with a transport or
        /// execution error (not a privilege refusal), the failure must surface
        /// instead of being swallowed as an empty list: `CachedP4Client` would
        /// cache the empty result and the UI would render "No triggers found."
        /// instead of its error banner.
        #[tokio::test]
        async fn list_triggers_surfaces_total_transport_failure() {
            let _guard = fake_p4_script_lock().lock().await;
            // Both connections reject `triggers -o` with a transport-style
            // error that says nothing about permissions.
            let binary = write_fake_p4(
                "multi-commit-triggers-transport-fail",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*triggers*) echo 'Connect to server failed.' >&2
  exit 1 ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let err = client
                .list_triggers(None)
                .await
                .expect_err("total failure must surface as an error");
            let message = err.to_string();
            assert!(
                message.contains("commit-a") && message.contains("commit-b"),
                "error must name every failing commit server: {message}"
            );

            // The same happens when filtering narrows the fan-out to a single
            // failing server.
            assert!(client
                .list_triggers(Some(&filters("commit-a")))
                .await
                .is_err());
        }

        /// A partial failure (one commit server unreachable, another healthy)
        /// still returns the healthy server's triggers: only a *total*
        /// transport failure becomes an error.
        #[tokio::test]
        async fn list_triggers_partial_transport_failure_keeps_healthy_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "multi-commit-triggers-partial-fail",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*triggers*)
  case "$*" in
  *p4a*) printf '%s\n' '... Triggers0 change-submit-notify change-submit //game/... /usr/local/bin/notify' ;;
  *) echo 'Connect to server failed.' >&2
      exit 1 ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let triggers = client.list_triggers(None).await.expect("triggers");
            assert_eq!(triggers.len(), 1);
            assert_eq!(triggers[0].commit_server, "commit-a");
        }
        /// `p4` stub modelling a two-commit-server deployment whose licenses
        /// are readable on both ports: every connection reports its own
        /// `ServerID` through `p4 -ztag info`, its own `p4 -ztag license -o`
        /// license spec detail, and its own `p4 -ztag license -u` server
        /// usage/limit detail, in the real p4d field spellings.
        const MULTI_COMMIT_LICENSE_BODY: &str = r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*"-ztag license -o"*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... License osdc' '... License-Expires 2027-06-30' '... Support-Expires 2027-06-30' \
    '... Customer Acme Game Studios' '... Application p4d' '... IPaddress any' \
    '... Platform linux-x64 2023/2' '... Users 100' '... Clients 200' '... Files 500000' ;;
  *) printf '%s\n' \
    '... License osdc' '... License-Expires 2027/03/31' '... Customer Acme EU GmbH' \
    '... Application p4d' '... IPaddress any' '... Platform linux-x64 2023/2' \
    '... Users 50' '... Clients 100' '... Files 250000' ;;
  esac
  ;;
*"-ztag license -u"*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... isLicensed true' '... userCount 4' '... userLimit 100' \
    '... clientCount 12' '... clientLimit 200' '... fileCount 35000' '... fileLimit 500000' \
    '... repoCount 2' '... repoLimit 10' '... licenseExpires 2027-06-30' ;;
  *) printf '%s\n' \
    '... isLicensed true' '... userCount 3' '... userLimit 50' \
    '... clientCount 5' '... clientLimit 100' '... fileCount 9000' '... fileLimit 250000' \
    '... repoCount 1' '... repoLimit 5' '... licenseExpires 2027/03/31' ;;
  esac
  ;;
esac"#;

        /// Licenses fan out across every configured commit server: one merged
        /// spec+usage entry per server, servers keep configuration order,
        /// every entry carries the composite `(commitGroup, serverId)`
        /// identity, and only the strictly read-only `license -o` /
        /// `license -u` commands are invoked.
        #[tokio::test]
        async fn list_licenses_fans_out_across_configured_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let args_file = std::env::temp_dir().join("p4hub-fake-p4-license-args.txt");
            let _ = std::fs::remove_file(&args_file);
            let args_path = args_file.to_string_lossy();
            // Quoted so temp paths with spaces cannot break the shell command.
            let binary = write_fake_p4(
                "license-args",
                &format!("printf '%s\\n' \"$*\" >> '{args_path}'\n{MULTI_COMMIT_LICENSE_BODY}"),
            );
            let client = multi_commit_client(binary);

            let licenses = client.list_licenses(None).await.expect("licenses");
            let entries: Vec<(&str, Option<&str>, Option<i64>)> = licenses
                .iter()
                .map(|license| {
                    (
                        license.commit_server.as_str(),
                        license.license.as_deref(),
                        license.user_limit,
                    )
                })
                .collect();
            assert_eq!(
                entries,
                vec![
                    ("commit-a", Some("osdc"), Some(100)),
                    ("commit-b", Some("osdc"), Some(50)),
                ]
            );
            for license in &licenses {
                assert_eq!(license.commit_group, license.commit_server);
                assert_eq!(license.server_id, license.commit_server);
                // The merged entry combines both probes: spec fields from
                // `license -o` and usage fields from `license -u`.
                assert_eq!(license.is_licensed, Some(true));
                assert!(license.customer.is_some());
                assert!(license.file_limit.is_some());
            }

            // Only the read-only license probes were issued; the arg log also
            // contains the `info` attribution probes.
            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            assert!(args.contains("-ztag license -o"), "{args}");
            assert!(args.contains("-ztag license -u"), "{args}");
            // Strictly read-only: no mutating or interactive license flags.
            for flag in ["-i ", "-f ", "--update", "commit"] {
                assert!(
                    !args
                        .lines()
                        .any(|line| line.contains("license") && line.contains(flag)),
                    "license invocation carries a non-read-only flag {flag:?}: {args}"
                );
            }

            let _ = std::fs::remove_file(&args_file);
        }

        /// A commit server whose user lacks `super`/`admin` permission for
        /// `p4 license` (both probes denied) contributes no entry instead of
        /// failing the whole fan-out, while an **unlicensed** server whose
        /// `license -o` probe fails still reports its `license -u` usage.
        #[tokio::test]
        async fn list_licenses_skips_servers_denied_license_access() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "license-denied-one-server",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac
  ;;
*"-ztag license -o"*)
  case "$*" in
  *p4a*) echo 'User not authorized to run "p4 license".' >&2; exit 1 ;;
  *) echo 'Server is not licensed.' >&2; exit 1 ;;
  esac
  ;;
*"-ztag license -u"*)
  case "$*" in
  *p4a*) echo 'User not authorized to run "p4 license".' >&2; exit 1 ;;
  *) printf '%s\n' \
    '... isLicensed false' '... userCount 3' '... userLimit 5' '... clientLimit 20' ;;
  esac
  ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            let licenses = client.list_licenses(None).await.expect("licenses");
            let entries: Vec<(&str, Option<bool>, Option<i64>)> = licenses
                .iter()
                .map(|license| {
                    (
                        license.commit_server.as_str(),
                        license.is_licensed,
                        license.user_limit,
                    )
                })
                .collect();
            // commit-a was denied on both probes and dropped, while unlicensed
            // commit-b still reports its `license -u` usage without spec
            // fields.
            assert_eq!(entries, vec![("commit-b", Some(false), Some(5))]);
            let unlicensed = &licenses[0];
            assert_eq!(unlicensed.license, None);
            assert_eq!(unlicensed.license_expires, None);
            assert!(unlicensed.capabilities.is_empty());

            // `commitServer` filters narrow the license fan-out as well.
            let filtered = client
                .list_licenses(Some(&filters("commit-a")))
                .await
                .expect("filtered licenses");
            assert!(filtered.is_empty());
        }

        /// `list_monitor` shells out to the strictly read-only
        /// `p4 -ztag monitor show -a -l` on every configured commit server,
        /// fans the queries out concurrently, attributes each process to its
        /// commit server, and merges the merged list newest-first. PIDs are
        /// independent per server, so overlapping PIDs survive the merge.
        #[tokio::test]
        async fn list_monitor_fans_out_read_only_and_merges_newest_first() {
            let _guard = fake_p4_script_lock().lock().await;
            let args_file = std::env::temp_dir().join("p4hub-fake-p4-monitor-args.txt");
            let _ = std::fs::remove_file(&args_file);
            // Quoted so temp paths with spaces cannot break the shell command.
            let args_path = args_file.to_string_lossy();
            let binary = write_fake_p4(
                "monitor-fan-out",
                &format!(
                    r#"printf '%s\n' "$*" >> '{args_path}'
case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*monitor*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... id 22652' \
    '... status R' \
    '... user alice' \
    '... time 0:02:41' \
    '... prog p4' \
    '... args submit -c 48233' \
    '' \
    '... id 240' \
    '... status R' \
    '... user bob' \
    '... time 0:00:12' \
    '... prog p4' \
    '... args sync //engine/...' ;;
  *) printf '%s\n' \
    '... id 1100' \
    '... status I' \
    '... user franz' \
    '... time 0:15:30' \
    '... prog p4' \
    '... args verify -p //tools/...' ;;
  esac ;;
esac"#
                ),
            );
            let client = multi_commit_client(binary);

            let monitors = client.list_monitor(None).await.expect("monitors");
            let attributed: Vec<(u64, &str)> = monitors
                .iter()
                .map(|monitor| (monitor.id, monitor.commit_server.as_str()))
                .collect();
            // Merged newest-first: 22652 (commit-a) > 1100 (commit-b) >
            // 240 (commit-a). PIDs are independent per server, so every
            // entry survives the merge.
            assert_eq!(
                attributed,
                vec![(22652, "commit-a"), (1100, "commit-b"), (240, "commit-a")]
            );
            for monitor in &monitors {
                assert_eq!(monitor.commit_group, monitor.commit_server);
                assert_eq!(monitor.server_id, monitor.commit_server);
            }
            assert_eq!(monitors[0].user, "alice");
            assert_eq!(monitors[0].status, "R");
            assert_eq!(monitors[0].args.as_deref(), Some("submit -c 48233"));

            // The query is strictly read-only and identical on every server.
            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            let monitor_calls: Vec<&str> = args
                .lines()
                .filter(|line| line.contains("monitor"))
                .collect();
            assert_eq!(monitor_calls.len(), 2, "captured args: {args}");
            for call in &monitor_calls {
                assert!(
                    call.ends_with("-ztag monitor show -a -l"),
                    "monitor call must be read-only: {call}"
                );
            }

            // `commitServer` filters narrow the fan-out like every other list.
            let filtered = client
                .list_monitor(Some(&filters(" commit-b ")))
                .await
                .expect("filtered monitors");
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].commit_server, "commit-b");

            let _ = std::fs::remove_file(&args_file);
        }

        /// A commit server that refuses `p4 monitor show` (insufficient
        /// `super`/`admin` permissions) is skipped with a warning so the other
        /// commit servers' results survive; only when every server refuses
        /// does the failure propagate.
        #[tokio::test]
        async fn list_monitor_tolerates_permission_denied_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "monitor-denied",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*monitor*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... id 22652' \
    '... status R' \
    '... user alice' \
    '... time 0:02:41' \
    '... prog p4' \
    '... args submit -c 48233' ;;
  *)
    echo 'User not authorized to run "p4 monitor".' >&2
    exit 1 ;;
  esac ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            // The refused commit server is skipped; commit-a's process still
            // comes back cleanly.
            let monitors = client.list_monitor(None).await.expect("monitors");
            assert_eq!(monitors.len(), 1);
            assert_eq!(monitors[0].commit_server, "commit-a");
            assert_eq!(monitors[0].id, 22652);

            // A filter selecting only the refusing server has nothing to
            // return: the single failure propagates instead of an empty 200.
            assert!(matches!(
                client.list_monitor(Some(&filters("commit-b"))).await,
                Err(P4Error::CommandFailed(_))
            ));

            // A healthy commit server that legitimately reports zero
            // processes must return `Ok([])`, never the other server's
            // permission error (regression: `monitors.is_empty()` used to
            // propagate the failure of a healthy-but-empty result).
            let empty_ok = write_fake_p4(
                "monitor-empty-ok",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*monitor*)
  case "$*" in
  *p4a*) : ;;
  *)
    echo 'User not authorized to run "p4 monitor".' >&2
    exit 1 ;;
  esac ;;
esac"#,
            );
            let client = multi_commit_client(empty_ok);
            let monitors = client.list_monitor(None).await.expect("healthy empty");
            assert!(monitors.is_empty());

            // When every commit server refuses, the first failure propagates.
            let binary = write_fake_p4(
                "monitor-denied-all",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*monitor*)
  echo 'User not authorized to run "p4 monitor".' >&2
  exit 1 ;;
esac"#,
            );
            let client = multi_commit_client(binary);
            assert!(matches!(
                client.list_monitor(None).await,
                Err(P4Error::CommandFailed(_))
            ));
        }

        /// `list_upgrades` shells out to the strictly read-only
        /// `p4 -ztag upgrades` on every configured commit server, fans the
        /// queries out concurrently, attributes each step to its commit
        /// server, and preserves each server's reported upgrade order.
        /// Deprecated placeholder steps (state only) survive the merge.
        #[tokio::test]
        async fn list_upgrades_fans_out_read_only_and_preserves_server_order() {
            let _guard = fake_p4_script_lock().lock().await;
            let args_file = std::env::temp_dir().join("p4hub-fake-p4-upgrades-args.txt");
            let _ = std::fs::remove_file(&args_file);
            // Quoted so temp paths with spaces cannot break the shell command.
            let args_path = args_file.to_string_lossy();
            let binary = write_fake_p4(
                "upgrades-fan-out",
                &format!(
                    r#"printf '%s\n' "$*" >> '{args_path}'
case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*upgrades*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... upgrade SplitInteg' \
    '... state completed' \
    '... began 1798248565' \
    '... finished 1798248565' \
    '' \
    '... upgrade DeprecatedUpgradeStep' \
    '... state completed' ;;
  *) printf '%s\n' \
    '... upgrade SplitInteg' \
    '... state needed' \
    '' \
    '... upgrade BuildShelfStorageIndex' \
    '... state running' \
    '... began 1798248600' ;;
  esac ;;
esac"#
                ),
            );
            let client = multi_commit_client(binary);

            let upgrades = client.list_upgrades(None).await.expect("upgrades");
            let attributed: Vec<(&str, &str, &str)> = upgrades
                .iter()
                .map(|step| {
                    (
                        step.commit_server.as_str(),
                        step.upgrade.as_str(),
                        step.state.as_str(),
                    )
                })
                .collect();
            // Per-server upgrade order is preserved and commit servers are
            // concatenated in configured order (commit-a's steps first).
            assert_eq!(
                attributed,
                vec![
                    ("commit-a", "SplitInteg", "completed"),
                    ("commit-a", "DeprecatedUpgradeStep", "completed"),
                    ("commit-b", "SplitInteg", "needed"),
                    ("commit-b", "BuildShelfStorageIndex", "running"),
                ]
            );
            for step in &upgrades {
                assert_eq!(step.commit_group, step.commit_server);
                assert_eq!(step.server_id, step.commit_server);
            }
            // Fully populated steps map their timestamps; steps that never
            // ran keep `began`/`finished` as `None`.
            assert_eq!(upgrades[0].began, Some(1_798_248_565));
            assert_eq!(upgrades[0].finished, Some(1_798_248_565));
            assert_eq!(upgrades[1].began, None);
            assert_eq!(upgrades[1].finished, None);
            assert_eq!(upgrades[3].began, Some(1_798_248_600));
            assert_eq!(upgrades[3].finished, None);

            // The query is strictly read-only and identical on every server.
            let args = std::fs::read_to_string(&args_file).expect("read captured args");
            let upgrade_calls: Vec<&str> = args
                .lines()
                .filter(|line| line.contains("upgrades"))
                .collect();
            assert_eq!(upgrade_calls.len(), 2, "captured args: {args}");
            for call in &upgrade_calls {
                assert!(
                    call.ends_with("-ztag upgrades"),
                    "upgrades call must be read-only: {call}"
                );
            }

            // `commitServer` filters narrow the fan-out like every other list.
            let filtered = client
                .list_upgrades(Some(&filters(" commit-b ")))
                .await
                .expect("filtered upgrades");
            assert_eq!(filtered.len(), 2);
            assert!(filtered.iter().all(|step| step.commit_server == "commit-b"));

            let _ = std::fs::remove_file(&args_file);
        }

        /// A commit server that refuses `p4 upgrades` (`super` access is
        /// required) is skipped with a warning so the other commit servers'
        /// results survive; only when every server refuses does the failure
        /// propagate.
        #[tokio::test]
        async fn list_upgrades_tolerates_permission_denied_commit_servers() {
            let _guard = fake_p4_script_lock().lock().await;
            let binary = write_fake_p4(
                "upgrades-denied",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*upgrades*)
  case "$*" in
  *p4a*) printf '%s\n' \
    '... upgrade SplitInteg' \
    '... state completed' \
    '... began 1798248565' \
    '... finished 1798248565' ;;
  *)
    echo 'User not authorized to run "p4 upgrades".' >&2
    exit 1 ;;
  esac ;;
esac"#,
            );
            let client = multi_commit_client(binary);

            // The refused commit server is skipped; commit-a's steps still
            // come back cleanly.
            let upgrades = client.list_upgrades(None).await.expect("upgrades");
            assert_eq!(upgrades.len(), 1);
            assert_eq!(upgrades[0].commit_server, "commit-a");
            assert_eq!(upgrades[0].upgrade, "SplitInteg");

            // A filter selecting only the refusing server has nothing to
            // return: the single failure propagates instead of an empty 200.
            assert!(matches!(
                client.list_upgrades(Some(&filters("commit-b"))).await,
                Err(P4Error::CommandFailed(_))
            ));

            // A healthy commit server that legitimately reports zero steps
            // must return `Ok([])`, never the other server's permission error
            // (regression guard mirroring the monitor empty-result lesson).
            let empty_ok = write_fake_p4(
                "upgrades-empty-ok",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*upgrades*)
  case "$*" in
  *p4a*) : ;;
  *)
    echo 'User not authorized to run "p4 upgrades".' >&2
    exit 1 ;;
  esac ;;
esac"#,
            );
            let client = multi_commit_client(empty_ok);
            let upgrades = client.list_upgrades(None).await.expect("healthy empty");
            assert!(upgrades.is_empty());

            // When every commit server refuses, the first failure propagates.
            let binary = write_fake_p4(
                "upgrades-denied-all",
                r#"case "$*" in
*"-ztag info"*)
  case "$*" in
  *p4a*) printf '%s\n' '... serverID commit-a' ;;
  *) printf '%s\n' '... serverID commit-b' ;;
  esac ;;
*upgrades*)
  echo 'User not authorized to run "p4 upgrades".' >&2
  exit 1 ;;
esac"#,
            );
            let client = multi_commit_client(binary);
            assert!(matches!(
                client.list_upgrades(None).await,
                Err(P4Error::CommandFailed(_))
            ));
        }
    }

    #[test]
    fn parses_ztag_protect_record_and_entries() {
        let sample = "\
... Update 2025/02/19 14:22:10
... Description Primary protections table
... SubProtections 0
... Protections0 write user * * //...
... Protections1 super user p4admin 10.0.0.0/8 //...
... Protections2 read group devs * \"//depot/my folder/...\"
... Protections10 =open user bob * -//depot/secret/...
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 1);
        let table = protect_table_from_record(&records[0]);
        assert_eq!(table.update.as_deref(), Some("2025/02/19 14:22:10"));
        assert_eq!(
            table.description.as_deref(),
            Some("Primary protections table")
        );
        assert_eq!(table.sub_protections.as_deref(), Some("0"));
        assert_eq!(table.protections.len(), 4);
        assert_eq!(table.protections[0].index, 0);
        assert_eq!(table.protections[0].access, "write");
        assert_eq!(table.protections[0].kind, "user");
        assert_eq!(table.protections[0].name, "*");
        assert_eq!(table.protections[0].host, "*");
        assert_eq!(table.protections[0].path, "//...");
        assert_eq!(table.protections[2].path, "\"//depot/my folder/...\"");
        // Numeric sort places index 10 after index 2.
        assert_eq!(table.protections[3].index, 10);
        assert_eq!(table.protections[3].access, "=open");
        assert_eq!(table.protections[3].path, "-//depot/secret/...");
        assert!(table.error.is_none());

        let parsed = parse_protect_entry(5, "list group qa * -//private/...");
        assert_eq!(parsed.index, 5);
        assert_eq!(parsed.access, "list");
        assert_eq!(parsed.kind, "group");
        assert_eq!(parsed.name, "qa");
        assert_eq!(parsed.host, "*");
        assert_eq!(parsed.path, "-//private/...");
        assert_eq!(parsed.raw, "list group qa * -//private/...");
    }

    #[test]
    fn parses_ztag_protect_record_with_missing_optional_fields() {
        let sample = "\
... Protections0 write user * * //...
";
        let records = parse_ztag(sample);
        assert_eq!(records.len(), 1);
        let table = protect_table_from_record(&records[0]);
        assert_eq!(table.update, None);
        assert_eq!(table.description, None);
        assert_eq!(table.sub_protections, None);
        assert_eq!(table.protections.len(), 1);
        assert_eq!(table.protections[0].access, "write");
    }
}
