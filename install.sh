#!/usr/bin/env bash
# BipAgents — install for the person running it, in their own account (no sudo):
#   curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
# Options are passed on to the installer: --dry-run, --ports 9200, --languages fr,en
# Later: `bash ~/BipAgents/install.sh update` brings it up to date (and offers to do it each night).
# Channels: an install follows `stable` (what was promoted after the pre-test) where the repository has it, else `main`;
# `bipagents update --channel pre-test` (or BIPAGENTS_CHANNEL=pre-test at install) follows each publication first, and
# moves the install to the public repository that has that channel (the BipAgents organisation's); `--channel stable`
# back. Remembered in the checkout (git config bipagents.channel).
# An install exported on another machine (`bipagents export --moving`), moved here: `… | bash -s -- import <file>`.
# One's agents (or a Hermes alone) sent to a place of the all-included offer: `… | bash -s -- send <address> <code>`.
set -euo pipefail

# Wrap entire script in a function so bash parses it completely BEFORE `git checkout` / `git pull`
# can overwrite `install.sh` on disk, and always `exec` Python at the end so its exit code propagates verbatim.
_bipagents_install_main() {
# Desktop accounts often inherit 0002. Keep any stricter mask, but never
# create group-writable install files (including uv's parent directories).
umask go-w
# The local account switch must work without Internet, even when uv cannot refresh its cache.
if [ "${1:-}" = home-link ]; then
  installer="$(dirname "${BASH_SOURCE[0]:-$HOME/BipAgents/install.sh}")/installer"
  exec env PYTHONPATH="$installer" "$installer/.venv/bin/python" -m bipinstall "$@"
fi
# Retired option. Return before fetching code, switching channels or setting up uv.
if [ "${1:-}" = update ]; then
  for arg in "$@"; do
    if [ "$arg" = --apply-to-my-hermes ]; then
      installer="$(dirname "${BASH_SOURCE[0]:-$HOME/BipAgents/install.sh}")/installer"
      python="$installer/.venv/bin/python"
      [ -x "$python" ] || python=python3
      exec "$python" -IB "$installer/bipinstall/coexist_notice.py"
    fi
  done
fi
REPO_URL="${BIPAGENTS_REPO:-https://github.com/BipAgents/BipAgents.git}"
DIR="${BIPAGENTS_DIR:-$HOME/BipAgents}"
# Every public repository an install may follow or be moved to (installer/bipinstall/public_repo.py: KNOWN), newest last.
KNOWN_REPOS="https://github.com/Alexbob0/BipAgents.git https://github.com/BipAgents/BipAgents.git"  # known-public-repos

unset BIPAGENTS_REFUSED   # said by can_go below, in this run only

# --channel <stable|pre-test|main> is this script's (taken out of what goes on to the installer).
channel="${BIPAGENTS_CHANNEL:-}"
args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --channel) channel="${2:-}"; shift; [ $# -gt 0 ] && shift ;;
    --channel=*) channel="${1#--channel=}"; shift ;;
    *) args+=("$1"); shift ;;
  esac
done
set -- ${args[@]+"${args[@]}"}
case "$channel" in
  ""|stable|pre-test|main) ;;
  *) echo "BipAgents: --channel stable, pre-test or main" >&2; exit 2 ;;
esac
# `update --check` only says what is new: nothing here moves the checkout (no pull, no other channel or repository;
# review R8), the installer fetches and compares
check_only=""
if [ "${1:-}" = update ]; then
  for arg in "$@"; do [ "$arg" = --check ] && check_only=1; done
fi
if [ -n "$check_only" ] && [ -n "$channel" ]; then
  echo "BipAgents: --check says what is new on the branch followed now; --channel takes effect at the update" >&2
  channel=""
fi
known() { case " $KNOWN_REPOS " in *" ${1%.git}.git "*) return 0 ;; esac; return 1; }
# BIPAGENTS_TO_REPO=<address>: the public repository BIPAGENTS_TO's commit lives in (the guichet's update orders name
# it: the switch to the organisation's repository, and its way back); one of KNOWN_REPOS only.
if [ -n "${BIPAGENTS_TO_REPO:-}" ]; then
  known "$BIPAGENTS_TO_REPO" || { echo "BipAgents: $BIPAGENTS_TO_REPO is not one of BipAgents' public repositories" >&2; exit 2; }
  REPO_URL="${BIPAGENTS_TO_REPO%.git}.git"
fi

