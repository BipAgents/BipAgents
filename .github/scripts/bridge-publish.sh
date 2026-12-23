#!/usr/bin/env bash
# The release `bridge-<key>`, one side at a time: Linux as soon as it is built, the Mac's build added when it is there
# (.github/workflows/bridge-release.yml calls it; scripts/test_bridge_publish.py tests it with a stand-in gh).
#   bridge-publish.sh sides <key>               which sides are out: `linux=` and `macos=` true|false, for GITHUB_OUTPUT
#   bridge-publish.sh sign <linux|macos> <key>     in the folder of that side's archives: its sums, and their signature
#   bridge-publish.sh publish <linux|macos> <key>  in the same folder: the files put on the release
# A side's own files: its archives, its list of sums and that list's signature. A file of a side that is out is never
# replaced: someone reading at that moment would get sums and a signature that don't match. One left by a publication
# that broke before its list was there never served anyone: the next build takes its place.
set -euo pipefail
repo=${GITHUB_REPOSITORY:?}
pause=${BRIDGE_PUBLISH_PAUSE:-5}
errors=$(mktemp)
trap 'rm -f "$errors"' EXIT

fail() { echo "::error::$*" >&2; exit 1; }   # (what `sides` prints on stdout is GITHUB_OUTPUT's)

sums_of() { if [ "$1" = macos ]; then echo SHA256SUMS-macos; else echo SHA256SUMS; fi; }
archives_of() {
  case "$1" in
    linux) echo "bipbridge-linux-x86_64.tar.gz bipbridge-linux-aarch64.tar.gz" ;;
    macos) echo "bipbridge-macos-universal.tar.gz" ;;
    *) echo "linux or macos, not « $1 »" >&2; return 2 ;;
  esac
}
# In the order they are added: the sums last. Installs ask for them first, so until they are there the side isn't out.
files_of() { echo "$(archives_of "$1") $(sums_of "$1").minisig $(sums_of "$1")"; }

# there: 1 when the release exists; assets: its files, « name state digest id » a line. GitHub not answering is a
# failure, never « no release ».
read_release() {
  local try
  there=1
  for try in 1 2 3; do
    assets=$(gh api "repos/$repo/releases/tags/bridge-$key" \
      --jq '.assets[] | "\(.name) \(.state) \(.digest) \(.id)"' 2>"$errors") && return
    if grep -q 'HTTP 404' "$errors"; then there="" assets=""; return; fi
    [ "$try" = 3 ] || sleep "$pause"
  done
  cat "$errors" >&2
  fail "bridge-$key could not be read on GitHub"
}
field() { awk -v name="$1" -v n="$2" '$1 == name { print $n }' <<<"$assets"; }
uploaded() { [ "$(field "$1" 2)" = uploaded ]; }   # an upload that broke leaves an empty file, « starter »

out() {
  local file listed missing=""
  for file in $(files_of "$1"); do uploaded "$file" || missing=1; done
  [ -n "$missing" ] || return 0
  # up to 1.3.1 the three archives were published together, in one SHA256SUMS
  [ "$1" = macos ] && uploaded "$(archives_of macos)" && uploaded SHA256SUMS && uploaded SHA256SUMS.minisig || return 1
  listed=$(gh release download "bridge-$key" -R "$repo" -p SHA256SUMS -O -) || fail "bridge-$key: SHA256SUMS could not be read"
  case "$listed" in *"$(archives_of macos)"*) return 0 ;; *) return 1 ;; esac
}

sides() {
  local side file left
  if [ -z "$key" ]; then   # a commit without bridge-rs/: nothing to build
    printf 'linux=true\nmacos=true\n'; return
  fi
  read_release
  for side in linux macos; do
    if out "$side"; then echo "$side=true"; continue; fi
    left=""
    for file in $(files_of "$side"); do if uploaded "$file"; then left+=" $file"; fi; done
    # its list there but not all it names: made by hand, not by a publication (the list goes last)
    ! uploaded "$(sums_of "$side")" || fail "bridge-$key holds part of its $side side ($left ): files were taken off it." \
      "Delete these files from the release, then run this again."
    echo "$side=false"
  done
}

