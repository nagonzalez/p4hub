"""Unit tests for p4-sandbox/topology.json and generate_compose.py."""

from __future__ import annotations

import copy
import sys
import tempfile
import unittest
from pathlib import Path

SANDBOX_DIR = Path(__file__).resolve().parent
if str(SANDBOX_DIR) not in sys.path:
    sys.path.insert(0, str(SANDBOX_DIR))

import generate_compose as gc  # noqa: E402


def _make_commit(
    sid: str = "p4-commit-01",
    port: int = 1666,
    version: str = "2025.2",
    super_user: str = "bruno",
    max_users: int = 5,
    max_clients: int = 20,
    sample_depot: bool = True,
) -> dict:
    return {
        "id": sid,
        "port": port,
        "p4dVersion": version,
        "superUser": super_user,
        "maxUsers": max_users,
        "maxClients": max_clients,
        "sampleDepot": sample_depot,
    }


def _full_topology() -> dict:
    return {
        "commits": [
            _make_commit("p4-commit-01", 1666),
            _make_commit("p4-commit-02", 1667, sample_depot=False),
        ],
        "edges": [
            {
                "id": "p4-edge-us-west",
                "port": 1668,
                "parentCommit": "p4-commit-01",
                "region": "us-west-2",
            },
            {
                "id": "p4-edge-eu-central",
                "port": 1669,
                "parentCommit": "p4-commit-02",
                "region": "eu-central-1",
            },
        ],
        "replicas": [
            {
                "id": "p4-rep-fwd-01",
                "port": 1670,
                "type": "forwarding",
                "replicatingFrom": "p4-commit-01",
            },
            {
                "id": "p4-rep-build-01",
                "port": 1671,
                "type": "build",
                "replicatingFrom": "p4-edge-us-west",
            },
            {
                "id": "p4-rep-ro-01",
                "port": 1672,
                "type": "readonly",
                "replicatingFrom": "p4-rep-fwd-01",
            },
        ],
        "proxies": [
            {
                "id": "p4-proxy-01",
                "port": 1673,
                "target": "p4-commit-01",
            },
        ],
        "brokers": [
            {
                "id": "p4-broker-01",
                "port": 1674,
                "target": "p4-proxy-01",
            },
        ],
        "swarm": [
            {
                "id": "p4-swarm-01",
                "httpPort": 8080,
                "targetP4Port": "p4-broker-01:1674",
            },
        ],
    }


