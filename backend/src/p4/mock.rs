use async_trait::async_trait;

use super::{
    normalize_depot_filter, summarize_servers, validate_depot_name, Changelist, Depot,
    HealthStatus, P4Client, P4Error, ServerNode, ServerRole, Stream, TopologySnapshot,
};

/// Realistic multi-site enterprise Helix Core mock dataset with multiple commit
/// environments for local dev and CI.
#[derive(Debug, Default, Clone)]
pub struct MockP4Client;

fn mock_depots() -> Vec<Depot> {
    vec![
        Depot {
            name: "//game".into(),
            time: Some(1_740_000_000),
            depot_type: "stream".into(),
            extra: None,
            map: "//game/...".into(),
            description: "Core game source, content, and build configuration.".into(),
            stream_depth: Some(2),
            spec_map: None,
        },
        Depot {
            name: "//engine".into(),
            time: Some(1_736_480_000),
            depot_type: "stream".into(),
            extra: None,
            map: "//engine/...".into(),
            description: "Proprietary engine, runtime, and platform libraries.".into(),
            stream_depth: Some(1),
            spec_map: None,
        },
        Depot {
            name: "//tools".into(),
            time: Some(1_733_888_000),
            depot_type: "stream".into(),
            extra: None,
            map: "//tools/...".into(),
            description: "Internal tooling, pipelines, and automation scripts.".into(),
            stream_depth: Some(0),
            spec_map: None,
        },
        Depot {
            name: "//spec".into(),
            time: Some(1_730_000_000),
            depot_type: "spec".into(),
            extra: None,
            map: "//spec/...".into(),
            description: "Type tables, forms, and shared spec definitions.".into(),
            stream_depth: None,
            spec_map: Some("//spec/forms/...".into()),
        },
    ]
}

fn mock_streams() -> Vec<Stream> {
    vec![
        Stream {
            stream: "//game/main".into(),
            update: Some(1_740_000_000),
            access: Some(1_740_086_400),
            owner: "gamedevs".into(),
            name: "main".into(),
            depot: "game".into(),
            parent: None,
            stream_type: "mainline".into(),
            description: "Mainline game stream; always shippable.".into(),
            options: Some("allsubmit unlocked toparent fromparent mergedown lockdesc".into()),
            firmer_than_parent: Some("false".into()),
            change_flows_to_parent: Some(false),
            change_flows_from_parent: Some(false),
            base_parent: None,
            parent_view: None,
        },
        Stream {
            stream: "//game/dev".into(),
            update: Some(1_739_913_600),
            access: Some(1_740_086_400),
            owner: "gamedevs".into(),
            name: "dev".into(),
            depot: "game".into(),
            parent: Some("//game/main".into()),
            stream_type: "development".into(),
            description: "Integration stream for day-to-day game development.".into(),
            options: Some("allsubmit unlocked toparent fromparent mergedown".into()),
            firmer_than_parent: Some("false".into()),
            change_flows_to_parent: Some(true),
            change_flows_from_parent: Some(true),
            base_parent: Some("//game/main".into()),
            parent_view: Some("inherit".into()),
        },
        Stream {
            stream: "//game/rel/r2025.2".into(),
            update: Some(1_737_168_000),
            access: Some(1_739_827_200),
            owner: "release-eng".into(),
            name: "rel/r2025.2".into(),
            depot: "game".into(),
            parent: Some("//game/dev".into()),
            stream_type: "release".into(),
            description: "Release branch for the 2025.2 shipping milestone.".into(),
            options: Some("locked toparent fromparent mergedown noresetauthor".into()),
            firmer_than_parent: Some("true".into()),
            change_flows_to_parent: Some(false),
            change_flows_from_parent: Some(false),
            base_parent: Some("//game/dev".into()),
            parent_view: Some("inherit".into()),
        },
        Stream {
            stream: "//engine/main".into(),
            update: Some(1_736_480_000),
            access: Some(1_740_000_000),
            owner: "engine-team".into(),
            name: "main".into(),
            depot: "engine".into(),
            parent: None,
            stream_type: "mainline".into(),
            description: "Mainline engine stream.".into(),
            options: Some("allsubmit unlocked toparent fromparent mergedown lockdesc".into()),
            firmer_than_parent: Some("false".into()),
            change_flows_to_parent: Some(false),
            change_flows_from_parent: Some(false),
            base_parent: None,
            parent_view: None,
        },
        Stream {
            stream: "//engine/dev".into(),
            update: Some(1_736_393_600),
            access: Some(1_739_913_600),
            owner: "engine-team".into(),
            name: "dev".into(),
            depot: "engine".into(),
            parent: Some("//engine/main".into()),
            stream_type: "development".into(),
            description: "Engine integration stream for platform work.".into(),
            options: Some("allsubmit unlocked toparent fromparent mergedown".into()),
            firmer_than_parent: Some("false".into()),
            change_flows_to_parent: Some(true),
            change_flows_from_parent: Some(true),
            base_parent: Some("//engine/main".into()),
            parent_view: Some("inherit".into()),
        },
        Stream {
            stream: "//tools/main".into(),
            update: Some(1_733_888_000),
            access: Some(1_739_827_200),
            owner: "tools-team".into(),
            name: "main".into(),
            depot: "tools".into(),
            parent: None,
            stream_type: "mainline".into(),
            description: "Mainline pipeline and automation tools.".into(),
            options: Some("allsubmit unlocked toparent fromparent mergedown lockdesc".into()),
            firmer_than_parent: Some("false".into()),
            change_flows_to_parent: Some(false),
            change_flows_from_parent: Some(false),
            base_parent: None,
            parent_view: None,
        },
    ]
}

