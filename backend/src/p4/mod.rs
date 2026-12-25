pub mod cli;
pub mod mock;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum P4Error {
    #[error("p4 CLI execution failed: {0}")]
    CommandFailed(String),
    #[error("failed to parse p4 output: {0}")]
    ParseError(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ServerRole {
    CommitServer,
    EdgeServer,
    ForwardingReplica,
    BuildReplica,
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
    pub healthy_servers: usize,
    pub degraded_servers: usize,
    pub offline_servers: usize,
    pub total_active_users: u32,
    pub total_active_commands: u32,
    pub max_replication_lag_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopologySnapshot {
    pub provider: String,
    pub summary: TopologySummary,
    pub servers: Vec<ServerNode>,
}

#[async_trait]
pub trait P4Client: Send + Sync {
    fn provider_name(&self) -> &'static str;
    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error>;
}

pub fn summarize_servers(provider: &str, servers: Vec<ServerNode>) -> TopologySnapshot {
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

    TopologySnapshot {
        provider: provider.to_string(),
        summary: TopologySummary {
            total_servers,
            healthy_servers,
            degraded_servers,
            offline_servers,
            total_active_users,
            total_active_commands,
            max_replication_lag_ms,
        },
        servers,
    }
}
