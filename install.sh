#!/bin/bash
# Put git-guard before git on this host: /usr/bin/git becomes git-guard, git itself /usr/bin/git.distrib (dpkg-divert, so upgrades of the
# package git keep working). The same for /usr/lib/git-core/git, the copy that hooks, aliases and git itself start. Run as yourself in a terminal: it builds as you, and asks sudo once. Repeating is safe.
#   install.sh              install or update; a new installation only reports
#   install.sh --enforce    from now on git stops at what is not approved
#   install.sh --report     back to reporting
#   install.sh --remove     git as before
#   install.sh --print-root [--enforce]   for an account without sudo: build, and print the command for the account that has it. Root copies the
#                           program, checks the copy, and runs nothing of this account before that
set -euo pipefail
print_root=
if [ "${1:-}" = --print-root ]; then print_root=1; shift; fi
case "${1:-}" in "" | --enforce | --report | --remove) ;; *) sed -n '2,11s/^# \?//p' "$0" >&2; exit 2 ;; esac
[ "$(id -u)" != 0 ] || { echo "install.sh: run it as yourself, not as root" >&2; exit 2; }

if [ "${1:-}" = --remove ]; then
  [ -z "$print_root" ] || { echo "install.sh: --remove needs sudo" >&2; exit 2; }
  exec sudo sh -euc 'for git in /usr/lib/git-core/git /usr/bin/git; do
      dpkg-divert --list $git | grep -q git.distrib || continue
      [ -x $git.distrib ]
      rm -f $git
      dpkg-divert --quiet --local --rename --divert $git.distrib --remove $git
    done
    rm -f /usr/bin/git-guard /etc/git-guard.conf; git --version'
fi

if [ -n "$print_root" ]; then
  built=$HOME/.cache/git-guard-build
  mkdir -p "$built"
else
  built=$(mktemp -d)
  trap 'rm -r "$built"' EXIT
fi
rustc -O -C strip=symbols --edition 2021 -o "$built/git-guard" "$(dirname "$(readlink -f "$0")")/git-guard.rs"
"$built/git-guard" --help >/dev/null
# it exists from the start: git-guard knows a sandbox by not being allowed to open it
mkdir -p ~/.config/git-guard ~/.local/state/git-guard && touch ~/.config/git-guard/approved

# The new file is complete before it takes the name, so git is missing for the time of two renames only
as_root='built=$1 mode=$2 sum=$3
  install -m 644 -o root -g root "$built" /usr/bin/git-guard.new
  echo "$sum  /usr/bin/git-guard.new" | sha256sum --check --quiet || { rm -f /usr/bin/git-guard.new; exit 1; }
  chmod 755 /usr/bin/git-guard.new
  for git in /usr/bin/git /usr/lib/git-core/git; do
    [ -x $git ] || [ -x $git.distrib ] || { echo "install.sh: no $git" >&2; exit 1; }
    install -m 755 -o root -g root /usr/bin/git-guard.new $git.guard
    if ! dpkg-divert --list $git | grep -q git.distrib; then
      dpkg-divert --quiet --local --rename --divert $git.distrib --add $git
    fi
    if ! $git.distrib --version >/dev/null; then echo "install.sh: $git.distrib does not work" >&2; exit 1; fi
    mv -f $git.guard $git
  done
  mv -f /usr/bin/git-guard.new /usr/bin/git-guard
  conf=/etc/git-guard.conf
  if [ -n "$mode" ] || [ ! -e $conf ]; then
    { echo "${mode:-report}"; if [ -e $conf ]; then sed -E "/^(report|enforce)\$/d" $conf; fi; } > $conf.new
    mv $conf.new $conf
  fi
  chmod 644 /etc/git-guard.conf'
mode=$(printf %s "${1:-}" | sed 's/^--//')
sum=$(sha256sum "$built/git-guard" | cut -d" " -f1)
if [ -n "$print_root" ]; then
  printf 'sudo sh -euc %q sh %q %q %q\n' "$as_root" "$built/git-guard" "$mode" "$sum"
  exit
fi
sudo sh -euc "$as_root" sh "$built/git-guard" "$mode" "$sum"
echo "$(git --version), behind git-guard in mode $(git-guard mode)"
