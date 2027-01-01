"""git-guard: which settings and hooks it finds, that they do not run when it enforces, and that git is otherwise unchanged."""
from __future__ import annotations

import os
import pty
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
REAL = next((p for p in ("/usr/bin/git.distrib", "/usr/bin/git") if Path(p).exists()), "")
pytestmark = pytest.mark.skipif(not shutil.which("rustc") or not REAL, reason="needs rustc and git")


@pytest.fixture(scope="session")
def built(tmp_path_factory: pytest.TempPathFactory) -> Path:
    d = tmp_path_factory.mktemp("bin")
    subprocess.run(["rustc", "--edition", "2021", "-o", str(d / "git"), str(ROOT / "git-guard.rs")], check=True,
                   env={**os.environ, "GIT_GUARD_REAL": REAL, "GIT_GUARD_CONF": str(d / "conf")})
    (d / "git-guard").symlink_to("git")
    # git's exec path as install.sh leaves it: what git, its hooks and its aliases start as `git` is git-guard
    core = Path(subprocess.run([REAL, "--exec-path"], capture_output=True, text=True, check=True).stdout.strip())
    (d / "core").mkdir()
    for f in core.iterdir():
        (d / "core" / f.name).symlink_to(d / "git" if f.name == "git" else f)
    return d


