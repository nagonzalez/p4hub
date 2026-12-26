#!/usr/bin/env python3
"""Unit tests for scripts/factory.py."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import factory  # noqa: E402


def _completed(
    returncode: int,
    stdout: str = "",
    stderr: str = "",
) -> subprocess.CompletedProcess[str]:
    return subprocess.CompletedProcess(
        args=["gh"],
        returncode=returncode,
        stdout=stdout,
        stderr=stderr,
    )


class ArmAutoMergeTests(unittest.TestCase):
    def test_auto_merge_succeeds_without_fallback(self) -> None:
        with (
            mock.patch.object(factory, "run", return_value=_completed(0)) as mock_run,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.arm_auto_merge(
                "https://github.com/nagonzalez/p4hub/pull/94",
                label="PR #94",
                auto_ok_msg="Armed GitHub auto-merge (squash) after review approval.",
            )

        self.assertTrue(ok)
        self.assertEqual(mock_run.call_count, 1)
        mock_run.assert_called_once_with(
            [
                "gh",
                "pr",
                "merge",
                "https://github.com/nagonzalez/p4hub/pull/94",
                "--repo",
                factory.REPO,
                "--auto",
                "--squash",
                "--delete-branch",
            ],
            cwd=None,
            check=False,
        )
        mock_log.assert_called_once_with(
            "[PR #94] Armed GitHub auto-merge (squash) after review approval."
        )

    def test_clean_status_falls_back_to_immediate_squash_merge(self) -> None:
        pr_url = "https://github.com/nagonzalez/p4hub/pull/94"
        worktree = Path("/tmp/worktree-94")
        with (
            mock.patch.object(
                factory,
                "run",
                side_effect=[
                    _completed(
                        1,
                        stderr=(
                            "GraphQL: Pull request Pull request is in clean status "
                            "(enablePullRequestAutoMerge)"
                        ),
                    ),
                    _completed(0),
                ],
            ) as mock_run,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.arm_auto_merge(
                pr_url,
                label="PR #94",
                cwd=worktree,
                auto_ok_msg="Armed GitHub auto-merge (squash) after review approval.",
            )

        self.assertTrue(ok)
        self.assertEqual(mock_run.call_count, 2)
        self.assertEqual(
            mock_run.call_args_list[0],
            mock.call(
                [
                    "gh",
                    "pr",
                    "merge",
                    pr_url,
                    "--repo",
                    factory.REPO,
                    "--auto",
                    "--squash",
                    "--delete-branch",
                ],
                cwd=worktree,
                check=False,
            ),
        )
        self.assertEqual(
            mock_run.call_args_list[1],
            mock.call(
                [
                    "gh",
                    "pr",
                    "merge",
                    pr_url,
                    "--repo",
                    factory.REPO,
                    "--squash",
                    "--delete-branch",
                ],
                cwd=worktree,
                check=False,
            ),
        )
        logged = [call.args[0] for call in mock_log.call_args_list]
        self.assertTrue(any("in clean status" in msg for msg in logged))
        self.assertTrue(any("Immediately squash-merged" in msg for msg in logged))

    def test_clean_status_fallback_failure_returns_false(self) -> None:
        pr_url = "https://github.com/nagonzalez/p4hub/pull/94"
        with (
            mock.patch.object(
                factory,
                "run",
                side_effect=[
                    _completed(1, stderr="Pull request is in clean status"),
                    _completed(1, stderr="merge conflict"),
                ],
            ) as mock_run,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.arm_auto_merge(pr_url, label="PR #94")

        self.assertFalse(ok)
        self.assertEqual(mock_run.call_count, 2)
        logged = [call.args[0] for call in mock_log.call_args_list]
        self.assertTrue(any("Immediate squash-merge failed" in msg for msg in logged))
        self.assertTrue(any("merge conflict" in msg for msg in logged))

    def test_clean_status_in_stdout_triggers_fallback(self) -> None:
        pr_url = "https://github.com/nagonzalez/p4hub/pull/95"
        with (
            mock.patch.object(
                factory,
                "run",
                side_effect=[
                    _completed(1, stdout="Pull request is IN CLEAN STATUS"),
                    _completed(0),
                ],
            ) as mock_run,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.arm_auto_merge(pr_url, label="PR #95")

        self.assertTrue(ok)
        self.assertEqual(mock_run.call_count, 2)

    def test_other_error_does_not_fallback(self) -> None:
        pr_url = "https://github.com/nagonzalez/p4hub/pull/96"
        with (
            mock.patch.object(
                factory,
                "run",
                return_value=_completed(1, stderr="GraphQL: Auto merge is not allowed"),
            ) as mock_run,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.arm_auto_merge(
                pr_url,
                label="PR #96",
                fail_prefix="Could not arm auto-merge",
            )

        self.assertFalse(ok)
        self.assertEqual(mock_run.call_count, 1)
        mock_log.assert_called_once_with(
            "[PR #96] Could not arm auto-merge: GraphQL: Auto merge is not allowed"
        )


class ParseIssueDependenciesTests(unittest.TestCase):
    def test_parses_depends_on_and_blocked_by_directives(self) -> None:
        body = (
            "Some prose mentioning #42 is not a dependency.\n\n"
            "Depends-On: #98\n"
            "Blocked-By: #97, #98\n"
            "> depends-on: #100\n"
        )
        self.assertEqual(
            factory.parse_issue_dependencies(body, self_number=101),
            [98, 97, 100],
        )

    def test_ignores_self_reference_and_dedupes(self) -> None:
        body = "Depends-On: #101, #101, #99\nBlocked-By: #99"
        self.assertEqual(
            factory.parse_issue_dependencies(body, self_number=101), [99]
        )

    def test_no_directives_yields_empty(self) -> None:
        self.assertEqual(factory.parse_issue_dependencies("Fixes the parser #7"), [])
        self.assertEqual(factory.parse_issue_dependencies(None), [])

    def test_ignores_directives_inside_fenced_code_blocks(self) -> None:
        body = (
            "Example syntax (do not copy):\n\n"
            "```markdown\n"
            "Depends-On: #999\n"
            "```\n\n"
            "Real directive below:\n\n"
            "Blocked-By: #98\n"
        )
        self.assertEqual(factory.parse_issue_dependencies(body), [98])

    def test_ignores_cross_repo_refs_and_zero(self) -> None:
        body = (
            "Depends-On: other-org/other-repo#123, #0\n"
            "Blocked-By: #5 #123\n"
        )
        self.assertEqual(factory.parse_issue_dependencies(body), [5, 123])


class IsOpenIssueTests(unittest.TestCase):
    def test_fails_closed_on_missing_or_unknown_state(self) -> None:
        self.assertTrue(factory._is_open_issue(None))
        self.assertTrue(factory._is_open_issue({}))
        self.assertTrue(factory._is_open_issue({"state": None}))
        self.assertTrue(factory._is_open_issue({"state": "WEIRD"}))
        self.assertFalse(factory._is_open_issue({"state": "CLOSED"}))
        self.assertFalse(factory._is_open_issue({"state": "closed"}))
        self.assertTrue(factory._is_open_issue({"state": "OPEN"}))


def _meta(
    num: int,
    state: str = "OPEN",
    body: str = "",
    labels: set | None = None,
    author: str = "nagonzalez",
) -> dict:
    return {
        "number": num,
        "state": state,
        "title": f"Issue {num}",
        "body": body,
        "author": {"login": author},
        "labels": labels if labels is not None else set(),
    }


def _green_pr(num: int, head: str | None = None) -> dict:
    """A fully CI-green open factory PR fixture for the review-loop tests."""
    return {
        "number": num,
        "title": f"feat: test PR {num}",
        "headRefOid": head or f"sha{num}",
        "url": f"https://github.com/{factory.REPO}/pull/{num}",
        "headRefName": f"factory/issue-{num}",
        "statusCheckRollup": [{"conclusion": "SUCCESS"}],
    }


def _ready_issue(num: int, body: str = "", labels: list | None = None) -> dict:
    return {
        "number": num,
        "title": f"Issue {num}",
        "body": body,
        "author": {"login": "nagonzalez"},
        "labels": labels if labels is not None else [{"name": "ready"}],
    }


class DependencyDagTests(unittest.TestCase):
    def _patch_meta(self, meta_by_num: dict[int, dict]):
        return mock.patch.object(
            factory,
            "fetch_issue_meta",
            side_effect=lambda num: meta_by_num.get(num),
        )

    def test_build_graph_resolves_open_upstreams_recursively(self) -> None:
        issues = [{"number": 100, "body": "Depends-On: #98"}]
        meta = {
            98: _meta(98, "OPEN", "Depends-On: #97"),
            97: _meta(97, "CLOSED"),
        }
        with self._patch_meta(meta):
            got_meta, deps_map, truncated = factory.build_issue_dependency_graph(issues)
        self.assertFalse(truncated)
        self.assertEqual(deps_map[100], [98])
        self.assertEqual(deps_map[98], [97])
        # #100 (the input issue) is seeded into meta; #97/#98 were fetched.
        self.assertEqual(sorted(got_meta), [97, 98, 100])

    def test_closed_upstream_is_not_expanded(self) -> None:
        issues = [{"number": 100, "body": "Blocked-By: #98"}]
        meta = {98: _meta(98, "CLOSED", "Depends-On: #97")}
        with self._patch_meta(meta):
            _got_meta, deps_map, _truncated = factory.build_issue_dependency_graph(issues)
        self.assertNotIn(98, deps_map)

    def test_detect_cycles_for_mutually_depending_open_issues(self) -> None:
        issues = [
            {"number": 100, "body": "Depends-On: #101"},
            {"number": 101, "body": "Depends-On: #100"},
        ]
        meta = {100: _meta(100, "OPEN", "Depends-On: #101"), 101: _meta(101, "OPEN", "Depends-On: #100")}
        with self._patch_meta(meta):
            got_meta, deps_map, _truncated = factory.build_issue_dependency_graph(issues)
            cycles = factory.detect_dependency_cycles(got_meta, deps_map)
        self.assertEqual(len(cycles), 1)
        self.assertEqual(sorted(cycles[0]), [100, 101])

    def test_no_cycle_when_upstream_is_closed(self) -> None:
        issues = [{"number": 100, "body": "Depends-On: #101"}]
        # #101 is closed: it is a leaf, so 100 -> 101 is not a cycle even
        # though 101's body still declares #100.
        meta = {101: _meta(101, "CLOSED", "Depends-On: #100")}
        with self._patch_meta(meta):
            got_meta, deps_map, _truncated = factory.build_issue_dependency_graph(issues)
            cycles = factory.detect_dependency_cycles(got_meta, deps_map)
        self.assertEqual(cycles, [])

    def test_plan_splits_frontier_and_blocks_on_open_or_unknown_deps(self) -> None:
        issues = [
            {"number": 100, "body": "Depends-On: #98"},  # 98 open -> blocked
            {"number": 101, "body": "Depends-On: #97"},  # 97 closed -> ready
            {"number": 102, "body": "Depends-On: #96"},  # 96 unfetchable -> held
            {"number": 103, "body": "No dependencies"},  # ready
        ]
        meta = {
            98: _meta(98, "OPEN"),
            97: _meta(97, "CLOSED"),
        }
        with self._patch_meta(meta):
            dispatchable, blocked, cycles, _m = factory.plan_ready_issue_dispatch(issues)
        self.assertEqual(cycles, [])
        self.assertEqual([i["number"] for i in dispatchable], [101, 103])
        self.assertEqual([i["number"] for i in blocked], [100, 102])
        self.assertEqual(blocked[0]["open_dependencies"], [98])

    def test_cycle_members_are_excluded_from_dispatch(self) -> None:
        issues = [
            {"number": 100, "body": "Depends-On: #101"},
            {"number": 101, "body": "Depends-On: #100"},
            {"number": 102, "body": "Depends-On: #97"},
        ]
        meta = {
            97: _meta(97, "CLOSED"),
            100: _meta(100, "OPEN", "Depends-On: #101"),
            101: _meta(101, "OPEN", "Depends-On: #100"),
        }
        with self._patch_meta(meta):
            dispatchable, blocked, cycles, _m = factory.plan_ready_issue_dispatch(issues)
        self.assertEqual({n for cyc in cycles for n in cyc}, {100, 101})
        self.assertEqual([i["number"] for i in dispatchable], [102])
        self.assertEqual(blocked, [])

    def test_flag_dependency_cycles_comments_and_labels_each_member(self) -> None:
        cycles = [[100, 101, 100]]
        meta = {100: _meta(100, "OPEN"), 101: _meta(101, "OPEN")}
        with (
            mock.patch.object(factory, "run", return_value=_completed(0)) as mock_run,
            mock.patch.object(factory, "set_labels") as mock_set_labels,
            mock.patch.object(factory, "log"),
        ):
            factory.flag_dependency_cycles(cycles, meta)
        # One comment per cycle member, exactly once each (100 appears twice).
        comment_calls = [
            c for c in mock_run.call_args_list if c.args[0][:3] == ["gh", "issue", "comment"]
        ]
        self.assertEqual(len(comment_calls), 2)
        bodies = [c.args[0][c.args[0].index("--body") + 1] for c in comment_calls]
        self.assertTrue(all("dependency cycle detected" in b for b in bodies))
        self.assertTrue(all("#100 -> #101 -> #100" in b for b in bodies))
        labeled = sorted(call.args[0] for call in mock_set_labels.call_args_list)
        self.assertEqual(labeled, [100, 101])
        for call in mock_set_labels.call_args_list:
            self.assertEqual(call.kwargs["add"], ["needs-human"])

    def test_ready_issues_are_seeded_and_never_refetched(self) -> None:
        # Two ready issues depending on each other: both are seeded into meta
        # (no gh fetch at all) and the cycle through them is still detected.
        issues = [
            {"number": 100, "body": "Depends-On: #101", "author": {"login": "nagonzalez"}},
            {"number": 101, "body": "Depends-On: #100", "author": {"login": "nagonzalez"}},
        ]
        with (
            mock.patch.object(factory, "fetch_issue_meta") as mock_fetch,
            mock.patch.object(factory, "log"),
        ):
            got_meta, deps_map, truncated = factory.build_issue_dependency_graph(issues)
            cycles = factory.detect_dependency_cycles(got_meta, deps_map)
        mock_fetch.assert_not_called()
        self.assertFalse(truncated)
        self.assertEqual(sorted(got_meta), [100, 101])
        self.assertEqual(got_meta[100]["state"], "OPEN")
        self.assertEqual(cycles, [[100, 101]])

    def test_failed_dependency_fetches_are_attempted_only_once(self) -> None:
        issues = [{"number": 100, "body": "Depends-On: #98"}]
        fetched: list[int] = []

        def _failing_fetch(num: int) -> None:
            fetched.append(num)
            return None

        with mock.patch.object(factory, "fetch_issue_meta", side_effect=_failing_fetch):
            got_meta, _deps_map, truncated = factory.build_issue_dependency_graph(issues)
        self.assertEqual(fetched, [98])
        self.assertNotIn(98, got_meta)
        self.assertFalse(truncated)

    def test_truncated_when_fetch_budget_exceeded(self) -> None:
        issues = [{"number": 100, "body": "Depends-On: #98"}]
        meta = {
            98: _meta(98, "OPEN", "Depends-On: #97"),
            97: _meta(97, "OPEN"),
        }
        with (
            self._patch_meta(meta),
            mock.patch.object(factory, "DEP_MAX_RESOLVE", 1),
        ):
            got_meta, _deps_map, truncated = factory.build_issue_dependency_graph(issues)
        self.assertTrue(truncated)
        self.assertIn(98, got_meta)
        # #97 exceeded the remaining budget but is treated as open (safe hold).
        self.assertNotIn(97, got_meta)

    def test_detect_cycles_reports_all_scc_members(self) -> None:
        # 3-color DFS would miss #5 here (2 is BLACK when 5 -> 2 is visited);
        # Tarjan SCC must report every cycle member: [2, 3, 4, 5].
        deps_map = {4: [2, 5], 2: [3], 3: [4], 5: [2]}
        meta = {n: _meta(n, "OPEN") for n in (2, 3, 4, 5)}
        cycles = factory.detect_dependency_cycles(meta, deps_map)
        self.assertEqual(cycles, [[2, 3, 4, 5]])

    def test_untrusted_upstream_body_is_not_expanded(self) -> None:
        issues = [{"number": 100, "body": "Depends-On: #98"}]
        meta = {
            98: _meta(98, "OPEN", "Depends-On: #97", author="random-user"),
        }
        with self._patch_meta(meta):
            got_meta, deps_map, _truncated = factory.build_issue_dependency_graph(issues)
            # The community-authored upstream still holds #100 via its state,
            # but its directives are never parsed (trust boundary): no forged
            # cycle, no fan-out to #97.
            self.assertIn(98, got_meta)
            self.assertNotIn(98, deps_map)
            self.assertNotIn(97, deps_map)
            dispatchable, blocked, cycles, _m = factory.plan_ready_issue_dispatch(issues)
        self.assertEqual(cycles, [])
        self.assertEqual(dispatchable, [])
        self.assertEqual([i["number"] for i in blocked], [100])

    def test_flag_dependency_cycles_is_idempotent_and_trust_boundary_safe(self) -> None:
        cycles = [[100, 101, 102]]
        meta = {
            100: _meta(100, "OPEN"),  # allowlisted, unflagged -> comment + label
            101: _meta(101, "OPEN", labels={"needs-human"}),  # already flagged -> skip
            102: _meta(102, "OPEN", author="random-user"),  # not allowlisted -> skip
        }
        with (
            mock.patch.object(factory, "run", return_value=_completed(0)) as mock_run,
            mock.patch.object(factory, "set_labels") as mock_set_labels,
            mock.patch.object(factory, "log"),
        ):
            factory.flag_dependency_cycles(cycles, meta)
        comment_calls = [
            c for c in mock_run.call_args_list if c.args[0][:3] == ["gh", "issue", "comment"]
        ]
        self.assertEqual(len(comment_calls), 1)
        self.assertEqual(comment_calls[0].args[0][3], "100")
        labeled = [call.args[0] for call in mock_set_labels.call_args_list]
        self.assertEqual(labeled, [100])

    def test_all_blocked_dispatch_tick_skips_health_and_workers(self) -> None:
        issues = [_ready_issue(100, body="Depends-On: #98")]
        meta = {98: _meta(98, "OPEN")}
        args = argparse.Namespace(issue=None, dry_run=False, dag=False)
        with (
            mock.patch.object(factory, "fetch_ready_issues", return_value=issues),
            self._patch_meta(meta),
            mock.patch.object(factory, "DAG_ENABLED", True),
            mock.patch.object(factory, "check_basalt_available") as mock_health,
            mock.patch.object(factory, "process_issue") as mock_process,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.dispatch_ready_issues(args)
        self.assertTrue(ok)
        # An all-blocked tick must return before any Basalt health probe or
        # worker dispatch phase.
        mock_health.assert_not_called()
        mock_process.assert_not_called()

    def test_render_dependency_dag_includes_in_progress_and_in_review(self) -> None:
        ready = [_ready_issue(100, body="Depends-On: #98")]
        inprog = [
            {
                "number": 101,
                "title": "In progress one",
                "body": "",
                "author": {"login": "nagonzalez"},
                "labels": [{"name": "in-progress"}],
                "state": "OPEN",
            }
        ]
        meta = {
            98: _meta(98, "OPEN"),
            # In-review issue linked by the open factory PR below.
            102: _meta(102, "OPEN"),
        }
        fake_pr = {
            "number": 55,
            "title": "PR",
            "url": "u",
            "body": "",
            "headRefName": "factory/issue-102",
            "headRefOid": "abc",
            "author": {"login": "nagonzalez"},
            "statusCheckRollup": [],
        }
        with (
            self._patch_meta(meta),
            mock.patch.object(factory, "fetch_ready_issues", return_value=ready),
            mock.patch.object(
                factory, "run", return_value=_completed(0, stdout=json.dumps(inprog))
            ),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[fake_pr]),
            mock.patch.object(factory, "log"),
        ):
            rendered = factory.render_dependency_dag()
        # Active in-progress and in-review issues are seeded into the graph
        # even though they are not in the ready queue.
        self.assertIn("#101", rendered)
        self.assertIn("[in-progress]", rendered)
        self.assertIn("#102", rendered)
        self.assertIn("[in-review]", rendered)
        self.assertIn("[blocked]", rendered)

    def test_render_dependency_dag_shows_truncation_note(self) -> None:
        ready = [_ready_issue(100, body="Depends-On: #98")]
        with (
            mock.patch.object(factory, "fetch_ready_issues", return_value=ready),
            mock.patch.object(factory, "DEP_MAX_RESOLVE", 0),
            mock.patch.object(factory, "run", return_value=_completed(1, stderr="boom")),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[]),
            mock.patch.object(factory, "log"),
        ):
            rendered = factory.render_dependency_dag()
        self.assertIn("truncated", rendered)

    def test_render_dependency_dag_annotates_statuses(self) -> None:
        ready = [
            {
                "number": 100,
                "title": "Blocked one",
                "body": "Depends-On: #98",
                "author": {"login": "nagonzalez"},
                "labels": [{"name": "ready"}],
            },
            {
                "number": 101,
                "title": "In review one",
                "body": "",
                "author": {"login": "nagonzalez"},
                "labels": [{"name": "ready"}],
            },
            {
                "number": 102,
                "title": "Merged dep one",
                "body": "Blocked-By: #97",
                "author": {"login": "nagonzalez"},
                "labels": [{"name": "ready"}],
            },
        ]
        meta = {
            98: _meta(98, "OPEN"),
            97: _meta(97, "CLOSED"),
        }
        fake_pr = {
            "number": 55,
            "title": "PR",
            "url": "u",
            "body": "",
            "headRefName": "factory/issue-101",
            "headRefOid": "abc",
            "author": {"login": "nagonzalez"},
            "statusCheckRollup": [],
        }
        with (
            self._patch_meta(meta),
            mock.patch.object(factory, "fetch_ready_issues", return_value=ready),
            # Keep the unit test hermetic: never shell out to a live
            # `gh issue list` for in-progress issues.
            mock.patch.object(factory, "_fetch_in_progress_issues", return_value=[]),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[fake_pr]),
            mock.patch.object(factory, "log"),
        ):
            rendered = factory.render_dependency_dag()
        # Node status annotations
        self.assertIn("[blocked]", rendered)
        self.assertIn("(waiting on #98)", rendered)
        self.assertIn("[in-review]", rendered)
        self.assertIn("[merged]", rendered)
        self.assertIn("[ready]", rendered)
        # ASCII edges and Mermaid graph
        self.assertIn("#100 --> #98", rendered)
        self.assertIn("graph TD", rendered)
        self.assertIn("i100 --> i98", rendered)
        self.assertIn("classDef blocked", rendered)


class _StateDirTestCase(unittest.TestCase):
    """Base class isolating every test in its own factory STATE_DIR so the
    per-stage / per-item locks (deploy.lock, issue-<N>.lock, pr-<N>.lock)
    never touch the real /tmp state directory."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(prefix="p4hub-factory-test-")
        self.addCleanup(tmp.cleanup)
        self.state_dir = Path(tmp.name)
        patcher = mock.patch.object(factory, "STATE_DIR", self.state_dir)
        patcher.start()
        self.addCleanup(patcher.stop)
        # Isolate the shared JSON state files too: their locked
        # read-modify-write sidecar lock files live next to them.
        for attr in (
            "PR_RECOVERY_STATE_FILE",
            "PR_REVIEW_STATE_FILE",
            "CONFLICT_RECOVERY_STATE_FILE",
        ):
            p = mock.patch.object(
                factory, attr, self.state_dir / f"test-{attr}.json"
            )
            p.start()
            self.addCleanup(p.stop)