sign() {
  local archive sums
  sums=$(sums_of "$side")
  # each one carries the Linux relay, the agents' only way out (« embedded_egress », its own words in the program)
  for archive in $(archives_of "$side"); do
    [ -f "$archive" ] || fail "$archive isn't here"
    tar -xzOf "$archive" bipbridge | grep -ac "agents' proxy on :" >/dev/null || fail "$archive holds no relay"
  done
  # shellcheck disable=SC2046 # names without spaces
  sha256sum $(archives_of "$side") > "$sums"
  # Unsigned, nothing is published: installs refuse sums without their .minisig, and a published side isn't built
  # again; while it is missing, new installs take the version before and updates keep their own.
  [ -n "${MINISIGN_SECRET_KEY:-}" ] ||
    fail "No MINISIGN_SECRET_KEY secret: not published (installs refuse an unsigned release). Set it, then re-run this job."
  (umask 077; printf '%s\n' "$MINISIGN_SECRET_KEY" > "$RUNNER_TEMP/release.key")
  printf '%s\n' "${MINISIGN_PASSWORD:-}" | minisign -S -s "$RUNNER_TEMP/release.key" -m "$sums" \
    -t "BipAgents bridge-$key $side built from ${GITHUB_SHA::12}" || { rm -f "$RUNNER_TEMP/release.key"; fail "$sums not signed"; }
  rm -f "$RUNNER_TEMP/release.key"
  test -s "$sums.minisig"
}

# One file on the release: added, or found there already as it is here (this job run again).
add() {
  local ours theirs try
  ours="sha256:$(sha256sum "$1" | cut -d' ' -f1)"
  for try in 1 2 3 4 5; do
    if uploaded "$1"; then
      theirs=$(field "$1" 3)
      [ "$theirs" != null ] || theirs="sha256:$(gh release download "bridge-$key" -R "$repo" -p "$1" -O - | sha256sum | cut -d' ' -f1)"
      if [ "$theirs" = "$ours" ]; then echo "$1: on the release"; return; fi
      ! uploaded "$(sums_of "$side")" || fail "bridge-$key already holds another build's $1: a published file is never replaced"
    fi
    [ "$try" -lt 5 ] || break
    if [ -n "$(field "$1" 4)" ]; then gh api -X DELETE "repos/$repo/releases/assets/$(field "$1" 4)"; fi
    gh release upload "bridge-$key" "$1" -R "$repo" || sleep "$pause"
    read_release
  done
  fail "$1 could not be added to bridge-$key: re-run this job"
}

publish() {
  local file
  for file in $(files_of "$side"); do [ -s "$file" ] || fail "$file isn't here: sign first"; done
  read_release
  if out "$side"; then echo "bridge-$key: $side is out already, nothing changed"; return; fi
  if [ -z "$there" ]; then
    # the Mac's side never makes the release: « bridge-<key> exists » keeps meaning that Linux is out
    [ "$side" = linux ] || fail "bridge-$key isn't out yet: the Mac's build is added to it, after Linux"
    # shellcheck disable=SC2046 # names without spaces
    gh release create "bridge-$key" $(files_of linux) -R "$repo" --target "$GITHUB_SHA" --prerelease \
      --title "Bridge $key" \
      --notes "The bridge in Rust, built from ${GITHUB_SHA::12} (${GITHUB_REF_NAME}): Linux first, the Mac's build added once it is ready. Installs of this version fetch it by themselves (\`bipagents update\`, \`bipagents bridge rust\` again)." \
      && return
    read_release   # another run of the same sources may have published it meanwhile
    out linux || fail "bridge-$key not published"
    return
  fi
  for file in $(files_of "$side"); do add "$file"; done
}

case "${1:-}" in
  sides) key=${2-}; sides ;;
  sign|publish) side=${2:?linux or macos}; key=${3:?the key}; archives_of "$side" >/dev/null; "$1" ;;
  *) sed -n 2,8p "$0" >&2; exit 2 ;;
esac