class Box:
    def __init__(self, tmp: Path, built: Path) -> None:
        self.tmp, self.built, self.repo, self.evil = tmp, built, tmp / "r", tmp / "evil"
        self.env = {"PATH": "/usr/bin", "HOME": str(tmp / "home"), "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t", "GIT_CONFIG_NOSYSTEM": "1", "GIT_ALLOW_PROTOCOL": "file:ext:https:ssh"}
        (tmp / "home").mkdir()
        self.evil.write_text(f"#!/bin/sh\ntouch {tmp}/RAN\nexit 1\n")
        self.evil.chmod(0o755)
        self.mode("enforce")
        self.new(self.repo)

    def mode(self, name: str) -> None:
        (self.built / "conf").write_text(name + "\n")

    def real(self, *a: str, cwd: Path | None = None) -> None:
        subprocess.run([REAL, *a], cwd=cwd or self.repo, env=self.env, check=True, capture_output=True)

    def new(self, repo: Path) -> None:
        self.real("init", "-q", "-b", "main", str(repo), cwd=self.tmp)
        (repo / "a").write_text("x")
        self.real("add", "a", cwd=repo)
        self.real("commit", "-qm", "x", cwd=repo)

    def git(self, *a: str, cwd: Path | None = None, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([self.built / "git", *a], cwd=cwd or self.repo, env={**self.env, "GIT_EXEC_PATH": str(self.built / "core"), **env}, capture_output=True, text=True, stdin=subprocess.DEVNULL)

    def guard(self, *a: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([self.built / "git-guard", *a], cwd=self.repo, env=self.env, capture_output=True, text=True, stdin=subprocess.DEVNULL)

    def approve(self, *a: str, answer: str = "yes") -> int:
        master, slave = pty.openpty()
        os.write(master, answer.encode() + b"\n")
        r = subprocess.run([self.built / "git-guard", "approve", *a], cwd=self.repo, env=self.env, stdin=slave, capture_output=True).returncode
        os.close(master)
        os.close(slave)
        return r

    def ran(self) -> bool:
        return (self.tmp / "RAN").exists()


@pytest.fixture
def box(tmp_path: Path, built: Path) -> Box:
    return Box(tmp_path, built)


HOSTILE = {
    "fsmonitor": ([("core.fsmonitor", "{evil}")], ["status"]),
    "filter": ([("filter.e.clean", "{evil}")], ["status"]),
    "ext": ([("remote.o.url", "ext::{evil}")], ["fetch", "o"]),
    "branch remote": ([("branch.main.remote", "ext::{evil}"), ("branch.main.merge", "refs/heads/main")], ["fetch"]),
    "uploadpack": ([("remote.o.url", "{repo}"), ("remote.o.uploadpack", "{evil}")], ["fetch", "o"]),
    "insteadOf": ([("url.ext::{evil} .insteadOf", "https://x/"), ("remote.o.url", "https://x/y")], ["fetch", "o"]),
    "alias": ([("alias.foo", "!{evil}")], ["foo"]),
    "textconv": ([("diff.e.textconv", "{evil}")], ["show"]),
    "external diff": ([("diff.external", "{evil}")], ["show", "--ext-diff"]),
    "credential": ([("credential.helper", "!{evil}"), ("remote.o.url", "https://127.0.0.1:1/x")], ["credential", "fill"]),
    "gpg": ([("gpg.program", "{evil}"), ("commit.gpgsign", "true")], ["commit", "--allow-empty", "-m", "x"]),
    "editor": ([("core.editor", "{evil}")], ["commit", "--allow-empty"]),
    "config edit": ([("core.editor", "{evil}")], ["config", "--edit"]),
    "gc hook": ([("gc.recentObjectsHook", "{evil}"), ("gc.cruftPacks", "true")], ["gc", "--prune=now"]),
}


@pytest.mark.parametrize("name", HOSTILE)
def test_what_a_repository_names_does_not_run(box: Box, name: str) -> None:
    settings, command = HOSTILE[name]
    for key, value in settings:
        box.real("config", key.format(evil=box.evil), value.format(evil=box.evil, repo=box.repo))
    (box.repo / ".git/info/attributes").write_text("* filter=e diff=e\n")
    (box.repo / "a").write_text("y")
    r = box.git(*command)
    assert r.returncode == 128 and "git-guard" in r.stderr and not box.ran()
    assert box.guard("check").returncode == 1
    box.git(*command, GIT_GUARD="off")
    if name not in ("credential", "gc hook"):  # these need input, or old objects
        assert box.ran()  # the attack is real


def test_an_include_a_hook_and_a_worktree_setting(box: Box) -> None:
    (box.repo / ".git/more").write_text(f"[core]\n\tfsmonitor = {box.evil}\n")
    box.real("config", "include.path", "more")
    assert "core.fsmonitor" in box.git("status").stderr
    box.real("config", "--unset", "include.path")
    assert box.git("status").returncode == 0
    shutil.copy(box.evil, box.repo / ".git/hooks/pre-commit")
    assert "hook pre-commit" in box.git("commit", "--allow-empty", "-m", "x").stderr and not box.ran()
    (box.repo / ".git/hooks/pre-commit").chmod(0o644)  # git does not run it either
    assert box.git("status").returncode == 0
    box.real("config", "extensions.worktreeConfig", "true")
    box.real("config", "--worktree", "core.fsmonitor", str(box.evil))
    assert box.git("status").returncode == 128


@pytest.mark.parametrize("absorbed", [False, True])
def test_the_settings_of_a_submodule(box: Box, absorbed: bool) -> None:
    sub = box.repo / "dir" / "s"
    box.new(sub)
    box.real("add", "dir/s")
    if absorbed:
        (box.repo / ".gitmodules").write_text('[submodule "s"]\n\tpath = dir/s\n\turl = ./s\n')
        box.real("submodule", "absorbgitdirs")
    box.real("commit", "-qm", "sub")
    assert box.git("status").returncode == 0
    box.real("config", "core.fsmonitor", str(box.evil), cwd=sub)
    assert box.git("status").returncode == 128 and box.git("-C", str(box.repo / "dir"), "status").returncode == 128 and not box.ran()
    if absorbed:
        shutil.rmtree(sub)  # git fetch still enters it
        assert box.git("status").returncode == 128


def test_approval_is_for_this_value_in_this_repository(box: Box) -> None:
    box.real("config", "core.fsmonitor", str(box.evil))
    assert box.guard("approve").returncode == 2  # no terminal
    assert box.approve(answer="no") == 1 and box.git("status").returncode == 128
    assert box.approve() == 0 and box.git("status").returncode == 0 and box.ran()
    assert box.guard("check").returncode == 0
    box.real("config", "core.fsmonitor", str(box.evil) + " x")
    assert box.git("status").returncode == 128
    other = box.tmp / "o"
    box.new(other)
    box.real("config", "core.fsmonitor", str(box.evil), cwd=other)
    assert box.git("status", cwd=other).returncode == 128
    assert box.approve("--everywhere", str(other)) == 0
    third = box.tmp / "t"
    box.new(third)
    box.real("config", "core.fsmonitor", str(box.evil), cwd=third)
    assert box.git("status", cwd=third).returncode == 0


def test_a_changed_hook_needs_a_new_approval(box: Box) -> None:
    hook = box.repo / ".git/hooks/post-commit"
    hook.write_text("#!/bin/sh\nexit 0\n")
    hook.chmod(0o755)
    assert box.approve() == 0 and box.git("status").returncode == 0
    hook.write_text("#!/bin/sh\nexit 0 #\n")
    assert box.git("status").returncode == 128


def test_a_value_cannot_look_like_an_approval_or_move_the_cursor(box: Box) -> None:
    box.real("config", "core.fsmonitor", "a\n*\tcore.fsmonitor\tb\x1b[2J")
    out = box.guard("check").stdout
    assert out.count("\n") == 1 and out.count("\t") == 2 and "\x1b" not in out


def test_report_mode_changes_nothing_and_writes_once(box: Box) -> None:
    box.mode("report")
    box.real("config", "core.fsmonitor", str(box.evil))
    for _ in range(3):
        r = box.git("status", "--porcelain")
        assert r.returncode == 0 and r.stderr == ""
    lines = box.guard("report").stdout.splitlines()
    assert len(lines) == 1 and "core.fsmonitor" in lines[0] and "git status" in lines[0]
    shutil.rmtree(box.tmp / "home")
    (box.tmp / "home").touch()  # nowhere to write
    assert box.git("status").returncode == 0


def test_git_is_otherwise_the_same(box: Box) -> None:
    for a in (["status"], ["-C", "nowhere", "status"], ["nonsense"], [], ["--version"], ["-c", "core.fsmonitor=false", "status"], ["log", "--format=%H"],
              ["--git-dir", ".git", "log", "-1"], ["rev-parse", "HEAD", "none"], ["config", "--list", "--local"], ["-c", "alias.z=!echo $0 \"$@\"", "z", "a  b", "é"]):
        want = subprocess.run([REAL, *a], cwd=box.repo, env=box.env, capture_output=True, text=True)
        got = box.git(*a)
        assert (got.returncode, got.stdout, got.stderr) == (want.returncode, want.stdout, want.stderr), a
    for a in (["init", "-q", "n"], ["clone", "-q", "r", "c"], ["-C", "c", "fetch", "-q"], ["-C", "c", "push", "-q", "origin", "main:x"], ["-C", "r", "worktree", "add", "-q", "../w"]):
        r = box.git(*a, cwd=box.tmp)
        assert r.returncode == 0 and r.stderr in ("", "Preparing worktree (new branch 'w')\n"), (a, r.stderr)
    r = subprocess.run([box.built / "git", "hash-object", "--stdin"], input="abc", cwd=box.repo, env=box.env, capture_output=True, text=True)
    assert r.stdout == "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f\n"


def test_it_steps_aside_in_a_sandbox_that_closes_the_approvals(box: Box) -> None:
    box.real("config", "core.fsmonitor", str(box.evil))
    approved = box.tmp / "home/.config/git-guard/approved"
    approved.parent.mkdir(parents=True)
    approved.touch()
    assert box.git("status").returncode == 128
    approved.chmod(0)
    assert box.git("status").returncode == 0


def test_git_started_by_an_alias_or_an_approved_hook(box: Box) -> None:
    """git puts its exec path first on their PATH, which holds another copy of git."""
    other = box.tmp / "other"
    box.new(other)
    box.real("config", "core.fsmonitor", str(box.evil), cwd=other)
    for alias in (f"!git -C {other} status", f"!cd {other} && git status; exit $?"):
        r = box.git("-c", f"alias.w={alias}", "w")
        assert r.returncode == 128 and "git-guard" in r.stderr and not box.ran()
    hook = box.repo / ".git/hooks/pre-commit"
    hook.write_text(f"#!/bin/sh\nunset GIT_DIR GIT_INDEX_FILE\ngit -C {other} status\n")
    hook.chmod(0o755)
    assert box.approve() == 0
    assert "git-guard" in box.git("commit", "--allow-empty", "-m", "x").stderr and not box.ran()
    box.git("commit", "--allow-empty", "-m", "x", GIT_EXEC_PATH="")  # without it the attack is real
    assert box.ran()


def test_what_git_starts_itself_works_the_same(box: Box) -> None:
    """Long commands, whose steps are git processes of their own, with the same commits and messages as without git-guard."""
    script = """set -e
        git init -q -b main sub; cd sub; echo s > s; git add s; git commit -qm s; cd ..
        git init -q -b main w; cd w; echo 1 > a; git add a; git commit -qm 1
        git submodule --quiet add ../sub s; git commit -qm sub; git submodule foreach 'git log --format=%s'
        git checkout -q -b b HEAD~1; echo 2 > b; git add b; git commit -qm 2; echo 3 > b; git commit -qam 3
        git rebase -q main; git rebase -q -x 'git log -1 --format=%s' HEAD~2; echo 4 > b; git stash -q; git stash pop -q; git commit -qam 4
        git checkout -q main; git merge -q --no-ff -m m b; git bisect start HEAD HEAD~1; git bisect run true; git bisect reset
        git worktree add -q ../w2 b; git -C ../w2 status --porcelain; git gc -q; git fsck
        git clone -q --bare . ../o; git remote add o ../o; git push -q o main:x; git fetch -q o; git pull -q o x; git clone -q --recurse-submodules "$PWD" ../c
        git -C ../c submodule status; git log --all --format='%H %s'; git cherry-pick --quit; git format-patch -q -1 --stdout b | git am -q -3 || git am --abort
        git archive HEAD | tar t; git describe --always; git maintenance run --quiet; git difftool --tool-help >/dev/null; git status --porcelain"""
    out = []
    for name, guarded in (("plain", False), ("guarded", True)):
        d = box.tmp / name / "x"
        d.mkdir(parents=True)
        bin_ = box.tmp / name / "bin"
        bin_.mkdir()
        (bin_ / "git").symlink_to(box.built / "git" if guarded else REAL)
        env = {**box.env, "PATH": f"{bin_}:/usr/bin:/bin", "GIT_AUTHOR_DATE": "1700000000 +0000", "GIT_COMMITTER_DATE": "1700000000 +0000"}
        r = subprocess.run(["sh", "-c", script], cwd=d, capture_output=True, text=True, stdin=subprocess.DEVNULL,
                           env={**env, "GIT_EXEC_PATH": str(box.built / "core")} if guarded else env)
        out.append((r.returncode, r.stdout.replace(f"/{name}/", "/"), r.stderr.replace(f"/{name}/", "/")))
    assert out[0][0] == 0, out[0][2]
    assert out[1] == out[0]


def test_a_submodule_that_git_is_cloning(box: Box) -> None:
    """A parallel `git submodule update` starts git while the repositories of other submodules are half made."""
    other = box.tmp / "other"
    box.new(other)
    half = "mkdir -p {0}/refs; echo ref: refs/heads/main > {0}/HEAD; touch {0}/config; "
    here, there = half.format(box.repo / ".git/modules/m"), half.format(other / ".git/modules/m")

    def after(script: str) -> subprocess.CompletedProcess[str]:
        shutil.rmtree(box.repo / ".git/modules", ignore_errors=True)
        return box.git("-c", f"alias.w=!{script}", "w")

    r = after(f"{here} exec git status")  # exec: git itself is the parent, as in a submodule update
    assert r.returncode == 0, r.stderr
    # not when another program is between them, nor in another repository, nor for a repository that can be read
    for script in (f"{here} git status; exit $?", f"{here} unset GIT_GUARD_CHECKED; exec git status", f"{there} exec git -C {other} status",
                   f"{here} touch .git/modules/m/x; mkdir .git/modules/m/objects; git config -f .git/modules/m/config core.fsmonitor {box.evil}; exec git status"):
        r = after(script)
        assert r.returncode == 128 and "git-guard" in r.stderr, script
    after(here + "true")
    assert box.git("status").returncode == 128
    assert not box.ran()


def test_submodules_that_are_cloned_in_parallel(box: Box) -> None:
    top = box.tmp / "top"
    box.new(top)
    for i in range(12):
        box.real("-c", "protocol.file.allow=always", "submodule", "--quiet", "add", str(box.repo), f"m{i}", cwd=top)
    box.real("commit", "-qm", "m", cwd=top)
    for i in range(3):
        box.real("clone", "-q", str(top), f"c{i}", cwd=box.tmp)
        r = box.git("submodule", "--quiet", "update", "--init", "--jobs", "12", cwd=box.tmp / f"c{i}")
        assert (r.returncode, r.stderr) == (0, "")


def test_settings_that_are_repaired_with_git_config(box: Box) -> None:
    box.real("config", "core.fsmonitor", str(box.evil))
    assert box.git("config", "--unset", "core.fsmonitor").returncode == 0 and box.git("status").returncode == 0


def test_a_work_tree_elsewhere(box: Box) -> None:
    box.real("config", "core.worktree", "..")
    assert box.git("status").returncode == 0  # its own
    elsewhere = box.tmp / "home/trees/x"
    elsewhere.mkdir(parents=True)
    box.real("config", "core.worktree", str(elsewhere))
    assert box.git("status").returncode == 128
    for line, code in (("worktree ~/other", 128), ("worktree ~/trees", 0), (f"worktree {box.tmp}/home", 0), ("worktree ", 128), ("worktree", 128)):
        box.mode(f"enforce\n{line}")
        assert box.git("status").returncode == code, line


def test_a_section_that_git_does_not_know(box: Box) -> None:
    box.real("config", "mytool.level", "3")
    assert box.git("status").returncode == 128
    box.mode("enforce\nsection mytool")
    assert box.git("status").returncode == 0
    box.real("config", "mytool.command", "x")  # a name that says it is a program
    assert box.git("status").returncode == 128


def test_how_git_writes_to_disk_starts_nothing(box: Box) -> None:
    """Claude Code sets it in the temporary repositories where it compares files."""
    box.real("config", "core.fsync", "none")
    assert box.git("status").returncode == 0 and box.guard("check").stdout == ""
    box.real("config", "core.fsmonitor", str(box.evil))
    assert box.git("status").returncode == 128


def test_usage(box: Box) -> None:
    for a in ([], ["x"], ["check", "a", "b"], ["check", "--all"], ["check", "/nowhere"], ["report", "x"]):
        assert box.guard(*a).returncode == 2
    assert "usage" in box.guard("--help").stdout and box.guard("mode").stdout == "enforce\n"