class StageLockTests(_StateDirTestCase):
    def test_stage_lock_is_nonblocking_and_mutually_exclusive(self) -> None:
        # A second acquirer never waits: it gets False immediately while the
        # first holder is active, then succeeds once the lock is released.
        with factory.stage_lock("pr-7.lock") as first:
            self.assertTrue(first)
            with factory.stage_lock("pr-7.lock") as second:
                self.assertFalse(second)
        with factory.stage_lock("pr-7.lock") as third:
            self.assertTrue(third)

    def test_lock_metadata_is_recorded_while_held(self) -> None:
        with factory.stage_lock("issue-42.lock", metadata="burst"):
            contents = (self.state_dir / "issue-42.lock").read_text()
        self.assertEqual(contents, "burst")

    def test_kernel_releases_lock_when_process_exits(self) -> None:
        # Simulates a crashed worker: closing the fd drops the flock without
        # any explicit cleanup, so the next tick can immediately re-lock.
        fh = factory.try_acquire_stage_lock("deploy.lock")
        self.assertIsNotNone(fh)
        fh.close()
        with factory.stage_lock("deploy.lock") as acquired:
            self.assertTrue(acquired)

    def test_live_issue_lock_counts_tiers_and_cleans_stale_files(self) -> None:
        with (
            factory.stage_lock("issue-100.lock", metadata="basalt"),
            factory.stage_lock("issue-101.lock", metadata="burst"),
        ):
            # Stale lock file left behind by a crashed process (no flock).
            (self.state_dir / "issue-102.lock").write_text("basalt")
            self.assertEqual(
                factory.live_issue_locks(), {100: "basalt", 101: "burst"}
            )
            self.assertEqual(
                factory.count_active_issue_locks(), {"basalt": 1, "burst": 1}
            )
        # Probing while unheld removes the stale metadata file safely.
        factory.live_issue_locks()
        self.assertFalse((self.state_dir / "issue-102.lock").exists())