/// Recent changelists (newest first) mixing submitted and pending changes
/// across every mock depot, mirroring `p4 -ztag changes -l` field semantics:
/// numbered pending changelists report `status pending` with a creation `time`
/// and `changeType` (real `p4 changes` never reports `status new`).
fn mock_changes() -> Vec<Changelist> {
    vec![
        Changelist {
            change: 48_231,
            time: Some(1_740_086_400),
            user: "alice".into(),
            client: "alice_game_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//game/main/...".into()),
            description:
                "Added coastal biome terrain tiles and LOD definitions.\n\nReviewed-by: QA.".into(),
        },
        Changelist {
            change: 48_230,
            time: Some(1_740_000_000),
            user: "bob".into(),
            client: "bob_engine_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//engine/dev/...".into()),
            description: "Fixed platform crash on renderer shutdown.".into(),
        },
        Changelist {
            change: 48_229,
            time: Some(1_739_913_600),
            user: "carol".into(),
            client: "carol_tools_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//tools/...".into()),
            description: "Bumped CI image to node:22-slim and pinned pnpm.".into(),
        },
        Changelist {
            change: 48_228,
            time: Some(1_739_900_000),
            user: "alice".into(),
            client: "alice_game_ws".into(),
            status: "pending".into(),
            change_type: Some("public".into()),
            path: Some("//game/dev/...".into()),
            description: "WIP: streaming landscape grass culling.".into(),
        },
        Changelist {
            change: 48_227,
            time: Some(1_739_827_200),
            user: "dave".into(),
            client: "dave_engine_ws".into(),
            status: "submitted".into(),
            change_type: Some("restricted".into()),
            path: Some("//engine/main/...".into()),
            description: "Security patch: hardened asset decryption key handling.".into(),
        },
        Changelist {
            change: 48_226,
            time: Some(1_739_740_800),
            user: "carol".into(),
            client: "carol_tools_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//spec/...".into()),
            description: "Added shared forms for the Q3 content review pipeline.".into(),
        },
        Changelist {
            change: 48_225,
            time: Some(1_739_800_000),
            user: "bob".into(),
            client: "bob_engine_ws".into(),
            status: "pending".into(),
            change_type: Some("public".into()),
            path: Some("//engine/dev/...".into()),
            description: "Spike: multithreaded texture decompression.".into(),
        },
        Changelist {
            change: 48_224,
            time: Some(1_739_654_400),
            user: "erin".into(),
            client: "erin_game_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//game/main/...".into()),
            description: "Integrated r2025.2 release branch fixes into mainline.".into(),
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

    async fn list_changes(
        &self,
        limit: usize,
        depot: Option<&str>,
    ) -> Result<Vec<Changelist>, P4Error> {
        if limit == 0 {
            return Err(P4Error::InvalidInput(
                "changelist limit must be at least 1".to_string(),
            ));
        }
        let filter = match depot {
            Some(raw) => validate_depot_name(raw)?,
            None => String::new(),
        };
        Ok(mock_changes()
            .into_iter()
            .filter(|change| {
                if filter.is_empty() {
                    return true;
                }
                change
                    .path
                    .as_deref()
                    .is_some_and(|path| path.starts_with(&format!("//{filter}/")))
            })
            .take(limit)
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
                id: "proxy-us-west".into(),
                name: "p4proxy-sfo-01".into(),
                role: ServerRole::Proxy,
                region: "us-west-2".into(),
                address: "ssl:p4-proxy-sfo-01.internal:1666".into(),
                version: "P4P/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-us-west".into()),
                replication_lag_ms: 0,
                active_users: 517,
                active_commands: 12,
                uptime_seconds: 4_233_600,
                cpu_percent: 18.9,
                memory_percent: 33.4,
            },
            ServerNode {
                id: "standby-us-west".into(),
                name: "p4-standby-sjc-01".into(),
                role: ServerRole::Standby,
                region: "us-west-2".into(),
                address: "ssl:p4-standby-sjc-01.internal:1666".into(),
                version: "P4D/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-us-west".into()),
                replication_lag_ms: 30,
                active_users: 0,
                active_commands: 0,
                uptime_seconds: 3_888_000,
                cpu_percent: 8.2,
                memory_percent: 21.7,
            },
            ServerNode {
                id: "build-farm-us-west".into(),
                name: "p4-build-pdx-01".into(),
                role: ServerRole::BuildServer,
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
                id: "broker-eu-central".into(),
                name: "p4-broker-fra-01".into(),
                role: ServerRole::Broker,
                region: "eu-central-1".into(),
                address: "ssl:p4-broker-fra-01.internal:1666".into(),
                version: "P4BROKER/LINUX26X86_64/2025.2/2714820".into(),
                status: HealthStatus::Healthy,
                parent_id: Some("commit-eu-central".into()),
                replication_lag_ms: 0,
                active_users: 0,
                active_commands: 4,
                uptime_seconds: 1_728_000,
                cpu_percent: 12.6,
                memory_percent: 27.9,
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
