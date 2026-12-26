use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;

use super::{
    commit_server_matches, normalize_depot_filter, sort_changelists_newest_first,
    sort_monitors_newest_first, summarize_servers, validate_commit_group_label,
    validate_depot_name, validate_sizes_path, validate_stream_name, Changelist, ClientWorkspace,
    Depot, HealthStatus, License, MonitorProcess, P4Client, P4Error, P4Group, P4User, PathSize,
    ProtectEntry, ProtectTable, ServerNode, ServerRole, SetCommitGroupResult, Stream,
    StreamLogBranch, StreamLogEntry, StreamLogRevision, TopologySnapshot, Trigger, UpgradeStep,
    COMMIT_GROUP_PROPERTY,
};

/// Mock commit server identities as `(topology server ID, p4 server name)`.
///
/// Every mock entity is attributed to one of these commit servers, and a
/// `commitServer` filter accepts either spelling.
const MOCK_COMMIT_SERVERS: [(&str, &str); 2] = [
    ("commit-us-west", "p4-commit-01"),
    ("commit-eu-central", "p4-commit-02"),
];

const COMMIT_US_WEST: &str = "commit-us-west";
const COMMIT_EU_CENTRAL: &str = "commit-eu-central";

/// True when `entity_server` (a mock commit server `ServerID`) answers to any
/// requested identifier, which may be spelled as its `ServerID`
/// (`commit-eu-central`) or its `p4` server name (`p4-commit-02`).
///
/// Delegates to the shared [`commit_server_matches`] so the mock and CLI
/// providers accept exactly the same identifier spellings and trimming rules.
fn mock_commit_server_matches(entity_server: &str, filters: Option<&[String]>) -> bool {
    let server_name = MOCK_COMMIT_SERVERS
        .iter()
        .find(|(id, _)| *id == entity_server)
        .map(|(_, name)| *name);
    match server_name {
        Some(server_name) => commit_server_matches(&[entity_server, server_name], filters),
        None => commit_server_matches(&[entity_server], filters),
    }
}

/// Realistic multi-site enterprise Helix Core mock dataset with multiple commit
/// environments for local dev and CI.
///
/// Stores operator-edited `commitGroup` labels in-memory so relabeling flows
/// behave identically to `CliP4Client` backed by `p4 property`.
#[derive(Debug, Default, Clone)]
pub struct MockP4Client {
    commit_group_labels: Arc<RwLock<HashMap<String, String>>>,
}

impl MockP4Client {
    fn commit_group_for(&self, server_id: &str) -> String {
        self.commit_group_labels
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(server_id)
            .cloned()
            .unwrap_or_else(|| server_id.to_string())
    }

    fn matches_filter(&self, entity_server: &str, filters: Option<&[String]>) -> bool {
        let label = self.commit_group_for(entity_server);
        if mock_commit_server_matches(entity_server, filters) {
            return true;
        }
        commit_server_matches(&[label.as_str()], filters)
    }

    /// Resolves a relabel target, mirroring the disambiguation order of
    /// `CliP4Client::set_commit_group`: when `current_commit_group` is
    /// provided, a server matching **both** the `server_id` needle and the
    /// current commit-group label is preferred, so a stale or wrong label can
    /// never silently relabel a different commit server. The `server_id`
    /// match is consulted next, falling back to the current commit-group
    /// label last.
    fn resolve_server_id(
        &self,
        server_id: &str,
        current_commit_group: Option<&str>,
    ) -> Option<String> {
        let needle = server_id.trim();
        let current = current_commit_group
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matches_needle = |id: &str, name: &str| {
            id.eq_ignore_ascii_case(needle)
                || name.eq_ignore_ascii_case(needle)
                || self.commit_group_for(id).eq_ignore_ascii_case(needle)
        };
        let matches_current = |id: &str, name: &str, current: &str| {
            id.eq_ignore_ascii_case(current)
                || name.eq_ignore_ascii_case(current)
                || self.commit_group_for(id).eq_ignore_ascii_case(current)
        };

        if let Some(current) = current {
            // Prefer a server matching both identifiers.
            if let Some((id, _)) = MOCK_COMMIT_SERVERS
                .iter()
                .find(|(id, name)| matches_needle(id, name) && matches_current(id, name, current))
            {
                return Some((*id).to_string());
            }
        }
        if let Some((id, _)) = MOCK_COMMIT_SERVERS
            .iter()
            .find(|(id, name)| matches_needle(id, name))
        {
            return Some((*id).to_string());
        }
        if let Some(current) = current {
            if let Some((id, _)) = MOCK_COMMIT_SERVERS
                .iter()
                .find(|(id, name)| matches_current(id, name, current))
            {
                return Some((*id).to_string());
            }
        }
        None
    }
}

fn mock_depots() -> Vec<Depot> {
    vec![
        Depot {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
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
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            name: "//spec".into(),
            time: Some(1_730_000_000),
            depot_type: "spec".into(),
            extra: None,
            map: "//spec/...".into(),
            description: "Type tables, forms, and shared spec definitions.".into(),
            stream_depth: None,
            spec_map: Some("//spec/forms/...".into()),
        },
        Depot {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            name: "//partner".into(),
            time: Some(1_728_777_600),
            depot_type: "remote".into(),
            extra: Some("partner.example.com:1666".into()),
            map: "//partner/...".into(),
            description: "Remote depot mirroring EU partner art drops.".into(),
            stream_depth: None,
            spec_map: None,
        },
    ]
}

fn mock_streams() -> Vec<Stream> {
    vec![
        Stream {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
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
        Stream {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            stream: "//tools/integration".into(),
            update: Some(1_740_172_800),
            access: Some(1_740_259_200),
            owner: "eu-devops".into(),
            name: "integration".into(),
            depot: "tools".into(),
            parent: Some("//tools/main".into()),
            stream_type: "development".into(),
            description: "EU pipeline integration stream for regional releases.".into(),
            options: Some("allsubmit unlocked toparent fromparent mergedown".into()),
            firmer_than_parent: Some("false".into()),
            change_flows_to_parent: Some(true),
            change_flows_from_parent: Some(true),
            base_parent: Some("//tools/main".into()),
            parent_view: Some("inherit".into()),
        },
    ]
}

/// Realistic `p4 -ztag monitor show -a -l` fixtures mirroring the real Helix
/// Core monitor field set (`id`, `status`, `user`, `time`, `prog`, `args`).
/// Every process attributes to a commit server; `-a` reports command
/// arguments in `args`, and the optional fields (`time`, `args`) are
/// exercised. The fixture list is kept sorted newest first across both commit
/// servers.
fn mock_monitor_processes() -> Vec<MonitorProcess> {
    let mut processes = vec![
        MonitorProcess {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            id: 22652,
            status: "R".into(),
            user: "alice".into(),
            time: Some("0:02:41".into()),
            prog: "p4".into(),
            args: Some("submit -c 48233 //game/main/...".into()),
        },
        MonitorProcess {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            id: 8831,
            status: "I".into(),
            user: "franz".into(),
            time: Some("0:15:30".into()),
            prog: "p4".into(),
            args: Some("verify -p //tools/... //tools/depot/...".into()),
        },
        MonitorProcess {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            id: 22410,
            status: "R".into(),
            user: "bob".into(),
            time: Some("1:15:03".into()),
            prog: "p4".into(),
            args: Some("reconcile -a //engine/...".into()),
        },
        // Optional fields stay optional: a process started without arguments
        // (`args` omitted) that has not reported an elapsed time yet.
        MonitorProcess {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            id: 22107,
            status: "R".into(),
            user: "erin".into(),
            time: None,
            prog: "p4".into(),
            args: None,
        },
        MonitorProcess {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            id: 8802,
            status: "B".into(),
            user: "carol".into(),
            time: Some("0:00:48".into()),
            prog: "p4".into(),
            args: Some("populate -p //spec/...".into()),
        },
        MonitorProcess {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            id: 8755,
            status: "P".into(),
            user: "lena".into(),
            time: Some("0:00:00".into()),
            prog: "p4".into(),
            args: Some("copy //tools/legacy/... //tools/...".into()),
        },
    ];
    sort_monitors_newest_first(&mut processes);
    processes
}

/// Realistic `p4 -ztag upgrades` fixtures mirroring the real Helix Core
/// upgrade-step field set (`upgrade`, `state`, plus the optional
/// `began`/`finished` unix epoch timestamps servers only report for steps
/// that started or completed). Steps stay in each server's reported upgrade
/// order; deprecated placeholder steps report only `state`, a running step
/// reports `began` without `finished`, and a `needed` step reports neither.
fn mock_upgrade_steps() -> Vec<UpgradeStep> {
    // Upgrade began timestamps observed on a real Helix Core 2026.2 server.
    const BEGAN: i64 = 1_798_248_565;
    vec![
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "SplitInteg".into(),
            state: "completed".into(),
            began: Some(BEGAN),
            finished: Some(BEGAN + 1),
        },
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "SplitHave".into(),
            state: "completed".into(),
            began: Some(BEGAN + 1),
            finished: Some(BEGAN + 1),
        },
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "IntializeDepotDepot".into(),
            state: "completed".into(),
            began: Some(BEGAN + 1),
            finished: Some(BEGAN + 2),
        },
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "ManglePasswords".into(),
            state: "completed".into(),
            began: Some(BEGAN + 2),
            finished: Some(BEGAN + 2),
        },
        // Deprecated placeholder steps repeat and report only `state`.
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "DeprecatedUpgradeStep".into(),
            state: "completed".into(),
            began: None,
            finished: None,
        },
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "BuildHeadRev".into(),
            state: "completed".into(),
            began: Some(BEGAN + 2),
            finished: Some(BEGAN + 3),
        },
        UpgradeStep {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            upgrade: "PerformUpgrade201".into(),
            state: "completed".into(),
            began: Some(BEGAN + 3),
            finished: Some(BEGAN + 4),
        },
        UpgradeStep {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            upgrade: "SplitInteg".into(),
            state: "completed".into(),
            began: Some(BEGAN),
            finished: Some(BEGAN + 1),
        },
        UpgradeStep {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            upgrade: "SplitHave".into(),
            state: "completed".into(),
            began: Some(BEGAN + 1),
            finished: Some(BEGAN + 1),
        },
        UpgradeStep {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            upgrade: "DeprecatedUpgradeStep".into(),
            state: "completed".into(),
            began: None,
            finished: None,
        },
        // This commit server is mid-upgrade: the running step reports `began`
        // but no `finished` yet.
        UpgradeStep {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            upgrade: "BuildShelfStorageIndex".into(),
            state: "running".into(),
            began: Some(BEGAN + 4),
            finished: None,
        },
        // A step that has not run yet reports neither timestamp.
        UpgradeStep {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            upgrade: "CleanServerLocks".into(),
            state: "needed".into(),
            began: None,
            finished: None,
        },
    ]
}

