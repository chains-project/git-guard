# git-guard

git runs programs that a repository names in its settings and hooks: `core.fsmonitor`, filters, `ext::` remotes, `.git/hooks`. So when a coding agent in a sandbox can write a
repository, a plain `git status` **outside** the sandbox runs what the agent chose, with all your rights.

git-guard stands before `git`. It reads the settings and hooks first, which starts nothing, and stops git when one is neither known to be harmless nor approved by you.

```console
$ git status
git-guard: git did not start: this repository names programs that nobody approved
  /home/me/project/.git: core.fsmonitor = /tmp/x.sh
To approve them, in a terminal: git-guard approve DIR
```

## Install

Linux, with `rustc`, and `dpkg-divert` (Debian, Ubuntu). One Rust file, no dependency.

```bash
./install.sh             # /usr/bin/git becomes git-guard, git itself /usr/bin/git.distrib; it only reports. Same for /usr/lib/git-core/git
git-guard report         # what it would have stopped so far
git-guard approve DIR    # your answer, for this value of the setting or this content of the hook
./install.sh --enforce   # from now on, git stops
./install.sh --remove    # git as before
```

Clone it where no sandboxed agent can write: `install.sh` asks for sudo. For an account without sudo, `./install.sh --print-root` prints the command for the one that has it.

git puts `/usr/lib/git-core` first on the `PATH` of its hooks and aliases, so the `git` they start is the copy there. The first version left
that one alone: run `./install.sh` again.

Installing replaces the files `/usr/bin/git` and `/usr/lib/git-core/git`. A sandbox that allows programs by inode, such as nono with `command_policies`, then refuses git in the sessions already open: restart them, or
use `git.distrib` there.

- `git-guard check DIR`: what is not approved there
- `git-guard approve --everywhere DIR`: the same setting in every repository, such as a credential helper of yours
- `GIT_GUARD=off git ...`: past it, once

`/etc/git-guard.conf` holds `report` or `enforce`, and optional lines:

- `worktree ~/projects`: a repository may put its work tree (`core.worktree`) below this directory. Its own directory is always allowed
- `section NAME`: settings of a tool of yours, which git does not read

## What it guarantees, and what not

In `enforce` mode, `git` does not start in a repository with a setting or hook that is not known to be harmless, those of its submodules included. Unknown settings count as harmful.
The [tests](tests/test_git_guard.py) run 14 attacks: each is stopped, and all but two are shown to work without git-guard.

It does not cover:

- a setting changed between its check and git's own reading
- what an approved hook runs in turn, such as a script in the repository: approve only hooks that run what the agent cannot write. The git
  commands in it are checked
- git commands started under a name of their own, such as `git-upload-pack` or `/usr/lib/git-core/git-status`
- programs with a git library of their own (libgit2, JGit), or that call `/usr/bin/git.distrib`
- the hooks of another local repository that you push to
- what else you run from the repository: a Makefile, tests, an editor's project settings

In a sandbox that closes `~/.config/git-guard`, it steps aside: a program started there gains nothing.

It costs 3 to 10 ms a call, also for the git processes that git starts itself: a command on many submodules, or `git gc`, takes longer.
This grows with the number of submodules: with 5, `git submodule status` takes 0.1 s more; with 40, 2 to 3 s more, and `git submodule update` 1 s.

## Development

`python3 -m pytest tests` needs `rustc`, git and pytest. Written with AI assistance. Related: [chains-nono](https://github.com/chains-project/chains-nono), a sandbox profile for coding agents,
whose [findings](https://github.com/chains-project/chains-nono/blob/main/docs/findings.md#git-settings-written-in-a-session-run-programs-outside) show the problem.
