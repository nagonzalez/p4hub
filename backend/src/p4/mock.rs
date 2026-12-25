use async_trait::async_trait;

use super::{
    normalize_depot_filter, summarize_servers, Depot, HealthStatus, P4Client, P4Error, ServerNode,
    ServerRole, Stream, TopologySnapshot,
};

/// Realistic multi-site enterprise Helix Core mock dataset with multiple commit
/// environments for local dev and CI.
#[derive(Debug, Default, Clone)]
pub struct MockP4Client;

fn mock_depots() -> Vec<Depot> {
    vec![
        Depot {
            name: "//game".into(),
            depot_type: "stream".into(),
            map: "//game/...".into(),
            description: "Core game source, content, and build configuration.".into(),
            stream_depth: Some(2),
        },
        Depot {
            name: "//engine".into(),
            depot_type: "stream".into(),
            map: "//engine/...".into(),
            description: "Proprietary engine, runtime, and platform libraries.".into(),
            stream_depth: Some(1),
        },
        Depot {
            name: "//tools".into(),
            depot_type: "stream".into(),
            map: "//tools/...".into(),
            description: "Internal tooling, pipelines, and automation scripts.".into(),
            stream_depth: Some(0),
        },
        Depot {
            name: "//spec".into(),
            depot_type: "spec".into(),
            map: "//spec/...".into(),
            description: "Type tables, forms, and shared spec definitions.".into(),
            stream_depth: None,
        },
    ]
}

fn mock_streams() -> Vec<Stream> {
    vec![
        Stream {
            stream: "//game/main".into(),
            name: "main".into(),
            depot: "game".into(),
            stream_type: "mainline".into(),
            parent: None,
            owner: "gamedevs".into(),
            description: "Mainline game stream; always shippable.".into(),
        },
        Stream {
            stream: "//game/dev".into(),
            name: "dev".into(),
            depot: "game".into(),
            stream_type: "development".into(),
            parent: Some("//game/main".into()),
            owner: "gamedevs".into(),
            description: "Integration stream for day-to-day game development.".into(),
        },
        Stream {
            stream: "//game/rel/r2025.2".into(),
            name: "rel/r2025.2".into(),
            depot: "game".into(),
            stream_type: "release".into(),
            parent: Some("//game/dev".into()),
            owner: "release-eng".into(),
            description: "Release branch for the 2025.2 shipping milestone.".into(),
        },
        Stream {
            stream: "//engine/main".into(),
            name: "main".into(),
            depot: "engine".into(),
            stream_type: "mainline".into(),
            parent: None,
            owner: "engine-team".into(),
            description: "Mainline engine stream.".into(),
        },
        Stream {
            stream: "//engine/dev".into(),
            name: "dev".into(),
            depot: "engine".into(),
            stream_type: "development".into(),
            parent: Some("//engine/main".into()),
            owner: "engine-team".into(),
            description: "Engine integration stream for platform work.".into(),
        },
        Stream {
            stream: "//tools/main".into(),
            name: "main".into(),
            depot: "tools".into(),
            stream_type: "mainline".into(),
            parent: None,
            owner: "tools-team".into(),
            description: "Mainline pipeline and automation tools.".into(),
        },
    ]
}

#[async_trait]
impl P4Client for MockP4Client {
    fn provider_name(&self) -> &'static str {
        "mock"
    }

    async fn list_depots(&self) -> Result<Vec<Depot>, P4Error> {
        Ok(mock_depots())
    }

    async fn list_streams(&self, depot: Option<&str>) -> Result<Vec<Stream>, P4Error> {
        let filter = depot.map(normalize_depot_filter);
        Ok(mock_streams()
            .into_iter()
            .filter(|stream| match &filter {
                Some(depot) => stream.depot == *depot,
                None => true,
            })
            .collect())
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