class PerPrReviewLockTests(_StateDirTestCase):
    def test_review_skipped_cleanly_while_another_tick_holds_pr_lock(self) -> None:
        pr = {"number": 55, "headRefOid": "abc123", "url": "u"}
        with (
            factory.stage_lock("pr-55.lock"),
            mock.patch.object(factory, "fetch_linked_issue") as mock_issue,
            mock.patch.object(factory, "run_cloud_pr_review") as mock_review,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.review_single_pr(pr, "gemini-4-neon-medium")
        # A locked PR is a clean skip (True), never a failure and never a
        # duplicate review of the same PR.
        self.assertTrue(ok)
        mock_issue.assert_not_called()
        mock_review.assert_not_called()
        logged = [c.args[0] for c in mock_log.call_args_list]
        self.assertTrue(any("PR lock held" in m for m in logged))

    def test_deferred_fix_retry_respects_pr_lock(self) -> None:
        pr = {"number": 60, "headRefOid": "abc", "url": "u"}
        with (
            factory.stage_lock("pr-60.lock"),
            mock.patch.object(factory, "apply_review_fixes") as mock_fix,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.retry_deferred_review_fix(pr)
        self.assertTrue(ok)
        mock_fix.assert_not_called()


class ConcurrentReviewTests(_StateDirTestCase):
    def test_distinct_prs_review_concurrently_through_review_open_prs(self) -> None:
        # review_open_prs() must run distinct PR reviews CONCURRENTLY: both
        # reviewers block on a shared barrier that only releases when both are
        # in flight at the same time, so serialized reviews would fail the
        # barrier and the tick would report failures. Both approvals also
        # prove the shared review state file keeps both per-PR entries.
        prs = [_green_pr(55), _green_pr(56)]
        barrier = threading.Barrier(2, timeout=5)

        def _review(*_args, **_kwargs):
            barrier.wait()
            return (
                0,
                json.dumps(
                    {"verdict": "APPROVE", "summary": "lgtm", "findings": []}
                ),
                False,
            )

        with (
            mock.patch.object(factory, "REVIEW_ENABLED", True),
            mock.patch.object(factory, "REVIEW_CONCURRENCY", 3),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=prs),
            mock.patch.object(
                factory,
                "fetch_linked_issue",
                return_value={
                    "number": 55,
                    "title": "t",
                    "body": "b",
                    "author": {"login": "nagonzalez"},
                },
            ),
            mock.patch.object(factory, "fetch_pr_diff", return_value="diff"),
            mock.patch.object(factory, "run_cloud_pr_review", side_effect=_review),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "ok"),
            ),
            mock.patch.object(factory, "arm_auto_merge", return_value=True),
            mock.patch.object(factory, "AUTO_MERGE", True),
            mock.patch.object(factory, "run", return_value=_completed(0)),
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_open_prs()
        self.assertTrue(ok)
        state = factory.load_pr_review_state()
        self.assertEqual(state["55"]["approved_sha"], "sha55")
        self.assertEqual(state["56"]["approved_sha"], "sha56")


