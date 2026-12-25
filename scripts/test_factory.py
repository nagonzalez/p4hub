#!/usr/bin/env python3
"""Unit tests for scripts/factory.py."""

from __future__ import annotations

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


if __name__ == "__main__":
    unittest.main()