/// Recent changelists mixing submitted and pending changes across both mock
/// commit servers and every mock depot, mirroring `p4 -ztag changes -l` field
/// semantics. Each changelist carries the `ServerID` of the commit server it
/// was submitted to; [`list_changes`](MockP4Client::list_changes) merges the
/// per-server views newest-first.
/// numbered pending changelists report `status pending` with a creation `time`
/// and `changeType` (real `p4 changes` never reports `status new`).
fn mock_changes() -> Vec<Changelist> {
    vec![
        Changelist {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            change: 48_232,
            time: Some(1_740_172_800),
            user: "franz".into(),
            client: "franz_tools_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//tools/integration/...".into()),
            description: "Promoted regional pipeline images to the EU integration stream.".into(),
        },
        Changelist {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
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
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            change: 48_224,
            time: Some(1_739_654_400),
            user: "erin".into(),
            client: "erin_game_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//game/main/...".into()),
            description: "Integrated r2025.2 release branch fixes into mainline.".into(),
        },
        Changelist {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            change: 48_223,
            time: Some(1_739_568_000),
            user: "lena".into(),
            client: "lena_spec_ws".into(),
            status: "submitted".into(),
            change_type: Some("public".into()),
            path: Some("//spec/...".into()),
            description: "Regionalized spec forms for the EU content review workflow.".into(),
        },
    ]
}

fn mock_sizes() -> Vec<PathSize> {
    vec![
        PathSize {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            path: "//game/...".into(),
            file_count: 142_830,
            file_size: 418_759_311_360,
            block_count: Some(817_889_280),
            error: None,
        },
        PathSize {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            path: "//engine/...".into(),
            file_count: 38_412,
            file_size: 64_424_509_440,
            block_count: Some(125_829_120),
            error: None,
        },
        PathSize {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            path: "//tools/...".into(),
            file_count: 9_145,
            file_size: 4_831_838_208,
            block_count: None,
            error: None,
        },
        PathSize {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            path: "//spec/...".into(),
            file_count: 1_204,
            file_size: 48_234_496,
            block_count: None,
            error: None,
        },
    ]
}

/// Realistic triggers table fixtures for both mock commit servers, shaped
/// like real `p4 -ztag triggers -o` output: one entry per `<name> <type>
/// <path> <command>` table row, with official hyphenated trigger types and a
/// repeated trigger name mapping multiple paths (entries are never
/// deduplicated).
fn mock_triggers() -> Vec<Trigger> {
    vec![
        Trigger {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            index: 0,
            name: "change-submit-notify".into(),
            trigger_type: "change-submit".into(),
            path: "//game/...".into(),
            command: "/usr/local/bin/notify-submit %a %g %p".into(),
            raw: "change-submit-notify change-submit //game/... /usr/local/bin/notify-submit %a %g %p".into(),
        },
        Trigger {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            index: 1,
            name: "pre-publish-validate".into(),
            trigger_type: "change-content".into(),
            path: "//engine/...".into(),
            command: "//engine/tools/validate.sh %a".into(),
            raw: "pre-publish-validate change-content //engine/... //engine/tools/validate.sh %a".into(),
        },
        Trigger {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            index: 2,
            name: "form-in-guard".into(),
            trigger_type: "form-in".into(),
            path: "*".into(),
            command: String::new(),
            raw: "form-in-guard form-in *".into(),
        },
        Trigger {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            index: 0,
            name: "change-submit-audit".into(),
            trigger_type: "change-submit".into(),
            path: "//tools/...".into(),
            command: "/opt/p4/audit-submit %a %d".into(),
            raw: "change-submit-audit change-submit //tools/... /opt/p4/audit-submit %a %d".into(),
        },
        Trigger {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            index: 1,
            name: "change-submit-audit".into(),
            trigger_type: "change-submit".into(),
            path: "//spec/...".into(),
            command: "/opt/p4/audit-submit %a %d".into(),
            raw: "change-submit-audit change-submit //spec/... /opt/p4/audit-submit %a %d".into(),
        },
        Trigger {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            index: 2,
            name: "spec-form-check".into(),
            trigger_type: "spec-init".into(),
            path: "//spec/...".into(),
            command: "//spec/tools/check-form %s".into(),
            raw: "spec-form-check spec-init //spec/... //spec/tools/check-form %s".into(),
        },
    ]
}

fn mock_protect_entry(
    index: usize,
    access: &str,
    kind: &str,
    name: &str,
    host: &str,
    path: &str,
) -> ProtectEntry {
    ProtectEntry {
        index,
        access: access.into(),
        kind: kind.into(),
        name: name.into(),
        host: host.into(),
        path: path.into(),
        raw: format!("{access} {kind} {name} {host} {path}"),
    }
}

fn mock_protect_tables() -> Vec<ProtectTable> {
    vec![
        ProtectTable {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            update: Some("2025/02/19 14:22:10".into()),
            description: Some("US West commit server protections table.".into()),
            sub_protections: Some("0".into()),
            protections: vec![
                mock_protect_entry(0, "write", "user", "*", "*", "//..."),
                mock_protect_entry(1, "super", "user", "p4admin", "10.0.0.0/8", "//..."),
                mock_protect_entry(2, "admin", "group", "release-eng", "*", "//game/rel/..."),
                mock_protect_entry(3, "read", "group", "contractors", "*", "//game/assets/..."),
                mock_protect_entry(
                    4,
                    "write",
                    "group",
                    "engine-team",
                    "10.10.0.0/16",
                    "//engine/...",
                ),
                mock_protect_entry(
                    5,
                    "=open",
                    "group",
                    "contractors",
                    "*",
                    "-//engine/security/...",
                ),
            ],
            error: None,
        },
        ProtectTable {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            update: Some("2025/02/14 09:05:44".into()),
            description: Some("EU Central commit server protections table.".into()),
            sub_protections: Some("0".into()),
            protections: vec![
                mock_protect_entry(0, "write", "user", "*", "*", "//..."),
                mock_protect_entry(1, "super", "user", "p4admin", "*", "//..."),
                mock_protect_entry(2, "read", "group", "eu-qa", "*", "//tools/..."),
                mock_protect_entry(3, "list", "user", "guest", "*", "-//spec/..."),
                mock_protect_entry(4, "read", "group", "partner-sync", "*", "//partner/..."),
            ],
            error: None,
        },
    ]
}

/// License entries mirroring the merged real `p4 -ztag license -o` license
/// spec detail and `p4 -ztag license -u` server usage/limit detail across
/// both mock commit servers. `commit-us-west` is a fully licensed server
/// (both probes succeed); `commit-eu-central` models an **unlicensed**
/// server whose `license -o` probe fails, so it still reports its free-tier
/// `license -u` usage while its spec fields stay empty. Each entry is
/// attributed to the `ServerID` of the commit server that reports it.
fn mock_licenses() -> Vec<License> {
    vec![
        License {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            // `p4 -ztag license -o` spec fields.
            license: Some("osdc".into()),
            license_expires: Some("2027-06-30".into()),
            support_expires: Some("2027-06-30".into()),
            customer: Some("Acme Game Studios".into()),
            application: Some("p4d".into()),
            ip_address: Some("any".into()),
            platform: Some("linux-x64 2023/2".into()),
            users: Some("100".into()),
            clients: Some("200".into()),
            files: Some("500000".into()),
            capabilities: vec!["Perforce".into(), "PerforceApplication".into()],
            // `p4 -ztag license -u` usage/limit fields.
            is_licensed: Some(true),
            user_count: Some(4),
            user_limit: Some(100),
            client_count: Some(12),
            client_limit: Some(200),
            file_count: Some(35_000),
            file_limit: Some(500_000),
            repo_count: Some(2),
            repo_limit: Some(10),
            license_time_remaining: Some("2027-06-30".into()),
        },
        License {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            // Unlicensed: `license -o` failed, so the spec fields are empty.
            license: None,
            license_expires: None,
            support_expires: None,
            customer: None,
            application: None,
            ip_address: None,
            platform: None,
            users: None,
            clients: None,
            files: None,
            capabilities: Vec::new(),
            // `p4 -ztag license -u` still reports the free-tier limits.
            is_licensed: Some(false),
            user_count: Some(3),
            user_limit: Some(5),
            client_count: Some(4),
            client_limit: Some(20),
            file_count: Some(1_200),
            file_limit: Some(50_000),
            repo_count: Some(1),
            repo_limit: Some(1),
            license_time_remaining: None,
        },
    ]
}

