"""Unit tests for p4-sandbox/topology.json and generate_compose.py."""

from __future__ import annotations

import copy
import json
import socket
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from typing import Iterator

SANDBOX_DIR = Path(__file__).resolve().parent
if str(SANDBOX_DIR) not in sys.path:
    sys.path.insert(0, str(SANDBOX_DIR))

import generate_compose as gc  # noqa: E402


def _make_commit(
    sid: str = "p4-commit-01",
    port: int = 1666,
    version: str = "2026.2",
    super_user: str = "bruno",
    max_users: int = 5,
    max_clients: int = 20,
    sample_depot: bool = True,
    seed_mode: str = "sample-depot",
) -> dict:
    return {
        "id": sid,
        "port": port,
        "p4dVersion": version,
        "superUser": super_user,
        "maxUsers": max_users,
        "maxClients": max_clients,
        "sampleDepot": sample_depot,
        "seedMode": seed_mode,
    }


def _full_topology() -> dict:
    return {
        "commits": [
            _make_commit("p4-commit-01", 1666),
            _make_commit("p4-commit-02", 1667, sample_depot=False, seed_mode="studio"),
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

        self.assertEqual(len(topology["commits"]), 2)
        commit = topology["commits"][0]
        self.assertEqual(commit["id"], "p4-commit-01")
        self.assertEqual(commit["port"], 1666)
        self.assertEqual(commit["p4dVersion"], "2026.2")
        self.assertEqual(commit["superUser"], "bruno")
        self.assertEqual(commit["maxUsers"], 5)
        self.assertEqual(commit["maxClients"], 20)
        self.assertTrue(commit["sampleDepot"])
        self.assertEqual(commit["seedMode"], "sample-depot")

        # Issue #80: second commit server with the synthetic studio seed.
        commit2 = topology["commits"][1]
        self.assertEqual(commit2["id"], "p4-commit-02")
        self.assertEqual(commit2["port"], 1668)
        self.assertEqual(commit2["p4dVersion"], "2026.2")
        self.assertEqual(commit2["superUser"], "bruno")
        self.assertEqual(commit2["maxUsers"], 5)
        self.assertEqual(commit2["maxClients"], 20)
        self.assertFalse(commit2["sampleDepot"])
        self.assertEqual(commit2["seedMode"], "studio")

        for section in ("edges", "replicas", "proxies", "brokers", "swarm"):
            self.assertEqual(topology[section], [])

        yaml_out = gc.generate_compose(topology)
        self.assertIn("services:", yaml_out)
        self.assertIn("p4-commit-01:", yaml_out)
        self.assertIn('"${P4_COMMIT_01_PORT:-1666}:1666"', yaml_out)
        self.assertIn("p4-commit-02:", yaml_out)
        self.assertIn('"${P4_COMMIT_02_PORT:-1668}:1668"', yaml_out)
        self.assertIn("perforce/helix-p4d:2026.2", yaml_out)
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
        self.assertIn('"${P4_SWARM_01_PORT:-8080}:80"', yaml_out)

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

    def test_overridable_port_syntax_for_all_services(self) -> None:
        topology = _full_topology()
        yaml_out = gc.generate_compose(topology)
        expected_mappings = [
            '"${P4_COMMIT_01_PORT:-1666}:1666"',
            '"${P4_COMMIT_02_PORT:-1667}:1667"',
            '"${P4_EDGE_US_WEST_PORT:-1668}:1668"',
            '"${P4_EDGE_EU_CENTRAL_PORT:-1669}:1669"',
            '"${P4_REP_FWD_01_PORT:-1670}:1670"',
            '"${P4_REP_BUILD_01_PORT:-1671}:1671"',
            '"${P4_REP_RO_01_PORT:-1672}:1672"',
            '"${P4_PROXY_01_PORT:-1673}:1673"',
            '"${P4_BROKER_01_PORT:-1674}:1674"',
            '"${P4_SWARM_01_PORT:-8080}:80"',
        ]
        for mapping in expected_mappings:
            self.assertIn(mapping, yaml_out)

    def test_base_port_shifts_entire_topology(self) -> None:
        topology = _full_topology()
        yaml_out = gc.generate_compose(topology, base_port=2000)
        # Lowest configured port 1666 becomes 2000 -> delta 334.
        self.assertIn('"${P4_COMMIT_01_PORT:-2000}:1666"', yaml_out)
        self.assertIn('"${P4_COMMIT_02_PORT:-2001}:1667"', yaml_out)
        self.assertIn('"${P4_EDGE_US_WEST_PORT:-2002}:1668"', yaml_out)
        self.assertIn('"${P4_SWARM_01_PORT:-8414}:80"', yaml_out)
        # Container-internal ports and cross-service references are unchanged.
        self.assertIn('P4PORT: "0.0.0.0:1666"', yaml_out)
        self.assertIn('P4_TARGET_PORT: "p4-commit-01:1666"', yaml_out)

    def test_base_port_out_of_range_rejected(self) -> None:
        topology = _full_topology()
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.generate_compose(topology, base_port=65000)
        self.assertIn("--base-port", str(ctx.exception))

    def test_cli_base_port_argument(self) -> None:
        topo_path = SANDBOX_DIR / "topology.json"
        with tempfile.TemporaryDirectory() as tmpdir:
            out_path = Path(tmpdir) / "docker-compose.yml"
            rc = gc.main(
                [
                    "--input",
                    str(topo_path),
                    "--output",
                    str(out_path),
                    "--base-port",
                    "3000",
                    "--no-port-check",
                ]
            )
            self.assertEqual(rc, 0)
            content = out_path.read_text(encoding="utf-8")
            self.assertIn('"${P4_COMMIT_01_PORT:-3000}:1666"', content)

    def test_missing_section_rejected(self) -> None:
        topology = copy.deepcopy(_full_topology())
        del topology["swarm"]
        with self.assertRaises(gc.TopologyError) as ctx:
            gc.validate_topology(topology)
        self.assertIn("swarm", str(ctx.exception))


class TestHostPortChecks(unittest.TestCase):
    def _free_port(self) -> int:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.bind(("127.0.0.1", 0))
            return sock.getsockname()[1]

    @contextmanager
    def _listening_port(self) -> Iterator[int]:
        """Yield a port that is actively bound and listening on 127.0.0.1."""
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.bind(("127.0.0.1", 0))
            sock.listen(1)
            yield sock.getsockname()[1]

    def test_port_is_available_when_free(self) -> None:
        port = self._free_port()
        self.assertTrue(gc.port_is_available("127.0.0.1", port))

    def test_port_not_available_when_listening(self) -> None:
        with self._listening_port() as port:
            self.assertFalse(gc.port_is_available("127.0.0.1", port))

    def test_next_available_port_skips_in_use(self) -> None:
        with self._listening_port() as port:
            nxt = gc.next_available_port(port, "127.0.0.1")
            self.assertIsNotNone(nxt)
            self.assertGreater(nxt, port)
            self.assertTrue(gc.port_is_available("127.0.0.1", nxt))

    def test_check_host_ports_reports_conflict(self) -> None:
        with self._listening_port() as port:
            topology = _full_topology()
            topology["commits"][0]["port"] = port
            warnings, report = gc.check_host_ports(topology)
            conflict_warnings = [w for w in warnings if f"port {port}" in w]
            self.assertEqual(len(conflict_warnings), 1)
            self.assertIn("already in use", conflict_warnings[0])
            self.assertIn("suggest port", conflict_warnings[0])
            self.assertIn(f"p4-commit-01: port {port} on 127.0.0.1", "\n".join(report))

    def test_check_host_ports_only_reports_occupied_port(self) -> None:
        with self._listening_port() as port:
            topology = copy.deepcopy(_full_topology())
            topology["commits"][0]["port"] = port
            warnings, report = gc.check_host_ports(topology)
            self.assertEqual(len(warnings), 1)
            self.assertTrue(any("is free" in line for line in report))

    def test_cli_check_ports_exit_code_on_conflict(self) -> None:
        with self._listening_port() as port:
            topology = _full_topology()
            topology["commits"][0]["port"] = port
            with tempfile.TemporaryDirectory() as tmpdir:
                topo_path = Path(tmpdir) / "topology.json"
                topo_path.write_text(json.dumps(topology), encoding="utf-8")
                rc = gc.main(["--input", str(topo_path), "--check-ports"])
                self.assertEqual(rc, 1)


if __name__ == "__main__":
    unittest.main()
