#!/usr/bin/env python3
"""Unit tests for scripts/factory.py."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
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


if __name__ == "__main__":
    unittest.main()