/// Realistic Perforce groups spanning both mock commit servers, mirroring the
/// complete `p4 -ztag groups` field set: per-group limits, timeouts, and the
/// `isSubGroup`/`isOwner`/`isUser` role flags. The `ci-runners` group omits
/// the optional `maxMemory`/`user` tags the way some server
/// versions/configurations do.
fn mock_groups() -> Vec<P4Group> {
    vec![
        P4Group {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            group: "gamedevs".into(),
            max_results: Some(50_000),
            max_scan_rows: Some(1_000),
            max_lock_time: Some(120),
            max_open_files: Some(100),
            timeout: Some(300),
            password_timeout: Some(0),
            is_sub_group: Some(false),
            is_owner: Some(true),
            is_user: Some(false),
            max_memory: Some(0),
            user: Some("gamedevs-owner".into()),
        },
        P4Group {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            group: "release-managers".into(),
            max_results: Some(50_000),
            max_scan_rows: Some(1_000),
            max_lock_time: Some(120),
            max_open_files: Some(100),
            timeout: Some(300),
            password_timeout: Some(0),
            is_sub_group: Some(false),
            is_owner: Some(true),
            is_user: Some(false),
            max_memory: Some(0),
            user: None,
        },
        P4Group {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            group: "ci-runners".into(),
            max_results: Some(50_000),
            max_scan_rows: Some(1_000),
            max_lock_time: Some(120),
            max_open_files: Some(100),
            timeout: Some(300),
            password_timeout: Some(0),
            is_sub_group: Some(false),
            is_owner: Some(false),
            is_user: Some(false),
            max_memory: None,
            user: None,
        },
        P4Group {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            group: "eu-devops".into(),
            max_results: Some(25_000),
            max_scan_rows: Some(500),
            max_lock_time: Some(60),
            max_open_files: Some(50),
            timeout: Some(120),
            password_timeout: Some(24),
            is_sub_group: Some(true),
            is_owner: Some(false),
            is_user: Some(false),
            max_memory: Some(0),
            user: Some("franz".into()),
        },
        P4Group {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            group: "tools-team".into(),
            max_results: Some(25_000),
            max_scan_rows: Some(500),
            max_lock_time: Some(60),
            max_open_files: Some(50),
            timeout: Some(120),
            password_timeout: Some(24),
            is_sub_group: Some(false),
            is_owner: Some(true),
            is_user: Some(false),
            max_memory: None,
            user: None,
        },
    ]
}

/// Realistic Perforce users spanning both mock commit servers, mirroring the
/// complete `p4 -ztag users` field set. Human users match the changelist
/// authors above; service/monitor accounts omit the optional `email` and
/// `FullName` fields the way real servers do.
fn mock_users() -> Vec<P4User> {
    vec![
        P4User {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            user: "alice".into(),
            email: Some("alice@example.com".into()),
            full_name: Some("Alice Anderson".into()),
            update: Some(1_738_150_000),
            access: Some(1_740_086_400),
            access_count: Some(4_521),
            user_type: Some("regular".into()),
            auth_method: Some("perforce".into()),
        },
        P4User {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            user: "bob".into(),
            email: Some("bob@example.com".into()),
            full_name: Some("Bob Martinez".into()),
            update: Some(1_737_200_000),
            access: Some(1_740_000_000),
            access_count: Some(3_987),
            user_type: Some("regular".into()),
            auth_method: Some("ldap".into()),
        },
        P4User {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            user: "build-service".into(),
            email: None,
            full_name: None,
            update: Some(1_736_480_000),
            access: Some(1_740_172_800),
            access_count: Some(128_402),
            user_type: Some("service".into()),
            auth_method: Some("none".into()),
        },
        P4User {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            user: "dave".into(),
            email: Some("dave@example.com".into()),
            full_name: Some("Dave Kim".into()),
            update: Some(1_739_000_000),
            access: Some(1_739_900_000),
            access_count: Some(2_154),
            user_type: Some("regular".into()),
            auth_method: Some("perforce".into()),
        },
        P4User {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            user: "erin".into(),
            email: Some("erin@example.com".into()),
            full_name: Some("Erin O'Neill".into()),
            update: Some(1_738_900_000),
            access: Some(1_739_654_400),
            access_count: Some(1_876),
            user_type: Some("regular".into()),
            auth_method: Some("winid".into()),
        },
        P4User {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            user: "p4monitor".into(),
            email: None,
            full_name: None,
            update: Some(1_736_480_000),
            access: Some(1_740_172_800),
            access_count: Some(52_310),
            user_type: Some("monitor".into()),
            auth_method: Some("none".into()),
        },
        P4User {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            user: "carol".into(),
            email: Some("carol@example.com".into()),
            full_name: Some("Carol Novak".into()),
            update: Some(1_738_300_000),
            access: Some(1_739_913_600),
            access_count: Some(3_412),
            user_type: Some("regular".into()),
            auth_method: Some("perforce".into()),
        },
        P4User {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            user: "ci-runner".into(),
            email: None,
            full_name: None,
            update: Some(1_736_480_000),
            access: Some(1_740_172_800),
            access_count: Some(96_755),
            user_type: Some("service".into()),
            auth_method: Some("perforce".into()),
        },
        P4User {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            user: "franz".into(),
            email: Some("franz@example.com".into()),
            full_name: Some("Franz Huber".into()),
            update: Some(1_737_900_000),
            access: Some(1_740_172_800),
            access_count: Some(2_905),
            user_type: Some("regular".into()),
            auth_method: Some("ldap".into()),
        },
        P4User {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            user: "lena".into(),
            email: Some("lena@example.com".into()),
            full_name: Some("Lena Fischer".into()),
            update: Some(1_739_200_000),
            access: Some(1_739_568_000),
            access_count: Some(1_243),
            user_type: Some("regular".into()),
            auth_method: Some("ldap".into()),
        },
    ]
}

/// Realistic Perforce client workspaces spanning both mock commit servers,
/// mirroring the complete `p4 -ztag clients` field set. Workspace names match
/// the `client` values on the changelists above; stream-fed workspaces carry
/// the `Stream` of the stream they spec-feed, and CI/service workspaces omit
/// the optional `Host`, `Root`, `Stream`, and `Description` fields the way
/// real servers do.
fn mock_clients() -> Vec<ClientWorkspace> {
    vec![
        ClientWorkspace {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            client: "alice_game_ws".into(),
            owner: "alice".into(),
            host: Some("alice-workstation".into()),
            root: Some("/Users/alice/depot/game".into()),
            stream: Some("//game/main".into()),
            description: "Alice's main game workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            client_type: Some("writeable".into()),
            stream_at_change: Some(48_100),
            backup: Some("enable".into()),
            client_server_id: Some(COMMIT_US_WEST.into()),
            update: Some(1_738_150_000),
            access: Some(1_740_086_400),
        },
        ClientWorkspace {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            client: "bob_engine_ws".into(),
            owner: "bob".into(),
            host: Some("bob-dev-box".into()),
            root: Some("/home/bob/engine".into()),
            stream: Some("//engine/main".into()),
            description: "Bob's engine development workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            client_type: Some("writeable".into()),
            stream_at_change: None,
            backup: Some("disable".into()),
            client_server_id: None,
            update: Some(1_737_200_000),
            access: Some(1_740_000_000),
        },
        ClientWorkspace {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            client: "dave_engine_ws".into(),
            owner: "dave".into(),
            host: Some("dave-workstation".into()),
            root: Some("C:\\Users\\dave\\engine".into()),
            stream: Some("//engine/dev".into()),
            description: "Dave's engine integration workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            client_type: Some("readonly".into()),
            stream_at_change: None,
            backup: None,
            client_server_id: None,
            update: Some(1_739_000_000),
            access: Some(1_739_900_000),
        },
        ClientWorkspace {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            client: "erin_game_ws".into(),
            owner: "erin".into(),
            host: Some("erin-workstation".into()),
            root: Some("/Users/erin/depot/game".into()),
            stream: Some("//game/dev".into()),
            description: "Erin's gameplay development workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            client_type: Some("writeable".into()),
            stream_at_change: None,
            backup: Some("enable".into()),
            client_server_id: None,
            update: Some(1_738_900_000),
            access: Some(1_739_654_400),
        },
        ClientWorkspace {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            client: "build-service".into(),
            owner: "build-service".into(),
            host: None,
            root: None,
            stream: None,
            description: String::new(),
            options: Some("nocompress unlocked".into()),
            submit_options: Some("submitunchanged+flush".into()),
            line_end: Some("local".into()),
            client_type: None,
            stream_at_change: None,
            backup: None,
            client_server_id: None,
            update: Some(1_736_480_000),
            access: Some(1_740_172_800),
        },
        ClientWorkspace {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            client: "franz_tools_ws".into(),
            owner: "franz".into(),
            host: Some("franz-workstation".into()),
            root: Some("/Users/franz/depot/tools".into()),
            stream: Some("//tools/main".into()),
            description: "Franz's tools workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            client_type: Some("writeable".into()),
            stream_at_change: None,
            backup: Some("disable".into()),
            client_server_id: None,
            update: Some(1_737_900_000),
            access: Some(1_740_172_800),
        },
        ClientWorkspace {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            client: "carol_tools_ws".into(),
            owner: "carol".into(),
            host: Some("carol-workstation".into()),
            root: Some("/home/carol/tools".into()),
            stream: Some("//tools/integration".into()),
            description: "Carol's tools integration workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            client_type: Some("readonly".into()),
            stream_at_change: None,
            backup: None,
            client_server_id: None,
            update: Some(1_738_300_000),
            access: Some(1_739_913_600),
        },
        ClientWorkspace {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            client: "lena_spec_ws".into(),
            owner: "lena".into(),
            host: Some("lena-workstation".into()),
            root: Some("/home/lena/spec".into()),
            // View-based (non-stream) client: real `p4 -ztag clients` omits
            // `Stream` for clients without a stream spec-feed.
            stream: None,
            description: "Lena's spec forms workspace.".into(),
            options: Some("noallwrite noclobber nocompress unlocked nomodtime normdir".into()),
            submit_options: Some("submitunchanged".into()),
            line_end: Some("local".into()),
            // View-based clients omit the optional `Type` field.
            client_type: None,
            stream_at_change: None,
            backup: Some("enable".into()),
            client_server_id: None,
            update: Some(1_739_200_000),
            access: Some(1_739_568_000),
        },
        ClientWorkspace {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            client: "ci-runner".into(),
            owner: "ci-runner".into(),
            host: None,
            root: Some("/var/tmp/ci-runner".into()),
            stream: None,
            description: String::new(),
            options: Some("nocompress unlocked".into()),
            submit_options: Some("submitunchanged+flush".into()),
            line_end: Some("local".into()),
            client_type: None,
            stream_at_change: None,
            backup: None,
            client_server_id: None,
            update: Some(1_736_480_000),
            access: Some(1_740_172_800),
        },
    ]
}

