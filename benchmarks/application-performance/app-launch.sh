#!/bin/bash
# Time desktop launch to the first successful Docker API response on a dedicated Mac.
set -euo pipefail
app=${1:?Pass the installed Studio app path}
results=${2:?Pass a new absolute directory for isolated profiles and results}
dd="$HOME/Applications/Docker.app"
docker="$dd/Contents/Resources/bin/docker"
orb="$HOME/Applications/OrbStack.app/Contents/MacOS/bin/orbctl"
"$docker" --context desktop-linux info >/dev/null
test -z "$("$docker" --context desktop-linux ps -aq)"
test "$("$orb" status)" = Stopped
mkdir "$results"
cd "$results"
now_ms() { perl -MTime::HiRes=time -e 'printf "%.0f",1000*time'; }
ready() {
    local client=$1 context=$2
    for i in {1..300}; do
        if "$client" --context "$context" info >/dev/null 2>&1; then return; fi
        sleep .1
    done
    return 1
}
start_dd() {
    open -gj -a "$dd"
    ready "$docker" desktop-linux
}
studio_trial() (
    export HOME="$results/$trial/home" SMOLVM_DATA_DIR="$results/$trial/data" DOCKER_CONFIG="$results/$trial/docker"
    mkdir -p "$HOME" "$DOCKER_CONFIG"
    local_cli="$app/Contents/Resources/docker/bin/docker"
    engine="$app/Contents/Resources/engine/smolvm"
    pid=
    cleanup() {
        if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; fi
        "$engine" machine stop --name smol-studio-containers >/dev/null 2>&1 || true
    }
    trap cleanup EXIT
    for stage in fresh restart; do
        begin=$(now_ms)
        "$app/Contents/MacOS/smol-studio" >"$results/$trial/$stage.log" 2>&1 &
        pid=$!
        ready "$local_cli" smol
        end=$(now_ms)
        kill -0 "$pid"
        printf '%s\tStudio\t%s\t%s\n' "$trial" "$stage" "$(( end - begin ))" >>"$results/samples.tsv"
        kill "$pid"; wait "$pid" || true; pid=
        "$engine" machine stop --name smol-studio-containers
    done
)
trap 'start_dd >/dev/null' EXIT
printf 'trial\tdesktop\tworkspace\telapsed_ms\n' > samples.tsv
for trial in 1 2 3; do
    "$docker" desktop stop --timeout 90
    begin=$(now_ms)
    start_dd
    printf '%s\tDocker Desktop\trestart\t%s\n' "$trial" "$(( $(now_ms) - begin ))" >> samples.tsv
    "$docker" desktop stop --timeout 90
    studio_trial
    start_dd
done