need() { command -v "$1" >/dev/null 2>&1 || { echo "BipAgents needs $1. $2" >&2; exit 1; }; }
need git "macOS: xcode-select --install · Debian/Ubuntu: sudo apt install git · Fedora: sudo dnf install git"
need curl ""

# What only serves the install (downloaded packages) never stays on disk: uv and pip use a temporary cache and remove
# it. An update downloads again what it needs.
export UV_NO_CACHE=1 PIP_NO_CACHE_DIR=1

if ! command -v uv >/dev/null 2>&1; then
  echo "Installing uv (Python manager, in ~/.local/bin)…"
  curl -LsSf https://astral.sh/uv/install.sh | sh
  export PATH="$HOME/.local/bin:$PATH"
fi

# BIPAGENTS_TO=<commit> (its 40 characters): that version rather than the latest, ahead or back (a server of the
# all-included offer, by the guichet's waves: guichet/bipguichet/waves.py).
to_version() {
  if [ -n "${BIPAGENTS_TO_REPO:-}" ] && install_clone && [ "$(origin)" != "$REPO_URL" ]; then
    git -C "$DIR" remote set-url origin "$REPO_URL"   # the commit lives there (its way back: the one before)
  fi
  git -C "$DIR" fetch --depth 1 --quiet origin "$BIPAGENTS_TO" || return 1
  can_go FETCH_HEAD "${BIPAGENTS_TO:0:12}" || return 1
  git -C "$DIR" checkout --quiet -B main FETCH_HEAD
}

# Whether this account may go to a version that is already fetched ($1: its commit, $2: how it is named to the person):
# every way this checkout moves to another version than the next one of its branch asks it (an order, a channel, a
# branch that went back). No: why is said, and kept in BIPAGENTS_REFUSED for the installer; the version stays.
can_go() {
  local has needed
  # A restored vault can have a different grant from the disk. An older bridge would ask for the wrong one, even with
  # sealed keys version 1.
  if [ -e "$HOME/.local/share/bipagents/space/vault-service.json" ] &&
      ! git -C "$DIR" cat-file -e "$1:bridge-rs/RESTORED_VAULT_SERVICE" 2>/dev/null; then
    refuse "$2 cannot open the restored vault"; return 1
  fi
  # A place whose vault's keys are sealed never goes to a version without them (lots 1 and 2 of the design note
  # « Clé du coffre »): its bridge would make keys again in clear and no longer read its stores. The versions that
  # carry them say so in bridge-rs/SEALED_KEYS_VERSION (installer/tests/test_review_lot3_pass2.py).
  if vault_sealed; then
    has=$(git -C "$DIR" cat-file -p "$1:bridge-rs/SEALED_KEYS_VERSION" 2>/dev/null | sed -n 1p | tr -dc 0-9)
    if [ "${has:-0}" -lt "$SEALED_KEYS_NEEDED" ]; then
      refuse "the vault's keys are sealed here, and $2 doesn't carry them"; return 1
    fi
  fi
  # Conversations the Rust engine wrote (1.3) are read by a version that knows their format only: an older one would
  # show them as they were before the switch, and what was said since would be gone from the person's sight. The
  # versions say it in bridge-rs/RUST_CONVERSATIONS_VERSION (installer/tests/test_refused_versions.py).
  if rust_conversations; then
    needed=$(conversations_of HEAD) || needed=1
    [ "$needed" -ge 1 ] || needed=1
    if ! has=$(conversations_of "$1"); then
      refuse "whether $2 reads the conversations written here by the new engine could not be checked"; return 1
    fi
    if [ "$has" -lt "$needed" ]; then
      refuse "$2 cannot read the conversations already written here by the new engine"; return 1
    fi
  fi
}

refuse() {
  export BIPAGENTS_REFUSED="$1. BipAgents stays on its current version."
  echo "BipAgents: $BIPAGENTS_REFUSED" >&2
}

# The Rust engine's conversations that version $1 reads: its marker's first line; 1 for 1.3, published before the
# marker; 0 without that engine. Fails when that can't be read (a light copy fetches the file from its origin).
conversations_of() {
  local files said
  files=$(git -C "$DIR" ls-tree --name-only "$1" -- bridge-rs/RUST_CONVERSATIONS_VERSION \
          bridge-rs/src/threads/activation.rs 2>/dev/null) || return 1
  case "$files" in
    *RUST_CONVERSATIONS_VERSION*)
      said=$(git -C "$DIR" cat-file -p "$1:bridge-rs/RUST_CONVERSATIONS_VERSION" 2>/dev/null) || return 1
      said=$(printf '%s\n' "$said" | sed -n 1p | tr -dc 0-9)
      [ -n "$said" ] && echo "$said" ;;
    *activation.rs*) echo 1 ;;
    *) echo 0 ;;
  esac
}