/// Builds one branch/merge provenance entry for the `mock_stream_logs`
/// fixture, mirroring the comma-indexed `how`/`stream`/`field`/
/// `startFromChange`/`endFromChange` sub-fields real `p4 -ztag streamlog`
/// output reports for branch actions.
fn mock_stream_log_branch(
    how: &str,
    stream: &str,
    field: &str,
    start_from_change: &str,
    end_from_change: &str,
) -> StreamLogBranch {
    StreamLogBranch {
        how: Some(how.into()),
        stream: Some(stream.into()),
        field: Some(field.into()),
        start_from_change: Some(start_from_change.into()),
        end_from_change: Some(end_from_change.into()),
    }
}

/// Stream spec histories (`p4 -ztag streamlog`) for every mock stream across
/// both mock commit servers, mirroring real ztag field semantics: revisions
/// are newest-first, the oldest revision of a branched stream carries the
/// `branch into` provenance sub-fields, and unsubmitted spec edits report no
/// `change`/`associatedChange`. Service-created streams omit the `client`
/// field, exactly like real servers omit optional fields.
fn mock_stream_logs() -> Vec<StreamLogEntry> {
    vec![
        StreamLogEntry {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            stream: "//game/main".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(48_100),
                    action: "edit".into(),
                    time: Some(1_740_000_000),
                    user: Some("gamedevs".into()),
                    client: Some("alice_game_ws".into()),
                    associated_change: Some(48_100),
                    description: "Locked Options after the 2025.2 milestone freeze.\nReviewed-by: release-eng.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    change: Some(47_950),
                    action: "edit".into(),
                    time: Some(1_738_800_000),
                    user: Some("gamedevs".into()),
                    client: Some("bob_engine_ws".into()),
                    associated_change: Some(47_950),
                    description: "Enabled toparent change flow for the engine sync.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 2,
                    change: Some(46_000),
                    action: "add".into(),
                    time: Some(1_700_000_000),
                    user: Some("init".into()),
                    // Service-created streams omit the optional `client`.
                    client: None,
                    associated_change: Some(46_000),
                    description: "Stream //game/main saved.".into(),
                    branches: vec![],
                },
            ],
        },
        StreamLogEntry {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            stream: "//game/dev".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(48_020),
                    action: "edit".into(),
                    time: Some(1_739_913_600),
                    user: Some("erin".into()),
                    client: Some("erin_game_ws".into()),
                    associated_change: Some(48_020),
                    description: "Relaxed lockdesc for daytime integration work.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    // Unsubmitted spec edits report no change number.
                    change: None,
                    action: "edit".into(),
                    time: Some(1_739_000_000),
                    user: Some("erin".into()),
                    client: Some("erin_game_ws".into()),
                    associated_change: None,
                    description: "WIP: tighten Options before the release cut.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 2,
                    change: Some(45_200),
                    action: "add".into(),
                    time: Some(1_735_000_000),
                    user: Some("gamedevs".into()),
                    client: Some("bob_engine_ws".into()),
                    associated_change: Some(45_200),
                    description: "Stream //game/dev saved.".into(),
                    branches: vec![mock_stream_log_branch(
                        "branch into", "//game/main", "Paths", "default", "45199",
                    )],
                },
            ],
        },
        StreamLogEntry {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            stream: "//game/rel/r2025.2".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(47_800),
                    action: "edit".into(),
                    time: Some(1_737_168_000),
                    user: Some("release-eng".into()),
                    client: Some("dave_engine_ws".into()),
                    associated_change: Some(47_800),
                    description: "Pinned Options for the 2025.2 shipping milestone.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    change: Some(45_900),
                    action: "add".into(),
                    time: Some(1_736_900_000),
                    user: Some("release-eng".into()),
                    client: Some("dave_engine_ws".into()),
                    associated_change: Some(45_900),
                    description: "Stream //game/rel/r2025.2 saved.".into(),
                    branches: vec![mock_stream_log_branch(
                        "branch into", "//game/dev", "Paths", "default", "45899",
                    )],
                },
            ],
        },
        StreamLogEntry {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            stream: "//engine/main".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(47_500),
                    action: "edit".into(),
                    time: Some(1_736_480_000),
                    user: Some("engine-team".into()),
                    client: Some("bob_engine_ws".into()),
                    associated_change: Some(47_500),
                    description: "Added Description field to the engine mainline spec.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    change: Some(44_000),
                    action: "add".into(),
                    time: Some(1_730_000_000),
                    user: Some("init".into()),
                    client: None,
                    associated_change: Some(44_000),
                    description: "Stream //engine/main saved.".into(),
                    branches: vec![],
                },
            ],
        },
        StreamLogEntry {
            commit_server: COMMIT_US_WEST.into(),
            commit_group: COMMIT_US_WEST.into(),
            server_id: COMMIT_US_WEST.into(),
            stream: "//engine/dev".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(47_450),
                    action: "edit".into(),
                    time: Some(1_736_393_600),
                    user: Some("dave".into()),
                    client: Some("dave_engine_ws".into()),
                    associated_change: Some(47_450),
                    description: "Switched engine dev integration to mergedown.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    change: Some(44_100),
                    action: "add".into(),
                    time: Some(1_730_100_000),
                    user: Some("engine-team".into()),
                    client: Some("bob_engine_ws".into()),
                    associated_change: Some(44_100),
                    description: "Stream //engine/dev saved.".into(),
                    branches: vec![mock_stream_log_branch(
                        "branch into", "//engine/main", "Paths", "default", "44099",
                    )],
                },
            ],
        },
        StreamLogEntry {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            stream: "//tools/main".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(47_300),
                    action: "edit".into(),
                    time: Some(1_733_888_000),
                    user: Some("tools-team".into()),
                    client: Some("franz_tools_ws".into()),
                    associated_change: Some(47_300),
                    description: "Enabled lockdesc on the tools mainline.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    change: Some(43_000),
                    action: "add".into(),
                    time: Some(1_725_000_000),
                    user: Some("init".into()),
                    client: None,
                    associated_change: Some(43_000),
                    description: "Stream //tools/main saved.".into(),
                    branches: vec![],
                },
            ],
        },
        StreamLogEntry {
            commit_server: COMMIT_EU_CENTRAL.into(),
            commit_group: COMMIT_EU_CENTRAL.into(),
            server_id: COMMIT_EU_CENTRAL.into(),
            stream: "//tools/integration".into(),
            revisions: vec![
                StreamLogRevision {
                    revision: 0,
                    change: Some(48_230),
                    action: "edit".into(),
                    time: Some(1_740_172_800),
                    user: Some("eu-devops".into()),
                    client: Some("carol_tools_ws".into()),
                    associated_change: Some(48_230),
                    description: "Widened Paths for the regional release pipeline.".into(),
                    branches: vec![],
                },
                StreamLogRevision {
                    revision: 1,
                    change: Some(46_500),
                    action: "add".into(),
                    time: Some(1_738_000_000),
                    user: Some("eu-devops".into()),
                    client: Some("franz_tools_ws".into()),
                    associated_change: Some(46_500),
                    description: "Stream //tools/integration saved.".into(),
                    // Multiple provenance sub-fields of one revision (several
                    // copied spec fields) are all reported.
                    branches: vec![
                        mock_stream_log_branch(
                            "branch into", "//tools/main", "Paths", "default", "46499",
                        ),
                        mock_stream_log_branch(
                            "branch into", "//tools/main", "Options", "46400", "46499",
                        ),
                    ],
                },
            ],
        },
    ]
}

