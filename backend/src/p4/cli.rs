use std::collections::HashMap;
use tokio::process::Command;

use super::{
    normalize_depot_filter, summarize_servers, Depot, HealthStatus, P4Client, P4Error, ServerNode,
    ServerRole, Stream, TopologySnapshot,
};
use async_trait::async_trait;

/// Official `p4` CLI adapter using `-ztag` structured output.
///
/// Multi-commit environments are supported by supplying several ports (comma
/// separated in `P4PORT`); one `p4 info` probe is run per port and every result
/// is reported as a commit server node.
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

            servers.push(ServerNode {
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
            });
        }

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
    use super::{depot_from_record, parse_ztag, stream_from_record};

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
}