class ReviewConcurrencyCapTests(_StateDirTestCase):
    def test_review_dispatch_capped_across_overlapping_ticks(self) -> None:
        # Another tick is actively reviewing 2 PRs (review-tagged locks);
        # with FACTORY_REVIEW_CONCURRENCY=3 this tick may start at most 1
        # more review, never 3 (which would exceed the global cap). The
        # locked PRs (900, 901) must be excluded BEFORE the cap is applied,
        # so the single free review slot goes to an unlocked PR instead of
        # being consumed by held locks that review_single_pr() would skip.
        prs = [_green_pr(900), _green_pr(901), _green_pr(55), _green_pr(56)]
        with (
            factory.stage_lock("pr-900.lock", metadata="review"),
            factory.stage_lock("pr-901.lock", metadata="review"),
            mock.patch.object(factory, "REVIEW_ENABLED", True),
            mock.patch.object(factory, "REVIEW_CONCURRENCY", 3),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=prs),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "ok"),
            ),
            mock.patch.object(factory, "review_single_pr") as mock_review,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_open_prs()
        self.assertTrue(ok)
        dispatched = [c.args[0]["number"] for c in mock_review.call_args_list]
        # Only the unlocked PR #55 gets the single remaining review slot;
        # locked PRs 900/901 are filtered out first, never dispatched.
        self.assertEqual(dispatched, [55])

    def test_review_defers_when_concurrency_saturated_by_other_ticks(self) -> None:
        prs = [_green_pr(55), _green_pr(56)]
        with (
            factory.stage_lock("pr-900.lock", metadata="review"),
            factory.stage_lock("pr-901.lock", metadata="review"),
            factory.stage_lock("pr-902.lock", metadata="review"),
            mock.patch.object(factory, "REVIEW_ENABLED", True),
            mock.patch.object(factory, "REVIEW_CONCURRENCY", 3),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=prs),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "ok"),
            ),
            mock.patch.object(factory, "review_single_pr") as mock_review,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.review_open_prs()
        # Clean defer: no review is started, and the tick does not fail.
        self.assertTrue(ok)
        mock_review.assert_not_called()
        logged = [c.args[0] for c in mock_log.call_args_list]
        self.assertTrue(any("saturated" in m for m in logged))

    def test_count_active_review_locks_ignores_recovery_locks(self) -> None:
        # Only review-tagged pr locks count toward the review cap; CI-recovery
        # and untagged locks never consume a review slot.
        with (
            factory.stage_lock("pr-1.lock", metadata="review"),
            factory.stage_lock("pr-2.lock", metadata="review"),
            factory.stage_lock("pr-3.lock", metadata="recovery"),
            factory.stage_lock("pr-4.lock"),
        ):
            self.assertEqual(factory.count_active_review_locks(), 2)


class RecoverPrLockTests(_StateDirTestCase):
    def test_recovery_skips_pr_locked_by_another_tick(self) -> None:
        pr = {
            "number": 77,
            "headRefOid": "deadbeef",
            "url": "u",
            "headRefName": "factory/issue-77",
            "statusCheckRollup": [
                {
                    "conclusion": "FAILURE",
                    "detailsUrl": "https://github.com/x/y/actions/runs/123",
                }
            ],
        }
        with (
            factory.stage_lock("pr-77.lock", metadata="recovery"),
            mock.patch.object(factory, "PR_RECOVERY_ENABLED", True),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[pr]),
            mock.patch.object(factory, "check_basalt_available") as mock_health,
            mock.patch.object(factory, "fetch_failed_ci_log") as mock_cilog,
            mock.patch.object(factory, "escalate_pr_to_human") as mock_esc,
            mock.patch.object(factory, "run", return_value=_completed(0)) as mock_run,
            mock.patch.object(factory, "log") as mock_log,
        ):
            ok = factory.recover_failed_prs()
        # Clean skip: a PR whose lock is held elsewhere is never escalated,
        # health-probed, log-fetched, or touched by git this tick.
        self.assertTrue(ok)
        mock_health.assert_not_called()
        mock_cilog.assert_not_called()
        mock_esc.assert_not_called()
        mock_run.assert_not_called()
        logged = [c.args[0] for c in mock_log.call_args_list]
        self.assertTrue(any("PR lock held" in m for m in logged))