class TestTopology(unittest.TestCase):
    def test_default_poc_topology_is_valid(self) -> None:
        topo_path = SANDBOX_DIR / "topology.json"
        topology = gc.load_topology(topo_path)

        warnings = gc.validate_topology(topology)
        self.assertEqual(warnings, [])

        self.assertEqual(len(topology["commits"]), 1)
        commit = topology["commits"][0]
        self.assertEqual(commit["id"], "p4-commit-01")
        self.assertEqual(commit["port"], 1666)
        self.assertEqual(commit["p4dVersion"], "2025.2")
        self.assertEqual(commit["superUser"], "bruno")
        self.assertEqual(commit["maxUsers"], 5)
        self.assertEqual(commit["maxClients"], 20)
        self.assertTrue(commit["sampleDepot"])

        for section in ("edges", "replicas", "proxies", "brokers", "swarm"):
            self.assertEqual(topology[section], [])

        yaml_out = gc.generate_compose(topology)
        self.assertIn("services:", yaml_out)
        self.assertIn("p4-commit-01:", yaml_out)
        self.assertIn('"1666:1666"', yaml_out)
        self.assertIn("perforce/helix-p4d:2025.2", yaml_out)
        self.assertIn("networks:", yaml_out)
        self.assertIn("volumes:", yaml_out)

    def test_full_multi_service_topology(self) -> None:
        topology = _full_topology()
        warnings = gc.validate_topology(topology)
        self.assertEqual(warnings, [])

        yaml_out = gc.generate_compose(topology)
        expected_services = [
            "p4-commit-01",
            "p4-commit-02",
            "p4-edge-us-west",
            "p4-edge-eu-central",
            "p4-rep-fwd-01",
            "p4-rep-build-01",
            "p4-rep-ro-01",
            "p4-proxy-01",
            "p4-broker-01",
            "p4-swarm-01",
        ]
        for svc in expected_services:
            self.assertIn(f"  {svc}:", yaml_out)

        self.assertIn('P4_REGION: "us-west-2"', yaml_out)
        self.assertIn('P4_REPLICA_TYPE: "forwarding"', yaml_out)
        self.assertIn('P4_REPLICA_TYPE: "build"', yaml_out)
        self.assertIn('P4_REPLICA_TYPE: "readonly"', yaml_out)
        self.assertIn('P4P_TARGET: "p4-commit-01:1666"', yaml_out)
        self.assertIn('P4BROKER_TARGET: "p4-proxy-01:1673"', yaml_out)
        self.assertIn('SWARM_P4_PORT: "p4-broker-01:1674"', yaml_out)
        self.assertIn('"8080:80"', yaml_out)

    def test_max_users_warning_for_unlicensed_mode(self) -> None:
        topology = gc.load_topology(SANDBOX_DIR / "topology.json")
        topology["commits"][0]["maxUsers"] = 10
        warnings = gc.validate_topology(topology)
        self.assertTrue(any("maxUsers=10" in w for w in warnings))

    def test_duplicate_id_rejected(self) -> None:
        topology = _full_topology()
        topology["edges"][0]["id"] = "p4-commit-01"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("duplicate id", str(ctx.exception))

    def test_duplicate_port_rejected(self) -> None:
        topology = _full_topology()
        topology["edges"][0]["port"] = 1666
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("duplicate port", str(ctx.exception))

    def test_duplicate_swarm_port_rejected(self) -> None:
        topology = _full_topology()
        topology["swarm"][0]["httpPort"] = 1666
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("duplicate port", str(ctx.exception))

    def test_invalid_port_range_rejected(self) -> None:
        topology = gc.load_topology(SANDBOX_DIR / "topology.json")
        topology["commits"][0]["port"] = 70000
        with self.assertRaises(gc.TopologyError):
            gc.validate_topology(topology)

    def test_invalid_edge_parent_commit_rejected(self) -> None:
        topology = _full_topology()
        topology["edges"][0]["parentCommit"] = "nonexistent-commit"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("parentCommit", str(ctx.exception))

    def test_invalid_edge_parent_pointing_to_edge_rejected(self) -> None:
        topology = _full_topology()
        topology["edges"][0]["parentCommit"] = "p4-edge-eu-central"
        with self.assertRaises(gc.TopologyError):
            gc.validate_topology(topology)

    def test_invalid_replica_type_rejected(self) -> None:
        topology = _full_topology()
        topology["replicas"][0]["type"] = "standby"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("replica type", str(ctx.exception))

    def test_invalid_replica_upstream_rejected(self) -> None:
        topology = _full_topology()
        topology["replicas"][0]["replicatingFrom"] = "ghost-server"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("replicatingFrom", str(ctx.exception))

    def test_replica_cycle_rejected(self) -> None:
        topology = _full_topology()
        topology["replicas"][0]["replicatingFrom"] = "p4-rep-ro-01"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("cycle", str(ctx.exception))

    def test_invalid_proxy_target_rejected(self) -> None:
        topology = _full_topology()
        topology["proxies"][0]["target"] = "missing-target"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("target", str(ctx.exception))

    def test_invalid_broker_target_rejected(self) -> None:
        topology = _full_topology()
        topology["brokers"][0]["target"] = "missing-target"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("target", str(ctx.exception))

    def test_invalid_swarm_target_rejected(self) -> None:
        topology = _full_topology()
        topology["swarm"][0]["targetP4Port"] = "unknown-host:1666"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("targetP4Port", str(ctx.exception))

    def test_swarm_target_port_mismatch_rejected(self) -> None:
        topology = _full_topology()
        topology["swarm"][0]["targetP4Port"] = "p4-commit-01:9999"
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("does not match", str(ctx.exception))

    def test_cli_output_file(self) -> None:
        topo_path = SANDBOX_DIR / "topology.json"
        with tempfile.TemporaryDirectory() as tmpdir:
            out_path = Path(tmpdir) / "docker-compose.yml"
            rc = gc.main(["--input", str(topo_path), "--output", str(out_path)])
            self.assertEqual(rc, 0)
            content = out_path.read_text(encoding="utf-8")
            self.assertIn("p4-commit-01:", content)

    def test_missing_section_rejected(self) -> None:
        topology = copy.deepcopy(_full_topology())
        del topology["swarm"]
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("swarm", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