# The Rust engine has written conversations of this account: its bridge runs it, or its switch (or its way back to
# Hermes) is under way (installer/bipinstall/migrations.py: rust-switch.json, or its copy in migrations.json when that
# file could not be written). Settings that are there but can't be read count as a yes.
rust_conversations() {
  local config="$HOME/.config/bipagents/bridge.toml" state
  if [ -e "$config" ] || [ -L "$config" ]; then
    [ -r "$config" ] || return 0
    grep -Eq '^[[:space:]]*rust_agent[[:space:]]*=[[:space:]]*true' "$config" && return 0
  fi
  for state in "$(cat "$HOME/.local/state/bipagents/rust-switch.json" 2>/dev/null | tr -d '\n')" \
      "$(cat "$HOME/.local/share/bipagents/migrations.json" 2>/dev/null | tr -d '\n' |
         sed -n 's/.*"_rust_switch_fallback"[^{]*\({[^}]*}\).*/\1/p')"; do
    case "$(printf '%s' "$state" | sed -n 's/.*"state"[^"]*"\([a-z_]*\)".*/\1/p')" in
      ok|switching|rolling_back) return 0 ;;
    esac
  done
  return 1
}

# The sealed keys' format this install.sh needs a version to carry before a sealed place goes to it.
SEALED_KEYS_NEEDED=1
# This account's vault keys sealed (bridge-rs/src/sealed_keys.rs: keys.sealed.json, or a sealing under way), in the
# bridge's data folder as its config says (between double or single quotes, ~ for the home).
vault_sealed() {
  local data
  data=$(sed -n "s/^data_dir *= *[\"']\(.*\)[\"'] *\$/\1/p" "$HOME/.config/bipagents/bridge.toml" 2>/dev/null | head -1)
  case "$data" in "~"/*) data="$HOME/${data#\~/}" ;; esac
  data=${data:-$HOME/.local/share/hermes-bridge}
  [ -e "$data/keys.sealed.json" ] || [ -e "$data/.keys-migration/journal.json" ]
}

origin() { git -C "$DIR" config --get remote.origin.url 2>/dev/null | sed 's|\.git$||; s|$|.git|'; }
# A checkout of one of the public repositories (a developer's clone of the private one is never moved).
install_clone() { known "$(origin)"; }
has_branch() {   # <repository or remote> <branch>
  if [ -d "$DIR/.git" ]; then git -C "$DIR" ls-remote --exit-code --heads "$1" "$2"
  else git ls-remote --exit-code --heads "$1" "$2"; fi >/dev/null 2>&1
}

# The branch this checkout follows: the channel asked for (remembered), else the one remembered, else stable; main on
# a repository that has no such branch. A channel asked for that the origin lacks moves the install to the newest
# public repository that has it (the switch to the organisation's repository: `bipagents update --channel pre-test`).
pick_channel() {
  local wanted="${channel:-$(git -C "$DIR" config bipagents.channel || true)}" repo
  wanted="${wanted:-stable}"
  [ "$wanted" = main ] && { echo main; return; }
  has_branch origin "$wanted" && { echo "$wanted"; return; }
  if [ -n "$channel" ]; then
    for repo in $(echo "$KNOWN_REPOS" | tr ' ' '\n' | sed -n '1!G;h;$p'); do
      if [ "$repo" != "$(origin)" ] && has_branch "$repo" "$wanted"; then
        echo "BipAgents now comes from $repo ($wanted)." >&2
        git -C "$DIR" remote set-url origin "$repo"
        echo "$wanted"; return
      fi
    done
    echo "BipAgents: no $wanted channel on $(origin) yet: main as before." >&2
  fi
  echo main
}

# This checkout follows branch $1 of its origin: `git pull` brings it (a light clone fetches that one branch).
follow() {
  if ! git -C "$DIR" config --get-all remote.origin.fetch | grep -q 'refs/heads/\*'; then
    git -C "$DIR" config remote.origin.fetch "+refs/heads/$1:refs/remotes/origin/$1"
  fi
  git -C "$DIR" config branch.main.remote origin
  git -C "$DIR" config branch.main.merge "refs/heads/$1"
}

# The published history rewritten (it was once, when the guichet left this repository; and the switch to the
# organisation's, whose history starts at 0.1): the latest version of the branch followed is taken as it is, but only
# when nothing in this copy was changed by hand (a change is never overwritten).
resync() {
  git -C "$DIR" diff --quiet HEAD -- 2>/dev/null || return 1
  local branch
  branch="$(git -C "$DIR" config branch.main.merge || echo refs/heads/main)"
  git -C "$DIR" fetch --depth 1 --quiet origin "${branch#refs/heads/}" && can_go FETCH_HEAD "${branch#refs/heads/}" \
    && git -C "$DIR" checkout --quiet -B main FETCH_HEAD
}

# What this checkout last took from its origin (an install's own commits are never rolled back: below). A note only: an
# update never stops there, its new files already in place (`set -e`).
remember() { git -C "$DIR" config bipagents.pulled "$(git -C "$DIR" rev-parse HEAD)" || true; }

# A git killed in this folder (memory, the machine cut) leaves its lock, and every update after it would fail there. One
# over an hour old goes, when no git of this account runs (pgrep's 1; anything else: not known, it stays).
clear_locks() {
  local none=0
  pgrep -u "$(id -u)" -x 'git(-.*)?' >/dev/null 2>&1 || none=$?
  [ "$none" = 1 ] || return 0
  find "$DIR/.git" -name '*.lock' -type f -mmin +60 -print -exec rm -f {} + 2>/dev/null |
    sed 's/^/BipAgents: lock left by a git that was stopped, removed: /' >&2 || true
  half_written || true
}
# What a checkout killed on the way had already put in place: files that hold what the version last fetched holds for
# them (the last one maybe cut). git takes them for changes made by hand and would stop there for ever; they go back.
# Anything else in them is a change made by hand: never touched.
half_written() {
  local f
  git -C "$DIR" diff --name-only -z | while IFS= read -r -d '' f; do
    ! of_the_next "$f" || git -C "$DIR" checkout --quiet -- "$f"
  done
  git -C "$DIR" ls-files --others --exclude-standard -z | while IFS= read -r -d '' f; do
    ! of_the_next "$f" || rm -f "$DIR/$f"
  done
}
of_the_next() {
  ! git -C "$DIR" diff --quiet HEAD FETCH_HEAD -- "$1" 2>/dev/null || return 1   # it had nothing to write there
  [ -f "$DIR/$1" ] && git -C "$DIR" cat-file -e "FETCH_HEAD:$1" 2>/dev/null || return 1
  { git -C "$DIR" show "FETCH_HEAD:$1" | head -c "$(($(wc -c <"$DIR/$1")))" || true; } 2>/dev/null | cmp -s - "$DIR/$1"
}

if [ -n "$check_only" ]; then
  [ -d "$DIR/.git" ] || { echo "BipAgents isn't installed in $DIR" >&2; exit 1; }
  # the installer's --check fetches and compares, nothing moves
elif [ -d "$DIR/.git" ]; then
  clear_locks
  # The version before, for `install.sh update` (what changed); a pull that cannot go on is explained by it.
  export BIPAGENTS_BEFORE="$(git -C "$DIR" rev-parse HEAD)"
  if [ -n "${BIPAGENTS_TO:-}" ]; then
    if ! to_version; then
      [ "${1:-}" = "update" ] || exit 1
      export BIPAGENTS_PULL_FAILED=1
    else
      remember
    fi
  else
    moved=""
    if install_clone; then
      before_follow="$(origin) $(git -C "$DIR" config branch.main.merge || true)"
      followed="$(pick_channel)"
      follow "$followed"
      [ -n "$channel" ] && git -C "$DIR" config bipagents.channel "$channel"
      # another branch or repository than before: its latest taken as it is (stable may be behind pre-test)
      [ "$before_follow" = "$(origin) refs/heads/$followed" ] || moved=1
    fi
    if [ -n "$moved" ] && resync; then
      remember
    elif [ -z "${BIPAGENTS_REFUSED:-}" ] && ! pulled="$(git -C "$DIR" pull --ff-only --quiet 2>&1)" && ! resync &&
        [ -z "${BIPAGENTS_REFUSED:-}" ]; then
      [ -n "$pulled" ] && echo "$pulled" >&2
      [ "${1:-}" = "update" ] || exit 1
      export BIPAGENTS_PULL_FAILED=1
    elif [ -n "${BIPAGENTS_REFUSED:-}" ]; then
      # said above. A channel asked for by hand: the installer says it too, nothing else done. The branch followed
      # went back by itself: nothing failed here, the update of the version kept goes on, each night
      if [ -n "$channel" ]; then
        [ "${1:-}" = "update" ] || exit 1
        export BIPAGENTS_PULL_FAILED=1
      else
        unset BIPAGENTS_REFUSED
      fi
    else
      # The branch followed moved back (a promoted version gone wrong: publish-public.sh --stable-back): `pull`
      # leaves this checkout ahead of it. When HEAD is what it last took from its origin (no commit of its own) and
      # nothing was changed by hand, it goes back with it (review R7).
      if install_clone && [ "$BIPAGENTS_BEFORE" = "$(git -C "$DIR" rev-parse HEAD)" ] \
         && [ "$(git -C "$DIR" config bipagents.pulled || true)" = "$BIPAGENTS_BEFORE" ] \
         && git -C "$DIR" diff --quiet HEAD -- 2>/dev/null; then
        upstream="$(git -C "$DIR" rev-parse --verify -q "refs/remotes/origin/${followed:-main}" || true)"
        if [ -n "$upstream" ] && [ "$upstream" != "$BIPAGENTS_BEFORE" ] \
           && git -C "$DIR" merge-base --is-ancestor "$upstream" HEAD 2>/dev/null; then
          if can_go "$upstream" "${followed:-main} went back to ${upstream:0:12}, which"; then
            echo "BipAgents: ${followed:-main} went back to ${upstream:0:12}: this install goes back with it." >&2
            git -C "$DIR" checkout --quiet -B main "$upstream"
          fi
          unset BIPAGENTS_REFUSED   # said above: the update of this version goes on
        fi
      fi
      remember
    fi
  fi
else
  # A light copy (installer/bipinstall/checkout.py): the latest commit, the contents of the files checked out only,
  # without the apps' sources, the site, the voices' recordings and Pocket's voice states (the installer adds them
  # when this account runs Pocket's own models).
  echo "Downloading BipAgents into ${DIR}…"
  followed="${channel:-stable}"
  if [ "$followed" != main ] && ! has_branch "$REPO_URL" "$followed"; then followed=main; fi
  git clone --depth 1 --filter=blob:none --no-checkout --quiet -b "$followed" "$REPO_URL" "$DIR"
  git -C "$DIR" sparse-checkout set --no-cone '/*' '!/App/' '!/android/' '!/site/' '!/voices/**/*.wav' \
    '!/voices/**/*.safetensors'
  git -C "$DIR" checkout --quiet -B main "origin/$followed"
  [ "$followed" = main ] || git -C "$DIR" branch --quiet -D "$followed"
  follow "$followed"
  [ -n "$channel" ] && git -C "$DIR" config bipagents.channel "$channel"
  if [ -n "${BIPAGENTS_TO:-}" ]; then to_version || exit 1; fi
  remember
fi

cd "$DIR"
# The installer's own environment (installer/requirements.txt), the one its timers and the bridge run it with too.
VENV="$DIR/installer/.venv"
[ -x "$VENV/bin/python" ] || uv venv --quiet --python 3.12 "$VENV"
uv pip install --quiet --python "$VENV/bin/python" -r "$DIR/installer/requirements.txt"
# Questions are asked on the terminal even when this script comes through a pipe (curl … | bash).
run() { env PYTHONPATH="$DIR/installer" "$VENV/bin/python" -m bipinstall "$@"; }
# A new install (no subcommand): when the bridge of this version isn't out yet (GitHub Actions builds it after each
# change, or its build failed), the version before whose bridge is out (installer/bipinstall/rustbridge.py
# pick_released). An update keeps its current bridge instead (rustbridge.keep_in_step). A server of the offer
# (--cloud) installed just after a public push waits for its version's bridge first (up to 35 min): the server's
# shared Hermes was made from that same version.
case "${1:-}" in
  ""|-*)
    picked="$(git -C "$DIR" rev-parse HEAD)"
    bridge_wait=""
    for arg in "$@"; do case "$arg" in --cloud) bridge_wait="--wait" ;; esac; done
    run bridge released-version $bridge_wait || true
    if [ "$(git -C "$DIR" rev-parse HEAD)" != "$picked" ]; then
      uv pip install --quiet --python "$VENV/bin/python" -r "$DIR/installer/requirements.txt"
    fi
    ;;
esac
if [ ! -t 0 ] && (exec </dev/tty) 2>/dev/null; then
  exec env PYTHONPATH="$DIR/installer" "$VENV/bin/python" -m bipinstall "$@" </dev/tty
else
  exec env PYTHONPATH="$DIR/installer" "$VENV/bin/python" -m bipinstall "$@"
fi
}

_bipagents_install_main "$@"
