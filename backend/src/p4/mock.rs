use async_trait::async_trait;

use super::{
    summarize_servers, HealthStatus, P4Client, P4Error, ServerNode, ServerRole, TopologySnapshot,
};

/// Realistic multi-site enterprise Helix Core mock dataset with multiple commit
/// environments for local dev and CI.
#[derive(Debug, Default, Clone)]
pub struct MockP4Client;

#[async_trait]
impl P4Client for MockP4Client {
    fn provider_name(&self) -> &'static str {
        "mock"
    }

    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error> {
        let servers = vec![
            ServerNode {
                id: "commit-us-west".into(),
                name: "p4-commit-01".into(),
                role: ServerRole::CommitServer,
                region: "us-west-2".into(),
                address: "ssl:p4-commit-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: None,
                replication_lag_ms: 0,
                active_users: 412,
                active_commands: 38,
                uptime_seconds: 4_838_400,
                cpu_percent: 42.5,
                memory_percent: 61.2,
            },
            ServerNode {
                id: "edge-us-east".into(),
                name: "p4-edge-iad-01".into(),
                role: ServerRole::EdgeServer,
                region: "us-east-1".into(),
                address: "ssl:p4-edge-iad-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-us-west".into()),
                replication_lag_ms: 85,
                active_users: 289,
                active_commands: 24,
                uptime_seconds: 3_110_400,
                cpu_percent: 31.8,
                memory_percent: 54.0,
            },
            ServerNode {
                id: "edge-eu-central".into(),
                name: "p4-edge-fra-01".into(),
                role: ServerRole::EdgeServer,
                region: "eu-central-1".into(),
                address: "ssl:p4-edge-fra-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Degraded,
                parent_id: Some("commit-us-west".into()),
                replication_lag_ms: 2_450,
                active_users: 194,
                active_commands: 47,
                uptime_seconds: 1_900_800,
                cpu_percent: 84.3,
                memory_percent: 78.6,
            },
            ServerNode {
                id: "edge-ap-northeast".into(),
                name: "p4-edge-nrt-01".into(),
                role: ServerRole::EdgeServer,
                region: "ap-northeast-1".into(),
                address: "ssl:p4-edge-nrt-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-us-west".into()),
                replication_lag_ms: 190,
                active_users: 168,
                active_commands: 15,
                uptime_seconds: 2_592_000,
                cpu_percent: 27.1,
                memory_percent: 49.4,
            },
            ServerNode {
                id: "build-farm-us-west".into(),
                name: "p4-build-pdx-01".into(),
                role: ServerRole::BuildReplica,
                region: "us-west-2".into(),
                address: "ssl:p4-build-pdx-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-us-west".into()),
                replication_lag_ms: 40,
                active_users: 64,
                active_commands: 92,
                uptime_seconds: 5_011_200,
                cpu_percent: 68.0,
                memory_percent: 72.1,
            },
            ServerNode {
                id: "commit-eu-central".into(),
                name: "p4-commit-02".into(),
                role: ServerRole::CommitServer,
                region: "eu-central-1".into(),
                address: "ssl:p4-commit-02.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: None,
                replication_lag_ms: 0,
                active_users: 173,
                active_commands: 19,
                uptime_seconds: 2_678_400,
                cpu_percent: 38.7,
                memory_percent: 57.4,
            },
            ServerNode {
                id: "edge-ap-southeast".into(),
                name: "p4-edge-sin-01".into(),
                role: ServerRole::EdgeServer,
                region: "ap-southeast-1".into(),
                address: "ssl:p4-edge-sin-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-eu-central".into()),
                replication_lag_ms: 140,
                active_users: 96,
                active_commands: 11,
                uptime_seconds: 1_296_000,
                cpu_percent: 29.4,
                memory_percent: 51.2,
            },
            ServerNode {
                id: "forwarding-ap-south".into(),
                name: "p4-forward-bom-01".into(),
                role: ServerRole::ForwardingReplica,
                region: "ap-south-1".into(),
                address: "ssl:p4-forward-bom-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("edge-ap-southeast".into()),
                replication_lag_ms: 460,
                active_users: 31,
                active_commands: 6,
                uptime_seconds: 864_000,
                cpu_percent: 22.6,
                memory_percent: 44.8,
            },
        ];

        Ok(summarize_servers(self.provider_name(), servers))
    }
}
