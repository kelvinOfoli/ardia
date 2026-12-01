#!/usr/bin/env bash
# The nightly's quick perf gate on the bench Mac: CI's dry-run candidate against the previous published nightly.
#
#   .claude/skills/release/scripts/nightly-gate.sh <version> <dry-run id> [--host mini] [--previous <version>]
#   .claude/skills/release/scripts/nightly-gate.sh <version> --dmg <Ardia-<version>.dmg> [--host mini]
#
# Downloads the dry run's release artifact (gh), copies its DMG and this checkout's perf tooling to <host>
# (~/ardia-scratch/nightly-gate/<version>), runs apps/browser/scripts/perf/quick-gate.sh there detached under the
# perflab lock, waits for it (NIGHTLY_GATE_DEADLINE seconds, default 2400), prints the verdict table and exits with the
# gate's status: 0 pass, 1 a row fails (don't publish; report the rows), 2 invalid (rerun), 75 the lock stayed busy,
# 76 the deadline passed (the gate keeps running there; rerun this to read it). Copies the verdict to
# dist/<version>-gate/verdict.md.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(git -C "$here" rev-parse --show-toplevel)"
usage() { sed -n '2,/^set /p' "$0" | sed '$d; s/^# \{0,1\}//'; exit "${1:-64}"; }
version="" run="" dmg="" host=mini previous=""
while [ $# -gt 0 ]; do
  case "$1" in
    -h | --help) usage 0 ;;
    --host) host="${2:?}"; shift 2 ;;
    --dmg) dmg="${2:?}"; shift 2 ;;
    --previous) previous="${2:?}"; shift 2 ;;
    -*) usage ;;
    *) if [ -z "$version" ]; then version="$1"; elif [ -z "$run" ]; then run="$1"; else usage; fi; shift ;;
  esac
done
[ -n "$version" ] && { [ -n "$run" ] || [ -n "$dmg" ]; } || usage
local_dir="$root/dist/$version-gate"
mkdir -p "$local_dir"
if [ -z "$dmg" ]; then
  gh run download "$run" -R ardia-browser/ardia -n release -D "$local_dir/artifact" || { echo "nightly-gate: couldn't download run $run's release artifact" >&2; exit 10; }
  shopt -s nullglob
  dmgs=("$local_dir"/artifact/Ardia-*.dmg)
  shopt -u nullglob
  dmg="${dmgs[0]:-}"
fi
[ -s "$dmg" ] || { echo "nightly-gate: no DMG to gate" >&2; exit 10; }
remote="ardia-scratch/nightly-gate/$version"
[ -z "$(ssh "$host" "cat ~/$remote/status 2>/dev/null")" ] || { ssh "$host" "cat ~/$remote/gate.log" | grep -v '^\[bench' | tee "$local_dir/verdict.md"; exit "$(ssh "$host" "cat ~/$remote/status")"; }
ssh "$host" "mkdir -p ~/$remote/repo && cd ~/$remote/repo && { [ -d .git ] || git init -q; } && touch ~/ardia-scratch/nightly-gate/.metadata_never_index" || exit 10
(cd "$root" && rsync -a --no-times --checksum -R apps/browser/scripts/perf scripts/lib scripts/agent package.json "$host:$remote/repo/") || exit 10
rsync -a "$dmg" "$host:$remote/candidate.dmg" || exit 10
state="$(ssh "$host" "if [ -f ~/$remote/status ]; then echo done; elif pgrep -f '$remote/repo/apps/browser/scripts/perf/quick-gate.sh' >/dev/null; then echo running; fi")"
[ -n "$state" ] && echo "nightly-gate: a gate for $version is already $state on $host; reading it"
[ -n "$state" ] || ssh "$host" "cd ~/$remote && nohup zsh -lc '~/$remote/repo/apps/browser/scripts/perf/quick-gate.sh ~/$remote/candidate.dmg --out ~/$remote/gate ${previous:+--previous $previous}; echo \$? > ~/$remote/status' > ~/$remote/gate.log 2>&1 < /dev/null &" || exit 10
echo "nightly-gate: running on $host (~/$remote/gate.log)"
deadline=$(( $(date +%s) + ${NIGHTLY_GATE_DEADLINE:-2400} ))
status=""
while [ "$(date +%s)" -lt "$deadline" ]; do
  status="$(ssh "$host" "cat ~/$remote/status 2>/dev/null" || true)"
  [ -n "$status" ] && break
  sleep 30
done
ssh "$host" "cat ~/$remote/gate.log" | grep -v '^\[bench' | tee "$local_dir/verdict.md"
[ -n "$status" ] || { echo "nightly-gate: still running after the deadline; rerun this to read it" >&2; exit 76; }
exit "$status"