#[async_trait]
impl P4Client for MockP4Client {
    fn provider_name(&self) -> &'static str {
        "mock"
    }

    async fn list_depots(&self, commit_servers: Option<&[String]>) -> Result<Vec<Depot>, P4Error> {
        Ok(mock_depots()
            .into_iter()
            .filter(|depot| self.matches_filter(&depot.commit_server, commit_servers))
            .map(|mut depot| {
                depot.commit_group = self.commit_group_for(&depot.commit_server);
                depot
            })
            .collect())
    }

    async fn list_streams(
        &self,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Stream>, P4Error> {
        let filter = depot.map(normalize_depot_filter);
        Ok(mock_streams()
            .into_iter()
            .filter(|stream| self.matches_filter(&stream.commit_server, commit_servers))
            .filter(|stream| match &filter {
                Some(depot) => stream.depot == *depot,
                None => true,
            })
            .map(|mut stream| {
                stream.commit_group = self.commit_group_for(&stream.commit_server);
                stream
            })
            .collect())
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
        let filter = match depot {
            Some(raw) => validate_depot_name(raw)?,
            None => String::new(),
        };
        let mut changes: Vec<Changelist> = mock_changes()
            .into_iter()
            .filter(|change| self.matches_filter(&change.commit_server, commit_servers))
            .filter(|change| {
                if filter.is_empty() {
                    return true;
                }
                change
                    .path
                    .as_deref()
                    .is_some_and(|path| path.starts_with(&format!("//{filter}/")))
            })
            .map(|mut change| {
                change.commit_group = self.commit_group_for(&change.commit_server);
                change
            })
            .collect();
        // Mirror the CLI provider: changelists from every commit server are
        // merged newest-first before the limit is applied.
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
        let prefix = spec.trim_end_matches("...");
        Ok(mock_sizes()
            .into_iter()
            .filter(|entry| mock_commit_server_matches(&entry.commit_server, commit_servers))
            .filter(|entry| spec == "//..." || entry.path.starts_with(prefix))
            .collect())
    }

    async fn list_triggers(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Trigger>, P4Error> {
        Ok(mock_triggers()
            .into_iter()
            .filter(|trigger| mock_commit_server_matches(&trigger.commit_server, commit_servers))
            .collect())
    }

    async fn get_protect(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ProtectTable>, P4Error> {
        Ok(mock_protect_tables()
            .into_iter()
            .filter(|table| self.matches_filter(&table.commit_server, commit_servers))
            .map(|mut table| {
                table.commit_group = self.commit_group_for(&table.commit_server);
                table
            })
            .collect())
    }

    async fn list_licenses(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<License>, P4Error> {
        Ok(mock_licenses()
            .into_iter()
            .filter(|license| self.matches_filter(&license.commit_server, commit_servers))
            .map(|mut license| {
                license.commit_group = self.commit_group_for(&license.commit_server);
                license
            })
            .collect())
    }

    async fn list_monitor(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<MonitorProcess>, P4Error> {
        // Mirror the CLI provider: monitor show is read-only across every
        // commit server, merged newest-first, with an optional commit server
        // filter accepting either the ServerID or the p4 server name.
        let monitors = mock_monitor_processes()
            .into_iter()
            .filter(|process| self.matches_filter(&process.commit_server, commit_servers))
            .map(|mut process| {
                process.commit_group = self.commit_group_for(&process.commit_server);
                process
            })
            .collect();
        Ok(monitors)
    }

    async fn list_upgrades(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<UpgradeStep>, P4Error> {
        // Mirror the CLI provider: `p4 upgrades` is read-only across every
        // commit server, each server's steps stay in reported upgrade order,
        // and the optional filter accepts either the ServerID or the p4
        // server name.
        Ok(mock_upgrade_steps()
            .into_iter()
            .filter(|step| self.matches_filter(&step.commit_server, commit_servers))
            .map(|mut step| {
                step.commit_group = self.commit_group_for(&step.commit_server);
                step
            })
            .collect())
    }

    async fn list_users(&self, commit_servers: Option<&[String]>) -> Result<Vec<P4User>, P4Error> {
        Ok(mock_users()
            .into_iter()
            .filter(|user| self.matches_filter(&user.commit_server, commit_servers))
            .map(|mut user| {
                user.commit_group = self.commit_group_for(&user.commit_server);
                user
            })
            .collect())
    }

    async fn list_clients(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ClientWorkspace>, P4Error> {
        Ok(mock_clients()
            .into_iter()
            .filter(|workspace| {
                mock_commit_server_matches(&workspace.commit_server, commit_servers)
            })
            .collect())
    }

    async fn list_stream_logs(
        &self,
        stream: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<StreamLogEntry>, P4Error> {
        // Mirror the CLI provider: validate the stream spec so wildcards,
        // revisions, and flag lookalikes are rejected identically.
        let filter = validate_stream_name(stream.unwrap_or(""))?;
        Ok(mock_stream_logs()
            .into_iter()
            .filter(|entry| mock_commit_server_matches(&entry.commit_server, commit_servers))
            .filter(|entry| match &filter {
                Some(stream) => entry.stream.eq_ignore_ascii_case(stream),
                None => true,
            })
            .map(|mut entry| {
                entry.commit_group = self.commit_group_for(&entry.commit_server);
                entry
            })
            .collect())
    }

    async fn list_groups(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<P4Group>, P4Error> {
        Ok(mock_groups()
            .into_iter()
            .filter(|group| mock_commit_server_matches(&group.commit_server, commit_servers))
            .collect())
    }

    async fn set_commit_group(
        &self,
        server_id: &str,
        current_commit_group: Option<&str>,
        new_commit_group: &str,
    ) -> Result<SetCommitGroupResult, P4Error> {
        let new_label = validate_commit_group_label(new_commit_group)?;
        let Some(resolved_id) = self.resolve_server_id(server_id, current_commit_group) else {
            return Err(P4Error::InvalidInput(format!(
                "unknown commit server {server_id:?}"
            )));
        };
        let previous = self.commit_group_for(&resolved_id);
        self.commit_group_labels
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(resolved_id.clone(), new_label.clone());
        Ok(SetCommitGroupResult {
            server_id: resolved_id,
            previous_commit_group: previous,
            commit_group: new_label,
            property: COMMIT_GROUP_PROPERTY.to_string(),
        })
    }

    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error> {
        let mut servers = vec![
            ServerNode {
                id: "commit-us-west".into(),
                commit_group: COMMIT_US_WEST.into(),
                server_id: "commit-us-west".into(),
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
                commit_group: COMMIT_US_WEST.into(),
                server_id: "edge-us-east".into(),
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
                commit_group: COMMIT_US_WEST.into(),
                server_id: "edge-eu-central".into(),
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
                commit_group: COMMIT_US_WEST.into(),
                server_id: "edge-ap-northeast".into(),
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
                commit_group: COMMIT_US_WEST.into(),
                server_id: "proxy-us-west".into(),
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
                commit_group: COMMIT_US_WEST.into(),
                server_id: "standby-us-west".into(),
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
                commit_group: COMMIT_US_WEST.into(),
                server_id: "build-farm-us-west".into(),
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
                commit_group: COMMIT_EU_CENTRAL.into(),
                server_id: "commit-eu-central".into(),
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
                commit_group: COMMIT_EU_CENTRAL.into(),
                server_id: "edge-ap-southeast".into(),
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
                commit_group: COMMIT_EU_CENTRAL.into(),
                server_id: "broker-eu-central".into(),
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
                commit_group: COMMIT_EU_CENTRAL.into(),
                server_id: "forwarding-ap-south".into(),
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

        for node in &mut servers {
            node.commit_group = self.commit_group_for(&node.commit_group);
        }

        Ok(summarize_servers(self.provider_name(), servers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p4::normalize_commit_server_filter;

    fn filters(raw: Option<&str>) -> Option<Vec<String>> {
        normalize_commit_server_filter(raw)
    }

    /// Every mock depot, stream, and changelist is attributed to one of the two
    /// mock commit servers, and the two servers carry distinct data.
    #[tokio::test]
    async fn mock_entities_are_attributed_to_both_commit_servers() {
        let client = MockP4Client::default();
        let depots = client.list_depots(None).await.expect("depots");
        assert_eq!(depots.len(), 5);
        let us_west: Vec<&str> = depots
            .iter()
            .filter(|depot| depot.commit_server == COMMIT_US_WEST)
            .map(|depot| depot.name.as_str())
            .collect();
        assert_eq!(us_west, vec!["//game", "//engine"]);
        // Every mock entity carries the composite `(commitGroup, serverId)`
        // identity of its commit server alongside the back-compatible
        // `commitServer` field.
        for depot in &depots {
            assert_eq!(depot.commit_group, depot.commit_server);
            assert_eq!(depot.server_id, depot.commit_server);
        }

        let streams = client.list_streams(None, None).await.expect("streams");
        assert_eq!(streams.len(), 7);
        let eu_streams: Vec<&str> = streams
            .iter()
            .filter(|stream| stream.commit_server == COMMIT_EU_CENTRAL)
            .map(|stream| stream.stream.as_str())
            .collect();
        assert_eq!(eu_streams, vec!["//tools/main", "//tools/integration"]);

        let changes = client.list_changes(100, None, None).await.expect("changes");
        assert_eq!(changes.len(), 10);
        for change in &changes {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == change.commit_server),
                "unattributed changelist {}: {}",
                change.change,
                change.commit_server
            );
            assert_eq!(change.commit_group, change.commit_server);
            assert_eq!(change.server_id, change.commit_server);
        }
    }

    /// Every mock upgrade step is attributed to one of the two mock commit
    /// servers, carries the full real `p4 -ztag upgrades` field set
    /// (including the optional `began`/`finished` tags some steps omit), and
    /// answers to `commitServer` filters spelled either as the `ServerID` or
    /// the `p4` server name.
    #[tokio::test]
    async fn mock_upgrades_are_attributed_to_both_commit_servers() {
        let client = MockP4Client::default();
        let upgrades = client.list_upgrades(None).await.expect("upgrades");
        assert!(!upgrades.is_empty());
        for step in &upgrades {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == step.commit_server),
                "unattributed upgrade step {}",
                step.upgrade
            );
            assert_eq!(step.commit_group, step.commit_server);
            assert_eq!(step.server_id, step.commit_server);
        }

        // Both commit servers report the same early steps in upgrade order.
        let us_west: Vec<&str> = upgrades
            .iter()
            .filter(|step| step.commit_server == COMMIT_US_WEST)
            .map(|step| step.upgrade.as_str())
            .collect();
        assert_eq!(
            us_west,
            vec![
                "SplitInteg",
                "SplitHave",
                "IntializeDepotDepot",
                "ManglePasswords",
                "DeprecatedUpgradeStep",
                "BuildHeadRev",
                "PerformUpgrade201",
            ]
        );

        // Completed steps carry `began`/`finished`; steps that never ran keep
        // them `None` instead of failing the record.
        let split_integ = upgrades
            .iter()
            .find(|step| step.commit_server == COMMIT_US_WEST && step.upgrade == "SplitInteg")
            .expect("SplitInteg step");
        assert_eq!(split_integ.state, "completed");
        assert!(split_integ.began.is_some());
        assert!(split_integ.finished.is_some());
        let deprecated = upgrades
            .iter()
            .find(|step| {
                step.commit_server == COMMIT_US_WEST && step.upgrade == "DeprecatedUpgradeStep"
            })
            .expect("DeprecatedUpgradeStep");
        assert_eq!(deprecated.began, None);
        assert_eq!(deprecated.finished, None);

        // `commitServer` filters accept either the ServerID or the p4 server
        // name, like every other mock list.
        let by_server_id = client
            .list_upgrades(filters(Some(COMMIT_EU_CENTRAL)).as_deref())
            .await
            .expect("filtered by server id");
        assert!(!by_server_id.is_empty());
        assert!(by_server_id
            .iter()
            .all(|step| step.commit_server == COMMIT_EU_CENTRAL));
        let by_p4_name = client
            .list_upgrades(filters(Some("p4-commit-01")).as_deref())
            .await
            .expect("filtered by p4 name");
        assert!(!by_p4_name.is_empty());
        assert!(by_p4_name
            .iter()
            .all(|step| step.commit_server == COMMIT_US_WEST));
    }

    /// Every mock group is attributed to one of the two mock commit servers,
    /// carries the full `p4 -ztag groups` field set (including the optional
    /// tags some servers omit), and answers to `commitServer` filters spelled
    /// either as the `ServerID` or the `p4` server name.
    #[tokio::test]
    async fn mock_groups_are_attributed_to_both_commit_servers() {
        let client = MockP4Client::default();
        let groups = client.list_groups(None).await.expect("groups");
        assert_eq!(groups.len(), 5);
        for group in &groups {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == group.commit_server),
                "unattributed group {}",
                group.group
            );
            assert_eq!(group.commit_group, group.commit_server);
            assert_eq!(group.server_id, group.commit_server);
        }

        // Fully populated groups keep every reported field.
        let gamedevs = groups
            .iter()
            .find(|group| group.group == "gamedevs")
            .expect("gamedevs group");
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

        // Groups without the optional tags serialize them as null.
        let runners = groups
            .iter()
            .find(|group| group.group == "ci-runners")
            .expect("ci-runners group");
        assert!(runners.max_memory.is_none());
        assert!(runners.user.is_none());
        assert_eq!(runners.is_owner, Some(false));
    }

    /// `commitServer` filters narrow the mock groups to the matching commit
    /// servers (filters arrive normalized upstream, like every other endpoint);
    /// unknown or empty filters match nothing.
    #[tokio::test]
    async fn mock_groups_filter_by_commit_server() {
        let client = MockP4Client::default();
        let eu = client
            .list_groups(filters(Some("commit-eu-central")).as_deref())
            .await
            .expect("filtered groups");
        assert_eq!(eu.len(), 2);
        assert!(eu
            .iter()
            .all(|group| group.commit_server == "commit-eu-central"));

        // The p4 server-name spelling matches the same servers.
        let by_name = client
            .list_groups(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("filtered groups");
        assert_eq!(by_name.len(), 2);

        // Comma-joined filters are split into multiple servers.
        let both = client
            .list_groups(filters(Some("commit-us-west,commit-eu-central")).as_deref())
            .await
            .expect("filtered groups");
        assert_eq!(both.len(), 5);

        // Unknown identifiers match nothing.
        assert!(client
            .list_groups(filters(Some("nowhere")).as_deref())
            .await
            .unwrap()
            .is_empty());
        // An empty filter list matches nothing.
        assert!(client.list_groups(Some(&[])).await.unwrap().is_empty());
    }

    /// Every mock user is attributed to one of the two mock commit servers,
    /// carries the full `p4 -ztag users` field set (including the optional
    /// fields service accounts omit), and answers to `commitServer` filters
    /// spelled either as the `ServerID` or the `p4` server name.
    #[tokio::test]
    async fn mock_users_are_attributed_to_both_commit_servers() {
        let client = MockP4Client::default();
        let users = client.list_users(None).await.expect("users");
        assert_eq!(users.len(), 10);
        for user in &users {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == user.commit_server),
                "unattributed user {}",
                user.user
            );
            assert_eq!(user.commit_group, user.commit_server);
            assert_eq!(user.server_id, user.commit_server);
        }
        let us_west: Vec<&str> = users
            .iter()
            .filter(|user| user.commit_server == COMMIT_US_WEST)
            .map(|user| user.user.as_str())
            .collect();
        assert_eq!(
            us_west,
            vec!["alice", "bob", "build-service", "dave", "erin", "p4monitor"]
        );

        // Service/monitor accounts omit the optional email/full name fields.
        let service = users
            .iter()
            .find(|user| user.user == "build-service")
            .expect("build-service");
        assert_eq!(service.email, None);
        assert_eq!(service.full_name, None);
        assert_eq!(service.user_type.as_deref(), Some("service"));
        assert_eq!(service.auth_method.as_deref(), Some("none"));

        // `commitServer` filters accept the ServerID or the p4 server name.
        let eu = client
            .list_users(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("filtered users");
        let names: Vec<&str> = eu.iter().map(|user| user.user.as_str()).collect();
        assert_eq!(names, vec!["carol", "ci-runner", "franz", "lena"]);

        assert!(client.list_users(Some(&[])).await.unwrap().is_empty());
        assert!(client
            .list_users(filters(Some("commit-ap-south")).as_deref())
            .await
            .unwrap()
            .is_empty());
    }

    /// Every mock client workspace is attributed to one of the two mock
    /// commit servers, carries the full `p4 -ztag clients` field set
    /// (including the optional fields CI/service clients omit), and answers
    /// to `commitServer` filters spelled either as the `ServerID` or the `p4`
    /// server name.
    #[tokio::test]
    async fn mock_clients_are_attributed_to_both_commit_servers() {
        let client = MockP4Client::default();
        let clients = client.list_clients(None).await.expect("clients");
        assert_eq!(clients.len(), 9);
        for workspace in &clients {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == workspace.commit_server),
                "unattributed workspace {}",
                workspace.client
            );
            assert_eq!(workspace.commit_group, workspace.commit_server);
            assert_eq!(workspace.server_id, workspace.commit_server);
        }
        let us_west: Vec<&str> = clients
            .iter()
            .filter(|workspace| workspace.commit_server == COMMIT_US_WEST)
            .map(|workspace| workspace.client.as_str())
            .collect();
        assert_eq!(
            us_west,
            vec![
                "alice_game_ws",
                "bob_engine_ws",
                "dave_engine_ws",
                "erin_game_ws",
                "build-service"
            ]
        );

        // Stream-fed workspaces mirror the `client` names on mock
        // changelists and carry their spec-feed stream.
        let alice = clients
            .iter()
            .find(|workspace| workspace.client == "alice_game_ws")
            .expect("alice_game_ws");
        assert_eq!(alice.owner, "alice");
        assert_eq!(alice.host.as_deref(), Some("alice-workstation"));
        assert_eq!(alice.stream.as_deref(), Some("//game/main"));
        assert_eq!(
            alice.options.as_deref(),
            Some("noallwrite noclobber nocompress unlocked nomodtime normdir")
        );
        assert_eq!(alice.submit_options.as_deref(), Some("submitunchanged"));
        assert_eq!(alice.line_end.as_deref(), Some("local"));
        assert_eq!(alice.client_type.as_deref(), Some("writeable"));
        assert_eq!(alice.stream_at_change, Some(48_100));
        assert_eq!(alice.backup.as_deref(), Some("enable"));
        assert_eq!(alice.client_server_id.as_deref(), Some(COMMIT_US_WEST));

        // CI/service clients omit the optional host/root/stream/description
        // fields the way real servers do.
        let ci = clients
            .iter()
            .find(|workspace| workspace.client == "build-service")
            .expect("build-service");
        assert_eq!(ci.host, None);
        assert_eq!(ci.root, None);
        assert_eq!(ci.stream, None);
        assert_eq!(ci.description, "");
        // CI/service clients omit the optional conditional fields.
        assert_eq!(ci.client_type, None);
        assert_eq!(ci.stream_at_change, None);
        assert_eq!(ci.backup, None);
        assert_eq!(ci.client_server_id, None);

        // `commitServer` filters accept the ServerID or the p4 server name.
        let eu = client
            .list_clients(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("filtered clients");
        let names: Vec<&str> = eu
            .iter()
            .map(|workspace| workspace.client.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "franz_tools_ws",
                "carol_tools_ws",
                "lena_spec_ws",
                "ci-runner"
            ]
        );

        assert!(client.list_clients(Some(&[])).await.unwrap().is_empty());
        assert!(client
            .list_clients(filters(Some("commit-ap-south")).as_deref())
            .await
            .unwrap()
            .is_empty());
    }

    /// Every mock stream spec history is attributed to one of the two mock
    /// commit servers, carries the complete `p4 -ztag streamlog` field set
    /// (newest-first revisions, branch provenance, and the optional fields
    /// real servers omit), and answers to `stream` / `commitServer` filters.
    #[tokio::test]
    async fn mock_stream_logs_are_attributed_to_both_commit_servers() {
        let client = MockP4Client::default();
        let entries = client
            .list_stream_logs(None, None)
            .await
            .expect("stream logs");
        assert_eq!(entries.len(), 7);
        for entry in &entries {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == entry.commit_server),
                "unattributed stream log {}",
                entry.stream
            );
            assert_eq!(entry.commit_group, entry.commit_server);
            assert_eq!(entry.server_id, entry.commit_server);
            assert!(!entry.revisions.is_empty());
        }
        let us_west: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.commit_server == COMMIT_US_WEST)
            .map(|entry| entry.stream.as_str())
            .collect();
        assert_eq!(
            us_west,
            vec![
                "//game/main",
                "//game/dev",
                "//game/rel/r2025.2",
                "//engine/main",
                "//engine/dev"
            ]
        );

        // The newest revision of a mainline stream carries the full indexed
        // field set; service-created revisions omit the optional client.
        let main = entries
            .iter()
            .find(|entry| entry.stream == "//game/main")
            .expect("//game/main");
        let newest = &main.revisions[0];
        assert_eq!(newest.revision, 0);
        assert_eq!(newest.change, Some(48_100));
        assert_eq!(newest.action, "edit");
        assert_eq!(newest.time, Some(1_740_000_000));
        assert_eq!(newest.user.as_deref(), Some("gamedevs"));
        assert_eq!(newest.client.as_deref(), Some("alice_game_ws"));
        assert_eq!(newest.associated_change, Some(48_100));
        assert_eq!(
            newest.description,
            "Locked Options after the 2025.2 milestone freeze.\nReviewed-by: release-eng."
        );
        assert!(newest.branches.is_empty());
        let oldest = main.revisions.last().expect("add revision");
        assert_eq!(oldest.action, "add");
        assert_eq!(oldest.client, None);

        // Unsubmitted spec edits report no change number.
        let dev = entries
            .iter()
            .find(|entry| entry.stream == "//game/dev")
            .expect("//game/dev");
        let unsubmitted = &dev.revisions[1];
        assert_eq!(unsubmitted.change, None);
        assert_eq!(unsubmitted.associated_change, None);

        // Branched streams report the branch provenance sub-fields; one
        // revision may report several provenance entries.
        let dev_added = dev.revisions.last().expect("add revision");
        assert_eq!(dev_added.branches.len(), 1);
        assert_eq!(dev_added.branches[0].how.as_deref(), Some("branch into"));
        assert_eq!(dev_added.branches[0].stream.as_deref(), Some("//game/main"));
        assert_eq!(dev_added.branches[0].field.as_deref(), Some("Paths"));
        assert_eq!(
            dev_added.branches[0].start_from_change.as_deref(),
            Some("default")
        );
        let integration = entries
            .iter()
            .find(|entry| entry.stream == "//tools/integration")
            .expect("//tools/integration");
        let integration_added = integration.revisions.last().expect("add revision");
        assert_eq!(integration_added.branches.len(), 2);

        // The stream filter accepts the full spec path and the shortened
        // form; unknown streams match nothing.
        let filtered = client
            .list_stream_logs(Some("//game/dev"), None)
            .await
            .expect("filtered stream logs");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].stream, "//game/dev");
        let short = client
            .list_stream_logs(Some("game/dev"), None)
            .await
            .expect("shortened stream filter");
        assert_eq!(short, filtered);
        assert!(client
            .list_stream_logs(Some("//game/nonexistent"), None)
            .await
            .unwrap()
            .is_empty());

        // Wildcards, revisions, and flag lookalikes are rejected identically
        // to the CLI provider.
        for invalid in ["//game/...", "//game/*", "//game/main#have", "-l"] {
            assert!(
                matches!(
                    client.list_stream_logs(Some(invalid), None).await,
                    Err(P4Error::InvalidInput(_))
                ),
                "{invalid} must be rejected"
            );
        }

        // `commitServer` filters accept the ServerID or the p4 server name.
        let eu = client
            .list_stream_logs(None, filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("filtered stream logs");
        let names: Vec<&str> = eu.iter().map(|entry| entry.stream.as_str()).collect();
        assert_eq!(names, vec!["//tools/main", "//tools/integration"]);

        assert!(client
            .list_stream_logs(None, Some(&[]))
            .await
            .unwrap()
            .is_empty());
        assert!(client
            .list_stream_logs(None, filters(Some("commit-ap-south")).as_deref())
            .await
            .unwrap()
            .is_empty());
    }

    /// The mock topology exposes the composite `(commitGroup, serverId)`
    /// identity: each commit server roots its own group, every downstream
    /// node resolves to the `ServerID` of its group's commit root, and a
    /// multi-hop member still belongs to the root's group.
    #[tokio::test]
    async fn mock_topology_exposes_composite_identity() {
        let snapshot = MockP4Client::default()
            .get_topology()
            .await
            .expect("topology");

        assert_eq!(snapshot.groups.len(), 2);
        for group in &snapshot.groups {
            assert_eq!(group.commit_group, group.commit_server.id);
            assert_eq!(group.server_id, group.commit_server.server_id);
            for member in &group.members {
                assert_eq!(member.commit_group, group.commit_group);
                assert_eq!(member.server_id, member.id);
            }
        }

        let group_of = |id: &str| {
            snapshot
                .servers
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("missing server {id}"))
                .commit_group
                .clone()
        };
        assert_eq!(group_of("commit-us-west"), COMMIT_US_WEST);
        assert_eq!(group_of("edge-us-east"), COMMIT_US_WEST);
        assert_eq!(group_of("build-farm-us-west"), COMMIT_US_WEST);
        assert_eq!(group_of("commit-eu-central"), COMMIT_EU_CENTRAL);
        assert_eq!(group_of("broker-eu-central"), COMMIT_EU_CENTRAL);
        // A forwarding replica two hops below an edge still belongs to the
        // commit root's group.
        assert_eq!(group_of("forwarding-ap-south"), COMMIT_EU_CENTRAL);

        let us_west_group = snapshot
            .groups
            .iter()
            .find(|group| group.commit_group == COMMIT_US_WEST)
            .expect("us-west group");
        assert_eq!(us_west_group.member_count, 6);
        let eu_group = snapshot
            .groups
            .iter()
            .find(|group| group.commit_group == COMMIT_EU_CENTRAL)
            .expect("eu group");
        assert_eq!(eu_group.member_count, 3);
    }

    /// `commitServer` filters accept either the server `ServerID` or its `p4`
    /// server name, several at once, and combine with the depot filter.
    #[tokio::test]
    async fn commit_server_filters_narrow_mock_lists() {
        let client = MockP4Client::default();

        let depots = client
            .list_depots(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("depots");
        let names: Vec<&str> = depots.iter().map(|depot| depot.name.as_str()).collect();
        assert_eq!(names, vec!["//tools", "//spec", "//partner"]);
        assert!(depots
            .iter()
            .all(|depot| depot.commit_server == COMMIT_EU_CENTRAL));

        // `None` means "no filter"; an empty filter list matches nothing,
        // and an unknown server matches nothing either.
        assert_eq!(client.list_depots(None).await.unwrap().len(), 5);
        assert_eq!(client.list_depots(Some(&[])).await.unwrap().len(), 0);
        assert!(client
            .list_depots(filters(Some("commit-ap-south")).as_deref())
            .await
            .unwrap()
            .is_empty());

        let streams = client
            .list_streams(Some("//tools"), filters(Some("commit-us-west")).as_deref())
            .await
            .expect("depot + commit server");
        assert!(streams.is_empty(), "the tools depot lives in EU only");

        let streams = client
            .list_streams(
                None,
                filters(Some("commit-us-west,commit-eu-central")).as_deref(),
            )
            .await
            .expect("both commit servers");
        assert_eq!(streams.len(), 7);
    }

    /// Changelists merge newest-first across commit servers before `limit` is
    /// applied, so a small limit still returns the globally newest changes.
    #[tokio::test]
    async fn changes_merge_newest_first_across_commit_servers() {
        let client = MockP4Client::default();
        let changes = client.list_changes(2, None, None).await.expect("changes");
        let numbers: Vec<u64> = changes.iter().map(|change| change.change).collect();
        // 48232 (EU) and 48231 (US west) are the two newest across servers.
        assert_eq!(numbers, vec![48_232, 48_231]);

        let limited = client
            .list_changes(1, None, filters(Some("p4-commit-01")).as_deref())
            .await
            .expect("commit server filter");
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].change, 48_231);
        assert_eq!(limited[0].commit_server, COMMIT_US_WEST);
    }

    /// Every mock trigger is attributed to one of the two mock commit
    /// servers with the composite `(commitGroup, serverId)` identity, and the
    /// fixtures use official hyphenated trigger types. A repeated trigger
    /// name mapping multiple paths is preserved (never deduplicated), and
    /// entries keep their per-server table index.
    #[tokio::test]
    async fn mock_triggers_are_attributed_and_realistic() {
        let client = MockP4Client::default();
        let triggers = client.list_triggers(None).await.expect("triggers");
        assert_eq!(triggers.len(), 6);
        for trigger in &triggers {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == trigger.commit_server),
                "unattributed trigger {}",
                trigger.name
            );
            assert_eq!(trigger.commit_group, trigger.commit_server);
            assert_eq!(trigger.server_id, trigger.commit_server);
            assert!(!trigger.trigger_type.is_empty());
            assert!(!trigger.path.is_empty());
            assert!(!trigger.raw.is_empty());
        }
        let us_west: Vec<&str> = triggers
            .iter()
            .filter(|trigger| trigger.commit_server == COMMIT_US_WEST)
            .map(|trigger| trigger.name.as_str())
            .collect();
        assert_eq!(
            us_west,
            vec![
                "change-submit-notify",
                "pre-publish-validate",
                "form-in-guard"
            ]
        );
        // Repeated-name fixture: `change-submit-audit` maps two paths on the
        // EU commit server and both entries survive.
        let audit: Vec<&Trigger> = triggers
            .iter()
            .filter(|trigger| trigger.name == "change-submit-audit")
            .collect();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0].path, "//tools/...");
        assert_eq!(audit[1].path, "//spec/...");
        assert_eq!(audit[0].index, 0);
        assert_eq!(audit[1].index, 1);
        // Entry without a command still parses with an empty command.
        let sparse = triggers
            .iter()
            .find(|trigger| trigger.name == "form-in-guard")
            .expect("command-less trigger");
        assert_eq!(sparse.command, "");
        assert_eq!(sparse.path, "*");
    }

    /// `commitServer` filters accept either the server `ServerID` or its `p4`
    /// server name when narrowing the mock triggers table.
    #[tokio::test]
    async fn commit_server_filters_narrow_mock_triggers() {
        let client = MockP4Client::default();

        let triggers = client
            .list_triggers(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("triggers");
        let names: Vec<&str> = triggers
            .iter()
            .map(|trigger| trigger.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "change-submit-audit",
                "change-submit-audit",
                "spec-form-check"
            ]
        );
        assert!(triggers
            .iter()
            .all(|trigger| trigger.commit_server == COMMIT_EU_CENTRAL));

        // `None` means "no filter"; an empty filter list matches nothing, and
        // an unknown server matches nothing either.
        assert_eq!(client.list_triggers(None).await.unwrap().len(), 6);
        assert_eq!(client.list_triggers(Some(&[])).await.unwrap().len(), 0);
        assert!(client
            .list_triggers(filters(Some("commit-ap-south")).as_deref())
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn sizes_filter_by_path_and_commit_server() {
        let client = MockP4Client::default();

        let all = client.list_sizes(None, None).await.expect("sizes");
        assert_eq!(all.len(), 4);
        for entry in &all {
            assert_eq!(entry.commit_group, entry.commit_server);
            assert_eq!(entry.server_id, entry.commit_server);
            assert!(entry.error.is_none());
        }

        let game = client
            .list_sizes(Some("game"), None)
            .await
            .expect("game size");
        assert_eq!(game.len(), 1);
        assert_eq!(game[0].path, "//game/...");
        assert_eq!(game[0].commit_server, COMMIT_US_WEST);

        let eu = client
            .list_sizes(Some("//..."), filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("eu sizes");
        assert_eq!(eu.len(), 2);
        assert!(eu
            .iter()
            .all(|entry| entry.commit_server == COMMIT_EU_CENTRAL));

        let invalid = client.list_sizes(Some("//game#have"), None).await;
        assert!(matches!(invalid, Err(P4Error::InvalidInput(_))));
    }

    #[tokio::test]
    async fn mock_protect_tables_support_commit_server_filter() {
        let client = MockP4Client::default();
        let all = client.get_protect(None).await.expect("all protect tables");
        assert_eq!(all.len(), 2);
        for table in &all {
            assert_eq!(table.commit_group, table.commit_server);
            assert_eq!(table.server_id, table.commit_server);
            assert!(!table.protections.is_empty());
            assert!(table.error.is_none());
        }

        let filtered = client
            .get_protect(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("filtered protect tables");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].commit_server, COMMIT_EU_CENTRAL);
    }

    /// Every mock license entry is one merged spec+usage entry attributed to
    /// one of the two mock commit servers: the licensed server carries both
    /// `license -o` spec fields and `license -u` usage fields, the unlicensed
    /// server only its usage fields, and `commitServer` filters narrow the
    /// list by either the `ServerID` or the `p4` server name.
    #[tokio::test]
    async fn mock_licenses_are_attributed_and_filterable() {
        let client = MockP4Client::default();
        let licenses = client.list_licenses(None).await.expect("licenses");
        assert_eq!(licenses.len(), 2);
        for license in &licenses {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == license.commit_server),
                "unattributed license entry {:?}",
                license.license
            );
            assert_eq!(license.commit_group, license.commit_server);
            assert_eq!(license.server_id, license.commit_server);
        }

        // The licensed server merges both probes: spec fields and usage
        // fields are all present.
        let us_west = licenses
            .iter()
            .find(|license| license.commit_server == COMMIT_US_WEST)
            .expect("us-west license");
        assert_eq!(us_west.license.as_deref(), Some("osdc"));
        assert!(us_west.customer.is_some());
        assert!(!us_west.capabilities.is_empty());
        assert_eq!(us_west.is_licensed, Some(true));
        assert!(us_west.user_limit.is_some() && us_west.file_limit.is_some());

        // The unlicensed server failed `license -o` but still reports its
        // `license -u` free-tier usage.
        let eu = licenses
            .iter()
            .find(|license| license.commit_server == COMMIT_EU_CENTRAL)
            .expect("eu license");
        assert_eq!(eu.is_licensed, Some(false));
        assert_eq!(eu.user_limit, Some(5));
        assert_eq!(eu.client_limit, Some(20));
        assert!(eu.license.is_none() && eu.license_expires.is_none());
        assert!(eu.capabilities.is_empty());

        // The `p4` server name spelling filters exactly like the `ServerID`.
        let filtered = client
            .list_licenses(filters(Some("p4-commit-02")).as_deref())
            .await
            .expect("eu licenses");
        assert_eq!(filtered.len(), 1);
        assert!(filtered
            .iter()
            .all(|license| license.commit_server == COMMIT_EU_CENTRAL));

        // An unknown commit server matches nothing; an empty filter list
        // matches nothing either.
        assert!(client
            .list_licenses(filters(Some("commit-nowhere")).as_deref())
            .await
            .unwrap()
            .is_empty());
        assert!(client.list_licenses(Some(&[])).await.unwrap().is_empty());
    }

    /// Monitor processes merge newest-first across commit servers and carry
    /// the same composite `(commitGroup, serverId)` identity as every other
    /// mock entity.
    #[tokio::test]
    async fn monitor_processes_merge_newest_first_and_attribute_servers() {
        let client = MockP4Client::default();
        let monitors = client.list_monitor(None).await.expect("monitors");
        assert_eq!(monitors.len(), 6);
        assert!(monitors.windows(2).all(|pair| pair[0].id >= pair[1].id));
        for process in &monitors {
            assert!(
                MOCK_COMMIT_SERVERS
                    .iter()
                    .any(|(id, _)| *id == process.commit_server),
                "unattributed monitor {}: {}",
                process.id,
                process.commit_server
            );
            assert_eq!(process.commit_group, process.commit_server);
            assert_eq!(process.server_id, process.commit_server);
        }

        let top = &monitors[0];
        assert_eq!(top.id, 22652);
        assert_eq!(top.status, "R");
        assert_eq!(top.user, "alice");
        assert_eq!(top.time.as_deref(), Some("0:02:41"));
        assert_eq!(top.prog, "p4");
        assert_eq!(top.args.as_deref(), Some("submit -c 48233 //game/main/..."));

        // Optional fields stay optional when the server omits them.
        let bare = monitors
            .iter()
            .find(|process| process.user == "erin")
            .expect("bare process");
        assert!(bare.time.is_none());
        assert!(bare.args.is_none());
    }

    /// `commitServer` filters accept either the ServerID or the `p4` server
    /// name, several at once; an unknown server matches nothing.
    #[tokio::test]
    async fn monitor_processes_filter_by_commit_server() {
        let client = MockP4Client::default();

        let us_west = client
            .list_monitor(filters(Some("p4-commit-01")).as_deref())
            .await
            .expect("filtered monitors");
        assert_eq!(us_west.len(), 3);
        assert!(us_west
            .iter()
            .all(|process| process.commit_server == COMMIT_US_WEST));

        let both = client
            .list_monitor(filters(Some("commit-us-west,commit-eu-central")).as_deref())
            .await
            .expect("both commit servers");
        assert_eq!(both.len(), 6);

        let unknown = client
            .list_monitor(filters(Some("commit-ap-south")).as_deref())
            .await
            .expect("unknown filter");
        assert!(unknown.is_empty());
    }

    /// Relabeling a mock commit group updates topology, depots, streams,
    /// changelists, and users in memory and lets filters match the new label.
    #[tokio::test]
    async fn set_commit_group_relabels_mock_entities_in_memory() {
        let client = MockP4Client::default();

        let result = client
            .set_commit_group(COMMIT_US_WEST, Some(COMMIT_US_WEST), "studio-us-west")
            .await
            .expect("relabel");
        assert_eq!(result.server_id, COMMIT_US_WEST);
        assert_eq!(result.previous_commit_group, COMMIT_US_WEST);
        assert_eq!(result.commit_group, "studio-us-west");
        assert_eq!(result.property, COMMIT_GROUP_PROPERTY);

        let snapshot = client.get_topology().await.expect("topology");
        let group = snapshot
            .groups
            .iter()
            .find(|g| g.server_id == COMMIT_US_WEST)
            .expect("us-west group");
        assert_eq!(group.commit_group, "studio-us-west");
        assert!(group
            .members
            .iter()
            .all(|member| member.commit_group == "studio-us-west"));

        let depots = client
            .list_depots(filters(Some("studio-us-west")).as_deref())
            .await
            .expect("depots by new label");
        assert_eq!(depots.len(), 2);
        assert!(depots
            .iter()
            .all(|depot| depot.commit_group == "studio-us-west"));

        let users = client
            .list_users(filters(Some("studio-us-west")).as_deref())
            .await
            .expect("users by new label");
        assert_eq!(users.len(), 6);
        assert!(users
            .iter()
            .all(|user| user.commit_group == "studio-us-west"));

        // Invalid labels and unknown servers fail with InvalidInput.
        assert!(matches!(
            client
                .set_commit_group(COMMIT_US_WEST, None, "bad/label")
                .await,
            Err(P4Error::InvalidInput(_))
        ));
        assert!(matches!(
            client
                .set_commit_group("unknown-commit", None, "valid-label")
                .await,
            Err(P4Error::InvalidInput(_))
        ));
    }

    /// `resolve_server_id` follows the same disambiguation order as
    /// `CliP4Client::set_commit_group`: an explicit `server_id` needle wins
    /// over `currentCommitGroup`, and the current label is only a fallback.
    #[tokio::test]
    async fn set_commit_group_prefers_server_id_over_current_commit_group() {
        let client = MockP4Client::default();

        // A `currentCommitGroup` describing a different server never
        // overrides the explicit `server_id` needle.
        let result = client
            .set_commit_group(COMMIT_US_WEST, Some(COMMIT_EU_CENTRAL), "studio-us-west")
            .await
            .expect("relabel");
        assert_eq!(result.server_id, COMMIT_US_WEST);

        // A `server_id` matching no commit server falls back to the current
        // commit-group label.
        let result = client
            .set_commit_group("p4-commit-99", Some(COMMIT_EU_CENTRAL), "studio-eu")
            .await
            .expect("fallback relabel");
        assert_eq!(result.server_id, COMMIT_EU_CENTRAL);
    }
}
