#!/usr/bin/env python3
"""Validate p4-sandbox/topology.json and generate a Docker Compose YAML file.

Uses Python 3 standard library only so it can run in minimal environments.
"""

from __future__ import annotations

import argparse
import json
import re
import socket
import sys
from pathlib import Path
from typing import Any

DEFAULT_TOPOLOGY_PATH = Path(__file__).resolve().parent / "topology.json"

REQUIRED_SECTIONS = ("commits", "edges", "replicas", "proxies", "brokers", "swarm")
VALID_REPLICA_TYPES = ("forwarding", "build", "readonly")
UNLICENSED_MAX_USERS = 5
UNLICENSED_MAX_CLIENTS = 20

SERVICE_ID_RE = re.compile(r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*$")

# (topology section, host port key) for every service that publishes a port.
HOST_PORT_SECTIONS = (
    ("commits", "port"),
    ("edges", "port"),
    ("replicas", "port"),
    ("proxies", "port"),
    ("brokers", "port"),
    ("swarm", "httpPort"),
)

DEFAULT_PROBE_HOST = "127.0.0.1"
MAX_PORT = 65535


class TopologyError(ValueError):
    """Raised when a topology configuration fails schema or reference checks."""


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _require_non_empty_str(item: dict[str, Any], key: str, ctx: str) -> str:
    value = item.get(key)
    if not isinstance(value, str) or not value.strip():
        raise TopologyError(f"{ctx}: '{key}' must be a non-empty string")
    return value.strip()


def _require_port(item: dict[str, Any], key: str, ctx: str) -> int:
    value = item.get(key)
    if not _is_int(value) or not (1 <= value <= 65535):
        raise TopologyError(
            f"{ctx}: '{key}' must be an integer port between 1 and 65535"
        )
    return value


def _require_positive_int(item: dict[str, Any], key: str, ctx: str) -> int:
    value = item.get(key)
    if not _is_int(value) or value < 1:
        raise TopologyError(f"{ctx}: '{key}' must be a positive integer")
    return value


def _require_bool(item: dict[str, Any], key: str, ctx: str) -> bool:
    value = item.get(key)
    if not isinstance(value, bool):
        raise TopologyError(f"{ctx}: '{key}' must be a boolean")
    return value


def _register_id_and_port(
    service_id: str,
    port: int,
    seen_ids: dict[str, str],
    seen_ports: dict[int, str],
    section: str,
    ctx: str,
) -> None:
    if not SERVICE_ID_RE.match(service_id):
        raise TopologyError(
            f"{ctx}: invalid id '{service_id}' (must match {SERVICE_ID_RE.pattern})"
        )
    if service_id in seen_ids:
        raise TopologyError(
            f"{ctx}: duplicate id '{service_id}' (already used in {seen_ids[service_id]})"
        )
    if port in seen_ports:
        raise TopologyError(
            f"{ctx}: duplicate port {port} (already used by '{seen_ports[port]}')"
        )
    seen_ids[service_id] = section
    seen_ports[port] = service_id


def _parse_target_p4_port(
    raw: str,
    known_ports: dict[str, int],
    ctx: str,
) -> tuple[str, int]:
    """Resolve a Swarm targetP4Port reference (service id or [proto:]id:port)."""
    value = raw.strip()
    for prefix in ("ssl:", "tcp:"):
        if value.startswith(prefix):
            value = value[len(prefix) :]
            break

    if ":" in value:
        host, port_str = value.rsplit(":", 1)
        if not host or not port_str.isdigit():
            raise TopologyError(
                f"{ctx}: invalid targetP4Port '{raw}' (expected '<id>' or '<id>:<port>')"
            )
        port = int(port_str)
        if host not in known_ports:
            raise TopologyError(
                f"{ctx}: targetP4Port '{raw}' references unknown service '{host}'"
            )
        if known_ports[host] != port:
            raise TopologyError(
                f"{ctx}: targetP4Port '{raw}' port {port} does not match "
                f"'{host}' port {known_ports[host]}"
            )
        return host, port

    if value not in known_ports:
        raise TopologyError(
            f"{ctx}: targetP4Port '{raw}' references unknown service '{value}'"
        )
    return value, known_ports[value]


def _detect_replica_cycles(replica_parents: dict[str, str]) -> None:
    """Detect cycles in replica -> replica replicatingFrom chains."""
    for start in replica_parents:
        visited: set[str] = set()
        curr: str | None = start
        while curr in replica_parents:
            if curr in visited:
                raise TopologyError(
                    f"replicas: detected replicatingFrom cycle involving '{curr}'"
                )
            visited.add(curr)
            curr = replica_parents[curr]


def load_topology(path: Path) -> dict[str, Any]:
    """Read and parse a topology JSON file."""
    with path.open("r", encoding="utf-8") as fh:
        data = json.load(fh)
    if not isinstance(data, dict):
        raise TopologyError("topology root must be a JSON object")
    return data


def validate_topology(topology: dict[str, Any]) -> list[str]:
    """Validate a topology dict and return a list of warning messages.

    Raises TopologyError if any structural, uniqueness, or reference rule fails.
    """
    if not isinstance(topology, dict):
        raise TopologyError("topology root must be a JSON object")

    for section in REQUIRED_SECTIONS:
        if section not in topology:
            raise TopologyError(f"missing required top-level key '{section}'")
        if not isinstance(topology[section], list):
            raise TopologyError(f"top-level key '{section}' must be an array")

    warnings: list[str] = []
    seen_ids: dict[str, str] = {}
    seen_ports: dict[int, str] = {}
    service_ports: dict[str, int] = {}

    commit_ids: set[str] = set()
    edge_ids: set[str] = set()
    replica_ids: set[str] = set()
    proxy_ids: set[str] = set()
    broker_ids: set[str] = set()

    # Pass 1: validate individual records, IDs, and ports.
    for idx, item in enumerate(topology["commits"]):
        ctx = f"commits[{idx}]"
        if not isinstance(item, dict):
            raise TopologyError(f"{ctx}: must be an object")
        sid = _require_non_empty_str(item, "id", ctx)
        port = _require_port(item, "port", ctx)
        _require_non_empty_str(item, "p4dVersion", ctx)
        _require_non_empty_str(item, "superUser", ctx)
        max_users = _require_positive_int(item, "maxUsers", ctx)
        max_clients = _require_positive_int(item, "maxClients", ctx)
        _require_bool(item, "sampleDepot", ctx)
        _register_id_and_port(sid, port, seen_ids, seen_ports, "commits", ctx)
        commit_ids.add(sid)
        service_ports[sid] = port

        if max_users > UNLICENSED_MAX_USERS:
            warnings.append(
                f"{ctx} ({sid}): maxUsers={max_users} exceeds unlicensed limit "
                f"({UNLICENSED_MAX_USERS}); a Perforce license is required"
            )
        if max_clients > UNLICENSED_MAX_CLIENTS:
            warnings.append(
                f"{ctx} ({sid}): maxClients={max_clients} exceeds unlicensed limit "
                f"({UNLICENSED_MAX_CLIENTS}); a Perforce license is required"
            )

    for idx, item in enumerate(topology["edges"]):
        ctx = f"edges[{idx}]"
        if not isinstance(item, dict):
            raise TopologyError(f"{ctx}: must be an object")
        sid = _require_non_empty_str(item, "id", ctx)
        port = _require_port(item, "port", ctx)
        _require_non_empty_str(item, "parentCommit", ctx)
        _require_non_empty_str(item, "region", ctx)
        _register_id_and_port(sid, port, seen_ids, seen_ports, "edges", ctx)
        edge_ids.add(sid)
        service_ports[sid] = port

    for idx, item in enumerate(topology["replicas"]):
        ctx = f"replicas[{idx}]"
        if not isinstance(item, dict):
            raise TopologyError(f"{ctx}: must be an object")
        sid = _require_non_empty_str(item, "id", ctx)
        port = _require_port(item, "port", ctx)
        rep_type = _require_non_empty_str(item, "type", ctx)
        if rep_type not in VALID_REPLICA_TYPES:
            allowed = ", ".join(VALID_REPLICA_TYPES)
            raise TopologyError(
                f"{ctx}: invalid replica type '{rep_type}' (expected one of: {allowed})"
            )
        _require_non_empty_str(item, "replicatingFrom", ctx)
        _register_id_and_port(sid, port, seen_ids, seen_ports, "replicas", ctx)
        replica_ids.add(sid)
        service_ports[sid] = port

    for idx, item in enumerate(topology["proxies"]):
        ctx = f"proxies[{idx}]"
        if not isinstance(item, dict):
            raise TopologyError(f"{ctx}: must be an object")
        sid = _require_non_empty_str(item, "id", ctx)
        port = _require_port(item, "port", ctx)
        _require_non_empty_str(item, "target", ctx)
        _register_id_and_port(sid, port, seen_ids, seen_ports, "proxies", ctx)
        proxy_ids.add(sid)
        service_ports[sid] = port

    for idx, item in enumerate(topology["brokers"]):
        ctx = f"brokers[{idx}]"
        if not isinstance(item, dict):
            raise TopologyError(f"{ctx}: must be an object")
        sid = _require_non_empty_str(item, "id", ctx)
        port = _require_port(item, "port", ctx)
        _require_non_empty_str(item, "target", ctx)
        _register_id_and_port(sid, port, seen_ids, seen_ports, "brokers", ctx)
        broker_ids.add(sid)
        service_ports[sid] = port

    for idx, item in enumerate(topology["swarm"]):
        ctx = f"swarm[{idx}]"
        if not isinstance(item, dict):
            raise TopologyError(f"{ctx}: must be an object")
        sid = _require_non_empty_str(item, "id", ctx)
        http_port = _require_port(item, "httpPort", ctx)
        _require_non_empty_str(item, "targetP4Port", ctx)
        _register_id_and_port(sid, http_port, seen_ids, seen_ports, "swarm", ctx)

    # Pass 2: validate cross-service references.
    for idx, item in enumerate(topology["edges"]):
        ctx = f"edges[{idx}] ({item['id']})"
        parent = item["parentCommit"].strip()
        if parent not in commit_ids:
            raise TopologyError(
                f"{ctx}: parentCommit '{parent}' does not match any commit server id"
            )

    replica_targets = commit_ids | edge_ids | replica_ids
    replica_parents: dict[str, str] = {}
    for idx, item in enumerate(topology["replicas"]):
        sid = item["id"].strip()
        ctx = f"replicas[{idx}] ({sid})"
        upstream = item["replicatingFrom"].strip()
        if upstream == sid:
            raise TopologyError(f"{ctx}: replicatingFrom cannot reference itself")
        if upstream not in replica_targets:
            raise TopologyError(
                f"{ctx}: replicatingFrom '{upstream}' does not match any commit, "
                "edge, or replica id"
            )
        replica_parents[sid] = upstream
    _detect_replica_cycles(replica_parents)

    proxy_targets = commit_ids | edge_ids | replica_ids | broker_ids
    for idx, item in enumerate(topology["proxies"]):
        sid = item["id"].strip()
        ctx = f"proxies[{idx}] ({sid})"
        target = item["target"].strip()
        if target == sid:
            raise TopologyError(f"{ctx}: target cannot reference itself")
        if target not in proxy_targets:
            raise TopologyError(
                f"{ctx}: target '{target}' does not match any commit, edge, "
                "replica, or broker id"
            )

    broker_targets = commit_ids | edge_ids | replica_ids | proxy_ids
    for idx, item in enumerate(topology["brokers"]):
        sid = item["id"].strip()
        ctx = f"brokers[{idx}] ({sid})"
        target = item["target"].strip()
        if target == sid:
            raise TopologyError(f"{ctx}: target cannot reference itself")
        if target not in broker_targets:
            raise TopologyError(
                f"{ctx}: target '{target}' does not match any commit, edge, "
                "replica, or proxy id"
            )

    for idx, item in enumerate(topology["swarm"]):
        ctx = f"swarm[{idx}] ({item['id']})"
        _parse_target_p4_port(item["targetP4Port"], service_ports, ctx)

    return warnings


def _yaml_quote(value: str) -> str:
    escaped = value.replace("\\", "\\\\").replace('"', '\\"')
    return f'"{escaped}"'


def port_env_var(service_id: str) -> str:
    """Derive the overridable host-port env var name for a service id.

    Example: 'p4-commit-01' -> 'P4_COMMIT_01_PORT'.
    """
    normalized = re.sub(r"[^A-Za-z0-9]", "_", service_id).upper()
    return f"{normalized}_PORT"


def resolve_host_ports(
    topology: dict[str, Any], base_port: int | None = None
) -> dict[str, int]:
    """Map every service id to its effective host port.

    When ``base_port`` is given, the entire topology is shifted so the
    lowest configured host port becomes ``base_port``.
    """
    host_ports: dict[str, int] = {}
    for section, key in HOST_PORT_SECTIONS:
        for item in topology.get(section, []):
            if isinstance(item, dict) and "id" in item and key in item:
                host_ports[item["id"].strip()] = item[key]

    if base_port is not None and host_ports:
        delta = base_port - min(host_ports.values())
        if delta != 0:
            shifted: dict[str, int] = {}
            for sid, port in host_ports.items():
                new_port = port + delta
                if not (1 <= new_port <= MAX_PORT):
                    raise TopologyError(
                        f"--base-port {base_port} would shift '{sid}' port {port} "
                        f"to {new_port}, outside the valid port range 1-{MAX_PORT}"
                    )
                shifted[sid] = new_port
            host_ports = shifted
    return host_ports


def host_port_mapping(service_id: str, host_port: int, container_port: int) -> str:
    """Render an overridable Docker Compose port mapping.

    Example: '${P4_COMMIT_01_PORT:-1666}:1666'
    """
    return f"${{{port_env_var(service_id)}:-{host_port}}}:{container_port}"


def port_is_available(host: str = DEFAULT_PROBE_HOST, port: int = 0) -> bool:
    """Probe whether a TCP port is free by attempting to connect to it."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.settimeout(0.5)
        try:
            sock.connect((host, port))
        except OSError:
            return True
        return False


def next_available_port(
    start: int, host: str = DEFAULT_PROBE_HOST, max_port: int = MAX_PORT
) -> int | None:
    """Return the first free port at or after ``start``, or None if none found."""
    for candidate in range(max(1, start), max_port + 1):
        if port_is_available(host, candidate):
            return candidate
    return None


def check_host_ports(
    topology: dict[str, Any],
    base_port: int | None = None,
    host: str = DEFAULT_PROBE_HOST,
) -> tuple[list[str], list[str]]:
    """Probe each configured host port and report availability.

    Returns (conflict_warnings, report_lines). Each conflict warning suggests
    the next available port and the env var override to use.
    """
    host_ports = resolve_host_ports(topology, base_port)
    warnings: list[str] = []
    report: list[str] = []
    for sid, port in host_ports.items():
        if port_is_available(host, port):
            report.append(f"{sid}: port {port} on {host} is free")
            continue
        nxt = next_available_port(port + 1, host)
        if nxt is None:
            suggestion = "no free port found above it"
        else:
            suggestion = (
                f"suggest port {nxt} "
                f"(or override with {port_env_var(sid)}={nxt})"
            )
        warnings.append(
            f"{sid}: host port {port} is already in use on {host}; {suggestion}"
        )
        report.append(
            f"{sid}: port {port} on {host} is already in use; {suggestion}"
        )
    return warnings, report


def _append_service_common(
    lines: list[str],
    service_id: str,
    image: str,
    ports: list[str],
    env: dict[str, str],
    depends_on: list[str] | None = None,
    volumes: list[str] | None = None,
) -> None:
    lines.append(f"  {service_id}:")
    lines.append(f"    image: {image}")
    lines.append(f"    container_name: {service_id}")
    if depends_on:
        lines.append("    depends_on:")
        for dep in depends_on:
            lines.append(f"      - {dep}")
    lines.append("    ports:")
    for mapping in ports:
        lines.append(f"      - {_yaml_quote(mapping)}")
    lines.append("    environment:")
    for key, val in env.items():
        lines.append(f"      {key}: {_yaml_quote(val)}")
    if volumes:
        lines.append("    volumes:")
        for vol in volumes:
            lines.append(f"      - {vol}")
    lines.append("    networks:")
    lines.append("      - p4-sandbox")
    lines.append("    restart: unless-stopped")


def generate_compose(
    topology: dict[str, Any], base_port: int | None = None
) -> str:
    """Validate topology and render a Docker Compose YAML string.

    Host ports are emitted as overridable expressions
    (e.g. '${P4_COMMIT_01_PORT:-1666}:1666'); ``base_port`` shifts the
    entire topology so the lowest host port becomes ``base_port``.
    """
    validate_topology(topology)
    host_ports = resolve_host_ports(topology, base_port)

    service_ports: dict[str, int] = {}
    commit_versions: dict[str, str] = {}
    for section in ("commits", "edges", "replicas", "proxies", "brokers"):
        for item in topology[section]:
            service_ports[item["id"].strip()] = item["port"]
    for item in topology["commits"]:
        commit_versions[item["id"].strip()] = item["p4dVersion"].strip()

    default_p4d_version = (
        next(iter(commit_versions.values())) if commit_versions else "2025.2"
    )

    lines: list[str] = [
        "# Generated by p4-sandbox/generate_compose.py — do not edit directly.",
        "services:",
    ]
    named_volumes: list[str] = []

    for item in topology["commits"]:
        sid = item["id"].strip()
        port = item["port"]
        version = item["p4dVersion"].strip()
        vol_name = f"{sid}-data"
        named_volumes.append(vol_name)
        _append_service_common(
            lines,
            service_id=sid,
            image=f"perforce/helix-p4d:{version}",
            ports=[host_port_mapping(sid, host_ports[sid], port)],
            env={
                "P4_SERVER_ROLE": "commit",
                "P4_SERVER_ID": sid,
                "P4PORT": f"0.0.0.0:{port}",
                "P4D_VERSION": version,
                "P4_SUPER_USER": item["superUser"].strip(),
                "P4_MAX_USERS": str(item["maxUsers"]),
                "P4_MAX_CLIENTS": str(item["maxClients"]),
                "P4_SAMPLE_DEPOT": "true" if item["sampleDepot"] else "false",
            },
            volumes=[f"{vol_name}:/opt/perforce/servers"],
        )

    for item in topology["edges"]:
        sid = item["id"].strip()
        port = item["port"]
        parent = item["parentCommit"].strip()
        parent_port = service_ports[parent]
        version = commit_versions.get(parent, default_p4d_version)
        vol_name = f"{sid}-data"
        named_volumes.append(vol_name)
        _append_service_common(
            lines,
            service_id=sid,
            image=f"perforce/helix-p4d:{version}",
            ports=[host_port_mapping(sid, host_ports[sid], port)],
            depends_on=[parent],
            env={
                "P4_SERVER_ROLE": "edge",
                "P4_SERVER_ID": sid,
                "P4PORT": f"0.0.0.0:{port}",
                "P4_PARENT_COMMIT": parent,
                "P4_TARGET_PORT": f"{parent}:{parent_port}",
                "P4_REGION": item["region"].strip(),
            },
            volumes=[f"{vol_name}:/opt/perforce/servers"],
        )

    for item in topology["replicas"]:
        sid = item["id"].strip()
        port = item["port"]
        upstream = item["replicatingFrom"].strip()
        upstream_port = service_ports[upstream]
        version = commit_versions.get(upstream, default_p4d_version)
        vol_name = f"{sid}-data"
        named_volumes.append(vol_name)
        _append_service_common(
            lines,
            service_id=sid,
            image=f"perforce/helix-p4d:{version}",
            ports=[host_port_mapping(sid, host_ports[sid], port)],
            depends_on=[upstream],
            env={
                "P4_SERVER_ROLE": "replica",
                "P4_SERVER_ID": sid,
                "P4_REPLICA_TYPE": item["type"].strip(),
                "P4PORT": f"0.0.0.0:{port}",
                "P4_REPLICATING_FROM": upstream,
                "P4_TARGET_PORT": f"{upstream}:{upstream_port}",
            },
            volumes=[f"{vol_name}:/opt/perforce/servers"],
        )

    for item in topology["proxies"]:
        sid = item["id"].strip()
        port = item["port"]
        target = item["target"].strip()
        target_port = service_ports[target]
        vol_name = f"{sid}-cache"
        named_volumes.append(vol_name)
        _append_service_common(
            lines,
            service_id=sid,
            image=f"perforce/helix-p4p:{default_p4d_version}",
            ports=[host_port_mapping(sid, host_ports[sid], port)],
            depends_on=[target],
            env={
                "P4_SERVER_ROLE": "proxy",
                "P4_SERVER_ID": sid,
                "P4P_PORT": str(port),
                "P4P_TARGET": f"{target}:{target_port}",
            },
            volumes=[f"{vol_name}:/opt/perforce/cache"],
        )

    for item in topology["brokers"]:
        sid = item["id"].strip()
        port = item["port"]
        target = item["target"].strip()
        target_port = service_ports[target]
        _append_service_common(
            lines,
            service_id=sid,
            image=f"perforce/helix-p4broker:{default_p4d_version}",
            ports=[host_port_mapping(sid, host_ports[sid], port)],
            depends_on=[target],
            env={
                "P4_SERVER_ROLE": "broker",
                "P4_SERVER_ID": sid,
                "P4BROKER_PORT": str(port),
                "P4BROKER_TARGET": f"{target}:{target_port}",
            },
        )

    for item in topology["swarm"]:
        sid = item["id"].strip()
        http_port = item["httpPort"]
        target_id, target_port = _parse_target_p4_port(
            item["targetP4Port"], service_ports, f"swarm ({sid})"
        )
        _append_service_common(
            lines,
            service_id=sid,
            image="perforce/helix-swarm:latest",
            ports=[host_port_mapping(sid, host_ports[sid], 80)],
            depends_on=[target_id],
            env={
                "P4_SERVER_ROLE": "swarm",
                "SWARM_ID": sid,
                "SWARM_HTTP_PORT": str(http_port),
                "SWARM_P4_PORT": f"{target_id}:{target_port}",
            },
        )

    lines.append("")
    lines.append("networks:")
    lines.append("  p4-sandbox:")
    lines.append("    driver: bridge")

    if named_volumes:
        lines.append("")
        lines.append("volumes:")
        for vol_name in named_volumes:
            lines.append(f"  {vol_name}:")

    return "\n".join(lines) + "\n"


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Validate p4-sandbox topology JSON and generate Docker Compose YAML."
    )
    parser.add_argument(
        "--input",
        "-i",
        type=Path,
        default=DEFAULT_TOPOLOGY_PATH,
        help=f"Path to topology JSON (default: {DEFAULT_TOPOLOGY_PATH})",
    )
    parser.add_argument(
        "--output",
        "-o",
        type=Path,
        default=None,
        help="Optional output path for generated docker-compose YAML (default: stdout)",
    )
    parser.add_argument(
        "--validate-only",
        action="store_true",
        help="Validate topology without emitting Docker Compose YAML",
    )
    parser.add_argument(
        "--check-ports",
        action="store_true",
        help=(
            "Probe each configured host port on 127.0.0.1 and report whether "
            "it is free or already in use, suggesting the next available port"
        ),
    )
    parser.add_argument(
        "--base-port",
        type=int,
        default=None,
        help=(
            "Shift all host ports so the lowest configured port becomes this "
            "value (useful for multi-commit deployments on busy machines)"
        ),
    )
    parser.add_argument(
        "--no-port-check",
        action="store_true",
        help="Skip the automatic host port availability probe",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        topology = load_topology(args.input)
        warnings = validate_topology(topology)
        for warning in warnings:
            print(f"WARNING: {warning}", file=sys.stderr)
        if args.base_port is not None and not (1 <= args.base_port <= MAX_PORT):
            raise TopologyError(
                f"--base-port must be between 1 and {MAX_PORT}"
            )
        if not args.no_port_check:
            port_warnings, report = check_host_ports(
                topology, base_port=args.base_port
            )
            for warning in port_warnings:
                print(f"WARNING: {warning}", file=sys.stderr)
            if args.check_ports:
                for line in report:
                    print(line)
                return 1 if port_warnings else 0
        if args.validate_only:
            return 0
        compose_yaml = generate_compose(topology, base_port=args.base_port)
        if args.output is not None:
            args.output.write_text(compose_yaml, encoding="utf-8")
        else:
            sys.stdout.write(compose_yaml)
    except (TopologyError, OSError, json.JSONDecodeError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