class SharedStateFileTests(_StateDirTestCase):
    def test_concurrent_updates_to_distinct_prs_never_clobber(self) -> None:
        # Overlapping ticks (simulated as threads) update the shared review
        # and recovery state files for DISTINCT PRs through the locked
        # read-modify-write helpers: every per-PR entry must survive, whereas
        # the old load-once/overwrite-whole-file pattern would lose the
        # earlier writer's updates (attempt counts, round counters).
        errors: list[BaseException] = []

        def _worker(pr_num: int) -> None:
            try:
                for _ in range(20):

                    def _bump_review(s: dict, k: str = str(pr_num)) -> None:
                        entry = s.setdefault(k, {})
                        entry["rounds"] = int(entry.get("rounds", 0)) + 1
                        entry["last_reviewed_sha"] = f"sha{pr_num}"

                    def _bump_recovery(s: dict, k: str = f"{pr_num}@sha") -> None:
                        s[k] = int(s.get(k, 0)) + 1

                    factory.update_pr_review_state(_bump_review)
                    factory.update_pr_recovery_state(_bump_recovery)
            except BaseException as exc:  # pragma: no cover
                errors.append(exc)

        threads = [threading.Thread(target=_worker, args=(n,)) for n in range(1, 6)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(errors, [])
        review_state = factory.load_pr_review_state()
        recovery_state = factory.load_pr_recovery_state()
        for n in range(1, 6):
            self.assertEqual(review_state[str(n)]["rounds"], 20)
            self.assertEqual(recovery_state[f"{n}@sha"], 20)


class OverlappingTickDispatchTests(_StateDirTestCase):
    def test_process_issue_skips_when_issue_lock_held_elsewhere(self) -> None:
        with (
            factory.stage_lock("issue-42.lock", metadata="basalt"),
            mock.patch.object(factory, "set_labels") as mock_labels,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.process_issue(_ready_issue(42))
        # Clean skip: never double-dispatch, never mutate labels.
        self.assertTrue(ok)
        mock_labels.assert_not_called()

    def test_tick_dispatches_around_a_live_slow_worker(self) -> None:
        # Issue #100 already has a live Basalt worker in another tick:
        # this tick must skip it and still use the remaining Basalt slot.
        issues = [_ready_issue(100), _ready_issue(101)]
        args = argparse.Namespace(issue=None, dry_run=False, dag=False)
        with (
            factory.stage_lock("issue-100.lock", metadata="basalt"),
            mock.patch.object(factory, "fetch_ready_issues", return_value=issues),
            mock.patch.object(factory, "DAG_ENABLED", False),
            mock.patch.object(factory, "MAX_CONCURRENCY", 2),
            mock.patch.object(
                factory, "check_basalt_available", return_value=(True, "ok")
            ),
            mock.patch.object(factory, "process_issue") as mock_process,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.dispatch_ready_issues(args)
        self.assertTrue(ok)
        dispatched = [call.args[0]["number"] for call in mock_process.call_args_list]
        self.assertEqual(dispatched, [101])
        self.assertEqual(mock_process.call_args_list[0].args[0]["worker_mode"], "basalt")

    def test_live_burst_locks_shrink_cloud_burst_capacity(self) -> None:
        # Both Basalt slots busy in other ticks + one of two burst slots in
        # use: only one overflow issue may burst this tick.
        issues = [_ready_issue(100), _ready_issue(101), _ready_issue(102)]
        args = argparse.Namespace(issue=None, dry_run=False, dag=False)
        with (
            factory.stage_lock("issue-900.lock", metadata="basalt"),
            factory.stage_lock("issue-901.lock", metadata="basalt"),
            factory.stage_lock("issue-902.lock", metadata="burst"),
            mock.patch.object(factory, "fetch_ready_issues", return_value=issues),
            mock.patch.object(factory, "DAG_ENABLED", False),
            mock.patch.object(factory, "MAX_CONCURRENCY", 2),
            mock.patch.object(factory, "BURST_CONCURRENCY", 2),
            mock.patch.object(factory, "BURST_ENABLED", True),
            mock.patch.object(
                factory, "check_basalt_available", return_value=(True, "ok")
            ),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-helium-medium", "quota ok"),
            ),
            mock.patch.object(factory, "process_issue") as mock_process,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.dispatch_ready_issues(args)
        self.assertTrue(ok)
        dispatched = [call.args[0]["number"] for call in mock_process.call_args_list]
        self.assertEqual(dispatched, [100])
        self.assertEqual(
            mock_process.call_args_list[0].args[0]["worker_mode"], "gemini_burst"
        )

    def test_freed_slot_is_refillable_on_the_next_tick(self) -> None:
        # After the live worker's lock is released (kernel drops flock), the
        # next tick sees the freed slot and dispatches into it immediately.
        issues = [_ready_issue(100), _ready_issue(101)]
        args = argparse.Namespace(issue=None, dry_run=False, dag=False)
        with (
            factory.stage_lock("issue-100.lock", metadata="basalt"),
        ):
            with (
                mock.patch.object(factory, "fetch_ready_issues", return_value=issues),
                mock.patch.object(factory, "DAG_ENABLED", False),
                mock.patch.object(factory, "MAX_CONCURRENCY", 2),
                mock.patch.object(
                    factory, "check_basalt_available", return_value=(True, "ok")
                ),
                mock.patch.object(factory, "process_issue"),
                mock.patch.object(factory, "log"),
            ):
                factory.dispatch_ready_issues(args)
            self.assertEqual(
                factory.count_active_issue_locks(), {"basalt": 1, "burst": 0}
            )
        # Lock released: slot counting drops back to zero for the next tick.
        self.assertEqual(
            factory.count_active_issue_locks(), {"basalt": 0, "burst": 0}
        )


class DeployLockTests(_StateDirTestCase):
    def test_auto_deploy_never_waits_on_deploy_lock(self) -> None:
        with (
            factory.stage_lock("deploy.lock"),
            mock.patch.object(factory, "AUTO_DEPLOY", "true"),
            mock.patch.object(factory, "run") as mock_run,
            mock.patch.object(factory, "log") as mock_log,
        ):
            factory.sync_and_deploy_if_needed()
        # Skips immediately (non-blocking) instead of waiting on workers/reviews.
        mock_run.assert_not_called()
        logged = [c.args[0] for c in mock_log.call_args_list]
        self.assertTrue(any("deploy.lock held" in m for m in logged))


class LessonsBudgetTests(unittest.TestCase):
    """Hygiene: docs/LESSONS_LEARNED.md stays within its strict line budget
    and is referenced by the repo standards + worker prompts."""

    REQUIRED_SECTIONS = (
        "Rust / Axum",
        "React / TypeScript",
        "Perforce / p4 -ztag",
        "Shell / Docker",
        "Factory",
    )

    def _lessons_path(self) -> Path:
        return factory.REPO_ROOT / "docs" / "LESSONS_LEARNED.md"

    def test_committed_lessons_file_within_80_line_budget(self) -> None:
        path = self._lessons_path()
        self.assertTrue(path.exists(), "docs/LESSONS_LEARNED.md must exist")
        lines = path.read_text().splitlines()
        self.assertLessEqual(
            len(lines),
            factory.LESSONS_MAX_LINES,
            f"docs/LESSONS_LEARNED.md exceeds its {factory.LESSONS_MAX_LINES}-line budget",
        )

    def test_lessons_file_covers_all_required_sections(self) -> None:
        text = self._lessons_path().read_text()
        for section in self.REQUIRED_SECTIONS:
            self.assertIn(section, text)

    def test_agents_md_references_lessons_file(self) -> None:
        agents_md = (factory.REPO_ROOT / "AGENTS.md").read_text()
        self.assertIn("docs/LESSONS_LEARNED.md", agents_md)

    def test_enforce_lessons_budget_truncates_overflow(self) -> None:
        text = "\n\n".join(f"- lesson {i}" for i in range(120)) + "\n\n\n"
        result = factory.enforce_lessons_budget(text)
        self.assertLessEqual(len(result.splitlines()), factory.LESSONS_MAX_LINES)
        self.assertEqual(result.splitlines()[0], "- lesson 0")

    def test_worker_prompts_inject_lessons_block(self) -> None:
        # Every pi/agy worker prompt (issue dispatch, CI recovery, review
        # fixes) must carry the lessons-learned block.
        issue = {"number": 1, "title": "t", "body": "b", "comments": []}
        pr = {"title": "PR", "headRefName": "factory/issue-1"}
        prompts = [
            factory.build_prompt(issue),
            factory.build_recovery_prompt(pr, "log", 1, 1),
            factory.build_review_fix_prompt(pr, None, {"summary": "s", "findings": []}, 1),
        ]
        for prompt in prompts:
            self.assertIn("Lessons Learned", prompt)


class DistillerTests(_StateDirTestCase):
    """Closed-loop review distiller (docs/LESSONS_LEARNED.md budgeted memory)."""

    def setUp(self) -> None:
        super().setUp()
        self.lessons = self.state_dir / "LESSONS_LEARNED.md"
        self.lessons.write_text(
            "# Lessons Learned\n\n## Factory\n\n- keep it short\n"
        )

    def _patch_lessons(self):
        return mock.patch.object(factory, "LESSONS_FILE", self.lessons)

    def test_should_update_false_is_a_clean_noop(self) -> None:
        pr = {"number": 105, "title": "PR", "url": "u"}
        factory.update_pr_review_state(
            lambda st: st.setdefault("105", {}).update(
                {"rounds": 1, "last_findings": "- **high** `x.ts`: stale fetch"}
            )
        )
        with (
            self._patch_lessons(),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "quota ok"),
            ),
            mock.patch.object(
                factory,
                "run_cloud_distill",
                return_value=(
                    0,
                    json.dumps(
                        {
                            "should_update": False,
                            "summary": "one-off typo, not a recurring lesson",
                            "updated_markdown": "",
                        }
                    ),
                    False,
                ),
            ),
            mock.patch.object(factory, "run") as mock_run,
            mock.patch.object(factory, "arm_auto_merge") as mock_merge,
            mock.patch.object(factory, "log"),
        ):
            result = factory.distill_lessons_from_pr(pr, "sha105")
        # No git/gh work, no PR, no auto-merge, no state mutation.
        self.assertFalse(result)
        mock_run.assert_not_called()
        mock_merge.assert_not_called()
        self.assertNotIn("distilled_sha", factory.load_pr_review_state()["105"])

    FULL_SECTIONS_MD = (
        "# Lessons Learned\n\n"
        "## Rust / Axum\n\n- r\n\n"
        "## React / TypeScript\n\n- t\n\n"
        "## Perforce / p4 -ztag\n\n- p\n\n"
        "## Shell / Docker\n\n- s\n\n"
        "## Factory\n\n- new recurring lesson\n"
    )

    def test_should_update_true_opens_lessons_pr(self) -> None:
        pr = {"number": 105, "title": "feat: x", "url": "u"}
        updated = self.FULL_SECTIONS_MD
        worktrees = self.state_dir / "worktrees"

        def _fake_run(cmd, **_kwargs):
            if cmd[:2] == ["git", "status"]:
                return _completed(0, stdout=" M docs/LESSONS_LEARNED.md\n")
            if cmd[:3] == ["gh", "pr", "create"]:
                return _completed(
                    0, stdout=f"https://github.com/{factory.REPO}/pull/106\n"
                )
            return _completed(0)

        with (
            self._patch_lessons(),
            mock.patch.object(factory, "WORKTREES_DIR", worktrees),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "quota ok"),
            ),
            mock.patch.object(
                factory,
                "run_cloud_distill",
                return_value=(
                    0,
                    json.dumps(
                        {
                            "should_update": True,
                            "summary": "recurring useEffect fetch pitfall",
                            "updated_markdown": updated,
                        }
                    ),
                    False,
                ),
            ),
            mock.patch.object(factory, "run", side_effect=_fake_run) as mock_run,
            mock.patch.object(factory, "arm_auto_merge", return_value=True) as mock_merge,
            mock.patch.object(factory, "AUTO_MERGE", True),
            # Review loop disabled: immediate auto-merge matches normal PRs.
            mock.patch.object(factory, "REVIEW_ENABLED", False),
            mock.patch.object(factory, "log"),
        ):
            result = factory.distill_lessons_from_pr(pr, "sha105")
        self.assertTrue(result)
        commands = [c.args[0] for c in mock_run.call_args_list]
        # Dedicated factory/lessons-pr-<N> branch off origin/main.
        self.assertIn(
            [
                "git",
                "worktree",
                "add",
                "-b",
                "factory/lessons-pr-105",
                str(worktrees / "lessons-pr-105"),
                "origin/main",
            ],
            commands,
        )
        # Small docs PR with the mandated title, auto-merge armed.
        pr_create = next(c for c in commands if c[:3] == ["gh", "pr", "create"])
        self.assertIn("docs: distill lessons from PR #105", pr_create)
        self.assertIn("factory/lessons-pr-105", pr_create)
        mock_merge.assert_called_once()
        # The PR is marked as distilled so a later tick never re-distills it.
        state = factory.load_pr_review_state()
        self.assertEqual(state["105"]["distilled_sha"], "sha105")

    def test_lessons_pr_defers_auto_merge_while_review_enabled(self) -> None:
        # With the isolated review loop enabled, a freshly opened lessons PR
        # must NEVER be auto-merge armed on green CI alone: LLM-edited lessons
        # injected into every worker prompt must pass the review gate first.
        pr = {"number": 105, "title": "feat: x", "url": "u"}
        worktrees = self.state_dir / "worktrees"

        def _fake_run(cmd, **_kwargs):
            if cmd[:2] == ["git", "status"]:
                return _completed(0, stdout=" M docs/LESSONS_LEARNED.md\n")
            if cmd[:3] == ["gh", "pr", "create"]:
                return _completed(
                    0, stdout=f"https://github.com/{factory.REPO}/pull/106\n"
                )
            return _completed(0)

        with (
            self._patch_lessons(),
            mock.patch.object(factory, "WORKTREES_DIR", worktrees),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "quota ok"),
            ),
            mock.patch.object(
                factory,
                "run_cloud_distill",
                return_value=(
                    0,
                    json.dumps(
                        {
                            "should_update": True,
                            "summary": "s",
                            "updated_markdown": self.FULL_SECTIONS_MD,
                        }
                    ),
                    False,
                ),
            ),
            mock.patch.object(factory, "run", side_effect=_fake_run),
            mock.patch.object(factory, "arm_auto_merge") as mock_merge,
            mock.patch.object(factory, "AUTO_MERGE", True),
            mock.patch.object(factory, "REVIEW_ENABLED", True),
            mock.patch.object(factory, "log"),
        ):
            self.assertTrue(factory.distill_lessons_from_pr(pr, "sha105"))
        mock_merge.assert_not_called()

    def test_overlong_model_output_is_truncated_to_budget(self) -> None:
        pr = {"number": 105, "title": "t", "url": "u"}
        # Required section headers up front survive budget truncation.
        headers = [f"## {s}" for s in factory.REQUIRED_LESSONS_SECTIONS]
        long_md = "\n".join(headers + [f"- lesson {i}" for i in range(120)]) + "\n"
        with (
            self._patch_lessons(),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "quota ok"),
            ),
            mock.patch.object(
                factory,
                "run_cloud_distill",
                return_value=(
                    0,
                    json.dumps(
                        {
                            "should_update": True,
                            "summary": "s",
                            "updated_markdown": long_md,
                        }
                    ),
                    False,
                ),
            ),
            mock.patch.object(factory, "_open_lessons_pr", return_value=True) as mock_open,
            mock.patch.object(factory, "log"),
        ):
            self.assertTrue(factory.distill_lessons_from_pr(pr, "sha105"))
        pushed = mock_open.call_args.args[2]
        self.assertLessEqual(len(pushed.splitlines()), factory.LESSONS_MAX_LINES)

    def test_truncated_output_dropping_required_sections_is_rejected(self) -> None:
        # Hard truncation that drops required sections (breaking the hygiene
        # CI test) must never open a lessons PR: reject and no-op instead.
        pr = {"number": 105, "title": "t", "url": "u"}
        long_md = "\n".join(f"- lesson {i}" for i in range(120)) + "\n"
        with (
            self._patch_lessons(),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "quota ok"),
            ),
            mock.patch.object(
                factory,
                "run_cloud_distill",
                return_value=(
                    0,
                    json.dumps(
                        {
                            "should_update": True,
                            "summary": "s",
                            "updated_markdown": long_md,
                        }
                    ),
                    False,
                ),
            ),
            mock.patch.object(factory, "_open_lessons_pr", return_value=True) as mock_open,
            mock.patch.object(factory, "log"),
        ):
            self.assertFalse(factory.distill_lessons_from_pr(pr, "sha105"))
        mock_open.assert_not_called()
        state = factory.load_pr_review_state()
        self.assertNotIn("distilled_sha", state.get("105", {}))

    def test_distiller_prompts_from_origin_main_not_stale_local_checkout(self) -> None:
        # When using the default repo lessons file, the Distiller must fetch
        # origin/main and prompt from origin/main:docs/LESSONS_LEARNED.md so a
        # stale REPO_ROOT checkout cannot prompt from outdated content and
        # silently revert recently merged lessons.
        pr = {"number": 105, "title": "t", "url": "u"}
        default_path = factory.REPO_ROOT / "docs" / "LESSONS_LEARNED.md"
        origin_content = "# Lessons Learned\n\n## Factory\n\n- freshly merged lesson\n"

        def _fake_run(cmd, **_kwargs):
            if cmd[:2] == ["git", "show"]:
                return _completed(0, stdout=origin_content)
            return _completed(0)

        with (
            mock.patch.object(factory, "LESSONS_FILE", default_path),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "quota ok"),
            ),
            mock.patch.object(
                factory,
                "run_cloud_distill",
                return_value=(
                    0,
                    '{"should_update": false, "summary": "s", "updated_markdown": ""}',
                    False,
                ),
            ) as mock_distill,
            mock.patch.object(factory, "run", side_effect=_fake_run) as mock_run,
            mock.patch.object(factory, "log"),
        ):
            self.assertFalse(factory.distill_lessons_from_pr(pr, "sha105"))
        self.assertIn("freshly merged lesson", mock_distill.call_args.args[0])
        run_cmds = [c.args[0] for c in mock_run.call_args_list]
        self.assertIn(["git", "fetch", "origin", "main"], run_cmds)
        self.assertIn(["git", "show", "origin/main:docs/LESSONS_LEARNED.md"], run_cmds)

    def test_read_current_lessons_falls_back_to_local_file(self) -> None:
        # git/origin unavailable (file absent on origin/main): fall back to
        # reading the local LESSONS_FILE rather than skipping distillation.
        default_path = factory.REPO_ROOT / "docs" / "LESSONS_LEARNED.md"
        with (
            mock.patch.object(factory, "LESSONS_FILE", default_path),
            mock.patch.object(
                factory,
                "run",
                side_effect=lambda cmd, **_kw: _completed(1, stderr="no origin/main"),
            ),
        ):
            self.assertEqual(factory.read_current_lessons(), default_path.read_text())

    def test_distiller_skips_when_no_cloud_model_available(self) -> None:
        pr = {"number": 105, "title": "t", "url": "u"}
        with (
            self._patch_lessons(),
            mock.patch.object(factory, "select_cloud_model", return_value=(None, "quota low")),
            mock.patch.object(factory, "run") as mock_run,
            mock.patch.object(factory, "log"),
        ):
            self.assertFalse(factory.distill_lessons_from_pr(pr, "sha105"))
        mock_run.assert_not_called()

    def test_parse_distill_json_handles_fenced_and_enveloped_output(self) -> None:
        payload = {"should_update": True, "summary": "s", "updated_markdown": "m"}
        self.assertEqual(factory.parse_distill_json(json.dumps(payload)), payload)
        self.assertEqual(
            factory.parse_distill_json(f"Sure!\n```json\n{json.dumps(payload)}\n```"),
            payload,
        )
        self.assertEqual(
            factory.parse_distill_json(
                json.dumps({"structured_output": payload, "result": "done"})
            ),
            payload,
        )
        self.assertIsNone(factory.parse_distill_json("no json here"))

    def test_accumulate_review_findings_keeps_all_rounds_within_cap(self) -> None:
        combined = factory.accumulate_review_findings("- round 1 finding", "- round 2 nit")
        self.assertIn("round 1 finding", combined)
        self.assertIn("round 2 nit", combined)
        # Empty previous round: just the new findings.
        self.assertEqual(factory.accumulate_review_findings("", "- only"), "- only")
        # Over the cap: trimmed from the end so the EARLIEST rounds survive.
        combined = factory.accumulate_review_findings("A" * 6000, "B" * 6000, cap=8000)
        self.assertLessEqual(len(combined), 8000)
        self.assertTrue(combined.startswith("AAAA"))
        # Round 1 is fully intact within the cap; only the newest round's tail
        # is cut when the total exceeds it.
        self.assertIn("\n\n", combined)

    def test_fetch_open_factory_prs_includes_lessons_pr_branches(self) -> None:
        def _pr(num: int, branch: str) -> dict:
            return {
                "number": num,
                "title": f"PR {num}",
                "url": "u",
                "body": "",
                "headRefName": branch,
                "headRefOid": f"sha{num}",
                "author": {"login": "nagonzalez"},
                "statusCheckRollup": [],
            }

        payload = [
            _pr(1, "factory/issue-1"),
            _pr(106, "factory/lessons-pr-105"),
            _pr(2, "feature/not-a-factory-branch"),
            {**_pr(3, "factory/issue-3"), "author": {"login": "random-user"}},
        ]
        with mock.patch.object(
            factory, "run", return_value=_completed(0, stdout=json.dumps(payload))
        ):
            prs = factory.fetch_open_factory_prs()
        self.assertEqual({p["number"] for p in prs}, {1, 106})

    def test_lessons_pr_is_reviewed_without_linked_issue(self) -> None:
        # factory/lessons-pr-<N> branches have no linked issue but must still
        # go through the isolated reviewer (never silently skipped).
        pr = _green_pr(106)
        pr["headRefName"] = "factory/lessons-pr-105"
        with (
            mock.patch.object(
                factory,
                "fetch_pr_diff",
                return_value="diff",
            ),
            mock.patch.object(
                factory,
                "run_cloud_pr_review",
                return_value=(
                    0,
                    json.dumps({"verdict": "APPROVE", "summary": "ok", "findings": []}),
                    False,
                ),
            ) as mock_review,
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "ok"),
            ),
            mock.patch.object(factory, "DISTILL_LESSONS_ENABLED", True),
            mock.patch.object(factory, "distill_lessons_from_pr") as mock_distill,
            mock.patch.object(factory, "arm_auto_merge"),
            mock.patch.object(factory, "AUTO_MERGE", True),
            mock.patch.object(factory, "run", return_value=_completed(0)),
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_single_pr(pr, "gemini-4-neon-medium")
        self.assertTrue(ok)
        mock_review.assert_called_once()
        # A lessons PR never distills itself.
        mock_distill.assert_not_called()

    def test_distillation_failure_never_blocks_approved_pr(self) -> None:
        # The Distiller runs strictly AFTER auto-merge is armed and swallows
        # every failure: the approved feature PR still merges cleanly.
        pr = _green_pr(105)
        factory.update_pr_review_state(
            lambda st: st.setdefault("105", {}).update({"rounds": 1})
        )
        with (
            mock.patch.object(factory, "DISTILL_LESSONS_ENABLED", True),
            mock.patch.object(
                factory,
                "fetch_linked_issue",
                return_value={
                    "number": 100,
                    "title": "t",
                    "body": "b",
                    "author": {"login": "nagonzalez"},
                },
            ),
            mock.patch.object(factory, "fetch_pr_diff", return_value="diff"),
            mock.patch.object(
                factory,
                "run_cloud_pr_review",
                return_value=(
                    0,
                    json.dumps({"verdict": "APPROVE", "summary": "ok", "findings": []}),
                    False,
                ),
            ),
            mock.patch.object(
                factory,
                "select_cloud_model",
                return_value=("gemini-4-neon-medium", "ok"),
            ),
            mock.patch.object(
                factory,
                "distill_lessons_from_pr",
                side_effect=RuntimeError("distiller exploded"),
            ) as mock_distill,
            mock.patch.object(factory, "arm_auto_merge", return_value=True) as mock_merge,
            mock.patch.object(factory, "AUTO_MERGE", True),
            mock.patch.object(factory, "run", return_value=_completed(0)),
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_single_pr(pr, "gemini-4-neon-medium")
        self.assertTrue(ok)
        mock_distill.assert_called_once()
        mock_merge.assert_called_once()
        self.assertEqual(factory.load_pr_review_state()["105"]["approved_sha"], "sha105")

    def test_approval_without_request_changes_skips_distillation(self) -> None:
        # A PR approved on its first review round never triggered the
        # Distiller: there are no REQUEST_CHANGES findings to learn from.
        pr = _green_pr(106)
        with (
            mock.patch.object(factory, "DISTILL_LESSONS_ENABLED", True),
            mock.patch.object(
                factory,
                "fetch_linked_issue",
                return_value={
                    "number": 101,
                    "title": "t",
                    "body": "b",
                    "author": {"login": "nagonzalez"},
                },
            ),
            mock.patch.object(factory, "fetch_pr_diff", return_value="diff"),
            mock.patch.object(
                factory,
                "run_cloud_pr_review",
                return_value=(
                    0,
                    json.dumps({"verdict": "APPROVE", "summary": "ok", "findings": []}),
                    False,
                ),
            ),
            mock.patch.object(factory, "distill_lessons_from_pr") as mock_distill,
            mock.patch.object(factory, "arm_auto_merge", return_value=True),
            mock.patch.object(factory, "AUTO_MERGE", True),
            mock.patch.object(factory, "run", return_value=_completed(0)),
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_single_pr(pr, "gemini-4-neon-medium")
        self.assertTrue(ok)
        mock_distill.assert_not_called()


def _dirty_pr(num: int = 42, branch: str = "factory/issue-42") -> dict:
    return {
        "number": num,
        "title": "feat: overlapping area",
        "url": f"https://github.com/nagonzalez/p4hub/pull/{num}",
        "body": f"Closes #{num}",
        "headRefName": branch,
        "headRefOid": "deadbeef",
        "author": {"login": "nagonzalez"},
        "statusCheckRollup": [],
        "mergeStateStatus": "DIRTY",
        "mergeable": "CONFLICTING",
    }


def _git_run_spy(
    merge_rc: int = 0,
    unmerged_files: str = "",
    porcelain: str = "M backend/src/api.rs\n",
    push_rc: int = 0,
    main_sha: str = "a" * 40,
):
    """Build a `factory.run` stand-in that fakes just enough git for the
    DIRTY-PR conflict-recovery flow, while recording every command."""
    calls: list[list[str]] = []

    def fake_run(cmd, **kwargs):
        calls.append(list(cmd))
        joined = " ".join(cmd)
        if "rev-parse" in joined and "origin/main" in joined:
            return _completed(0, stdout=main_sha + "\n")
        if "merge --no-edit origin/main" in joined:
            return _completed(merge_rc)
        if "--diff-filter=U" in joined:
            return _completed(0, stdout=unmerged_files)
        if "--porcelain" in joined:
            return _completed(0, stdout=porcelain)
        if "push" in cmd:
            return _completed(push_rc)
        if "diff" in joined:
            return _completed(0, stdout="@@ conflict hunk @@")
        return _completed(0)

    return fake_run, calls


class ConflictRecoveryTests(_StateDirTestCase):
    """DIRTY PR auto-update: clean auto-merge push, conflicted worker
    resolution, and the max-attempt needs-human guard."""

    def _patch_env(
        self,
        prs: list[dict],
        fake_run,
        *,
        basalt_ok: bool = True,
        gate_ok: bool = True,
        worker_rc: int = 0,
        quota_hit: bool = False,
    ):
        worktrees = Path(self.state_dir) / "worktrees"
        return (
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=prs),
            mock.patch.object(factory, "run", side_effect=fake_run),
            mock.patch.object(factory, "WORKTREES_DIR", worktrees),
            mock.patch.object(factory, "check_basalt_available", return_value=(basalt_ok, "mock")),
            mock.patch.object(factory, "run_verification_gate", return_value=(gate_ok, "gate")),
            mock.patch.object(factory, "run_pi_worker", return_value=(worker_rc, "worker error")),
            mock.patch.object(
                factory, "run_cloud_burst", return_value=(worker_rc == 0, "burst output", quota_hit)
            ),
            mock.patch.object(factory, "select_cloud_model", return_value=("burst-model", "quota ok")),
            mock.patch.object(factory, "burst_fallback_enabled", return_value=(True, "enabled")),
            mock.patch.object(factory, "arm_auto_merge", return_value=True),
            mock.patch.object(factory, "AUTO_MERGE", True),
            mock.patch.object(factory, "log"),
        )

    def test_pr_is_dirty_detects_dirty_and_conflicting_states(self) -> None:
        self.assertTrue(factory.pr_is_dirty({"mergeStateStatus": "DIRTY"}))
        self.assertTrue(factory.pr_is_dirty({"mergeStateStatus": "CLEAN", "mergeable": "CONFLICTING"}))
        self.assertFalse(factory.pr_is_dirty({"mergeStateStatus": "CLEAN", "mergeable": "MERGEABLE"}))
        self.assertFalse(factory.pr_is_dirty({}))

    def test_clean_auto_merge_pushes_without_any_worker(self) -> None:
        pr = _dirty_pr()
        # Mark the prior head SHA as approved so clean main merge re-arms auto-merge.
        factory.update_pr_review_state(
            lambda s: s.update({"42": {"approved_sha": pr["headRefOid"]}})
        )
        fake_run, calls = _git_run_spy(merge_rc=0, porcelain="")
        (
            p_prs,
            p_run,
            p_wt,
            p_basalt,
            p_gate,
            p_pi,
            p_burst,
            p_select,
            p_fallback,
            p_arm,
            _p_am,
            _p_log,
        ) = self._patch_env([pr], fake_run)
        with p_prs, p_run, p_wt, p_basalt, p_gate, p_pi as mock_pi, p_burst as mock_burst, \
                p_select, p_fallback, p_arm as mock_arm, _p_am, _p_log:
            ok = factory.recover_dirty_prs()
        self.assertTrue(ok)
        # Clean merge: merge attempted, gate passed, pushed with zero tokens.
        self.assertTrue(any("merge" in c and "--no-edit" in c for c in calls))
        self.assertTrue(
            any("push" in c and "HEAD:factory/issue-42" in c for c in calls)
        )
        mock_pi.assert_not_called()
        mock_burst.assert_not_called()
        # Auto-merge re-armed once pushed.
        mock_arm.assert_called_once()
        # Attempt tracker cleared for the PR after the successful update.
        self.assertEqual(factory.load_pr_conflict_state(), {})

    def test_conflicted_merge_dispatches_worker_commits_and_pushes(self) -> None:
        pr = _dirty_pr()
        fake_run, calls = _git_run_spy(
            merge_rc=1,
            unmerged_files="backend/src/api.rs\nfrontend/src/App.tsx\n",
        )
        (
            p_prs,
            p_run,
            p_wt,
            p_basalt,
            p_gate,
            p_pi,
            p_burst,
            p_select,
            p_fallback,
            p_arm,
            _p_am,
            _p_log,
        ) = self._patch_env([pr], fake_run)
        with p_prs, p_run, p_wt, p_basalt, p_gate, p_pi as mock_pi, p_burst as mock_burst, \
                p_select, p_fallback, p_arm as mock_arm, _p_am, _p_log:
            ok = factory.recover_dirty_prs()
        self.assertTrue(ok)
        # Local Basalt worker resolved the conflict (Basalt online).
        mock_pi.assert_called_once()
        mock_burst.assert_not_called()
        prompt = mock_pi.call_args[0][0]
        self.assertIn("backend/src/api.rs", prompt)
        self.assertIn("frontend/src/App.tsx", prompt)
        # Resolution committed and pushed as a merge commit; auto-merge stays
        # deferred while REVIEW_ENABLED=True so the cloud reviewer inspects
        # the worker's conflict edits first.
        commit_calls = [c for c in calls if "commit" in c]
        self.assertTrue(any("resolve conflicts with origin/main" in " ".join(c) for c in commit_calls))
        self.assertTrue(any("push" in c and "HEAD:factory/issue-42" in c for c in calls))
        mock_arm.assert_not_called()
        # Head SHA changed: attempt counters for the PR cleared.
        self.assertEqual(factory.load_pr_conflict_state(), {})

    def test_basalt_offline_falls_back_to_cloud_burst_worker(self) -> None:
        pr = _dirty_pr()
        fake_run, _calls = _git_run_spy(
            merge_rc=1, unmerged_files="backend/src/mcp.rs\n"
        )
        (
            p_prs,
            p_run,
            p_wt,
            p_basalt,
            p_gate,
            p_pi,
            p_burst,
            p_select,
            p_fallback,
            p_arm,
            _p_am,
            _p_log,
        ) = self._patch_env([pr], fake_run, basalt_ok=False)
        with p_prs, p_run, p_wt, p_basalt, p_gate, p_pi as mock_pi, p_burst as mock_burst, \
                p_select, p_fallback, p_arm, _p_am, _p_log:
            ok = factory.recover_dirty_prs()
        self.assertTrue(ok)
        mock_pi.assert_not_called()
        mock_burst.assert_called_once()

    def test_exhausted_attempts_escalates_needs_human_with_files(self) -> None:
        pr = _dirty_pr()
        # Prior tick already burned both attempts against this main SHA.
        factory.update_pr_conflict_state(
            lambda s: s.update(
                {
                    "42@" + "a" * 40: {
                        "attempts": factory.MAX_CONFLICT_ATTEMPTS,
                        "files": ["backend/src/api.rs"],
                    }
                }
            )
        )
        main_sha = "a" * 40
        fake_run, calls = _git_run_spy(merge_rc=1, main_sha=main_sha)
        with (
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[pr]),
            mock.patch.object(factory, "run", side_effect=fake_run),
            mock.patch.object(factory, "WORKTREES_DIR", Path(self.state_dir) / "worktrees"),
            mock.patch.object(factory, "set_labels") as mock_labels,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.recover_dirty_prs()
            # Second tick must not spam duplicate needs-human comments.
            ok_second = factory.recover_dirty_prs()
        self.assertFalse(ok)
        self.assertFalse(ok_second)
        # The linked issue is labeled needs-human once; the PR branch was never
        # touched again (no git worktree churn, no merge attempt).
        mock_labels.assert_called_once_with(42, add=["needs-human"])
        self.assertFalse(any("worktree" in " ".join(c) for c in calls))
        # The comment on issue #42 lists the conflicting files.
        comment_body = next(
            c[-1] for c in calls if "comment" in c and "issue" in c
        )
        self.assertIn("backend/src/api.rs", comment_body)

    def test_worker_failures_burn_attempts_then_escalate(self) -> None:
        pr = _dirty_pr()
        fake_run, calls = _git_run_spy(
            merge_rc=1,
            unmerged_files="backend/src/p4/mod.rs\n",
        )
        (
            p_prs,
            p_run,
            p_wt,
            p_basalt,
            p_gate,
            p_pi,
            p_burst,
            p_select,
            p_fallback,
            p_arm,
            _p_am,
            _p_log,
        ) = self._patch_env([pr], fake_run, worker_rc=1)
        with p_prs, p_run, p_wt, p_basalt, p_gate, p_pi as mock_pi, p_burst, \
                p_select, p_fallback, p_arm, _p_am, _p_log, \
            mock.patch.object(factory, "set_labels") as mock_labels:
            ok = factory.recover_dirty_prs()
        self.assertFalse(ok)
        # Worker ran once per attempt (both of the 2 attempts failed) ->
        # escalation, and the branch was never pushed.
        self.assertEqual(mock_pi.call_count, factory.MAX_CONFLICT_ATTEMPTS)
        self.assertFalse(any("push" in c for c in calls))
        mock_labels.assert_called_once_with(42, add=["needs-human"])
        # The bounded tracker recorded the conflicting files for the PR.
        state = factory.load_pr_conflict_state()
        entry = next(v for k, v in state.items() if k.startswith("42@"))
        self.assertEqual(entry["files"], ["backend/src/p4/mod.rs"])
        self.assertEqual(entry["attempts"], factory.MAX_CONFLICT_ATTEMPTS)


class DraftPrFilterTests(unittest.TestCase):
    def test_fetch_open_factory_prs_skips_drafts(self) -> None:
        payload = [
            {
                "number": 10,
                "headRefName": "factory/issue-10",
                "author": {"login": "nagonzalez"},
                "isDraft": True,
            },
            {
                "number": 11,
                "headRefName": "factory/issue-11",
                "author": {"login": "nagonzalez"},
                "isDraft": False,
            },
        ]
        fake_cp = subprocess.CompletedProcess(
            args=["gh"], returncode=0, stdout=json.dumps(payload), stderr=""
        )
        with (
            mock.patch.object(factory, "ALLOWED_AUTHORS", {"nagonzalez"}),
            mock.patch.object(factory, "run", return_value=fake_cp),
        ):
            prs = factory.fetch_open_factory_prs()
        self.assertEqual([p["number"] for p in prs], [11])


class BasaltDeepSeekReviewTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.state_dir = Path(self._tmp.name)
        for attr in ("STATE_DIR",):
            p = mock.patch.object(factory, attr, self.state_dir)
            p.start()
            self.addCleanup(p.stop)
        for attr in (
            "PR_RECOVERY_STATE_FILE",
            "PR_REVIEW_STATE_FILE",
            "CONFLICT_RECOVERY_STATE_FILE",
        ):
            p = mock.patch.object(
                factory, attr, self.state_dir / f"test-{attr}.json"
            )
            p.start()
            self.addCleanup(p.stop)

    def test_parse_review_json_strips_deepseek_think_block(self) -> None:
        raw = (
            "<think>Considering edge case {foo: bar} in diff...</think>\n"
            '```json\n{"verdict": "APPROVE", "summary": "Looks solid", "findings": []}\n```'
        )
        parsed = factory.parse_review_json(raw)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["verdict"], "APPROVE")
        self.assertEqual(parsed["summary"], "Looks solid")

    def test_run_basalt_pr_review_sends_explicit_model(self) -> None:
        captured: dict = {}

        class _FakeResp:
            def __enter__(self):
                return self

            def __exit__(self, *_a):
                return False

            def read(self) -> bytes:
                return json.dumps(
                    {
                        "choices": [
                            {
                                "message": {
                                    "content": '{"verdict": "APPROVE", "summary": "ok", "findings": []}'
                                }
                            }
                        ]
                    }
                ).encode("utf-8")

        def _fake_urlopen(req, timeout=None):
            captured["url"] = req.full_url
            captured["body"] = json.loads(req.data.decode("utf-8"))
            return _FakeResp()

        with (
            mock.patch.dict(
                factory.os.environ,
                {
                    "BASALT_OPENAI_BASE_URL": "http://basalt.example:8080/v1",
                    "BASALT_API_KEY": "test-key",
                },
            ),
            mock.patch.object(factory.urllib.request, "urlopen", side_effect=_fake_urlopen),
        ):
            rc, content = factory.run_basalt_pr_review("review this diff", "deepseek-review")
        self.assertEqual(rc, 0)
        self.assertEqual(captured["url"], "http://basalt.example:8080/v1/chat/completions")
        self.assertEqual(captured["body"]["model"], "deepseek-review")
        self.assertEqual(captured["body"]["max_tokens"], factory.BASALT_REVIEW_MAX_TOKENS)
        self.assertIn("APPROVE", content)

    def test_strip_noisy_diff_sections_omits_lockfiles_keeps_source(self) -> None:
        raw_diff = (
            "diff --git a/backend/Cargo.lock b/backend/Cargo.lock\n"
            "index 111..222 100644\n"
            "+huge lockfile churn\n"
            "diff --git a/frontend/src/App.tsx b/frontend/src/App.tsx\n"
            "index 333..444 100644\n"
            "+const ok = true;\n"
            "diff --git a/frontend/pnpm-lock.yaml b/frontend/pnpm-lock.yaml\n"
            "+more lockfile churn\n"
        )
        cleaned = factory.strip_noisy_diff_sections(raw_diff)
        self.assertIn("const ok = true;", cleaned)
        self.assertIn("diff omitted for reviewer speed: backend/Cargo.lock", cleaned)
        self.assertIn("diff omitted for reviewer speed: frontend/pnpm-lock.yaml", cleaned)
        self.assertNotIn("huge lockfile churn", cleaned)
        self.assertNotIn("more lockfile churn", cleaned)

    def test_basalt_review_defers_while_qwen4_queue_has_work(self) -> None:
        pr = {
            "number": 55,
            "title": "feat: thing (#55)",
            "url": "https://github.com/nagonzalez/p4hub/pull/55",
            "body": "Closes #55",
            "headRefName": "factory/issue-55",
            "headRefOid": "1" * 40,
            "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}],
            "mergeStateStatus": "CLEAN",
            "mergeable": "MERGEABLE",
        }
        with (
            mock.patch.object(factory, "REVIEW_ENABLED", True),
            mock.patch.object(factory, "BASALT_REVIEW_ENABLED", True),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[pr]),
            mock.patch.object(factory, "select_cloud_model", return_value=(None, "quota low")),
            mock.patch.object(factory, "check_basalt_available", return_value=(True, "ok")),
            mock.patch.object(
                factory,
                "has_pending_qwen4_work",
                return_value=(True, "2 unblocked ready issue(s) queued for qwen4"),
            ),
            mock.patch.object(factory, "review_single_pr") as mock_review,
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_open_prs()
        self.assertTrue(ok)
        mock_review.assert_not_called()

    def test_basalt_review_runs_when_qwen4_empty_and_defers_fixes(self) -> None:
        pr = {
            "number": 56,
            "title": "feat: another (#56)",
            "url": "https://github.com/nagonzalez/p4hub/pull/56",
            "body": "Closes #56",
            "headRefName": "factory/issue-56",
            "headRefOid": "2" * 40,
            "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}],
            "mergeStateStatus": "CLEAN",
            "mergeable": "MERGEABLE",
        }
        verdict_json = json.dumps(
            {
                "verdict": "REQUEST_CHANGES",
                "summary": "Fix nil check",
                "findings": [{"severity": "high", "file": "a.rs", "comment": "check"}],
            }
        )
        with (
            mock.patch.object(factory, "REVIEW_ENABLED", True),
            mock.patch.object(factory, "BASALT_REVIEW_ENABLED", True),
            mock.patch.object(factory, "fetch_open_factory_prs", return_value=[pr]),
            mock.patch.object(factory, "select_cloud_model", return_value=(None, "quota low")),
            mock.patch.object(factory, "check_basalt_available", return_value=(True, "ok")),
            mock.patch.object(
                factory,
                "has_pending_qwen4_work",
                return_value=(False, "qwen4 queue is completely empty"),
            ),
            mock.patch.object(
                factory,
                "fetch_linked_issue",
                return_value={"number": 56, "title": "t", "body": "b"},
            ),
            mock.patch.object(factory, "fetch_pr_diff", return_value="diff --git a/a.rs b/a.rs"),
            mock.patch.object(factory, "run_basalt_pr_review", return_value=(0, verdict_json)) as mock_basalt_rev,
            mock.patch.object(factory, "apply_review_fixes") as mock_fix,
            mock.patch.object(factory, "run"),
            mock.patch.object(factory, "log"),
        ):
            ok = factory.review_open_prs()
        self.assertTrue(ok)
        mock_basalt_rev.assert_called_once()
        # Must NOT spawn qwen4 mid-deepseek-review batch; saves pending_fix_verdict instead.
        mock_fix.assert_not_called()
        saved = factory.load_pr_review_state().get("56") or {}
        self.assertIn("pending_fix_verdict", saved)
        self.assertEqual(saved["pending_fix_verdict"]["verdict"], "REQUEST_CHANGES")


if __name__ == "__main__":
    unittest.main()
