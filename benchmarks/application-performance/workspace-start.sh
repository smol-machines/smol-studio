#!/bin/bash
# Run on a dedicated Mac with Docker Desktop running and no containers.
set -euo pipefail
registry_app=${1:?Pass the absolute path to the registry-backed Studio app}
bundled_app=${2:?Pass the absolute path to the Studio app with the bundled image}
results=${3:?Pass a new absolute results directory}
desktop="$HOME/Applications/Docker.app"
docker="$desktop/Contents/Resources/bin/docker"
orb="$HOME/Applications/OrbStack.app/Contents/MacOS/bin/orbctl"
for app in "$registry_app" "$bundled_app"; do
    test -x "$app/Contents/MacOS/smol-studio"
done
"$docker" --context desktop-linux info >/dev/null
test -z "$("$docker" --context desktop-linux ps -aq)"
test "$("$orb" status)" = Stopped
mkdir "$results"
cd "$results"

start_desktop() {
    open -gj -a "$desktop"
    for i in {1..160}; do
        if "$docker" --context desktop-linux info >/dev/null 2>&1; then return; fi
        sleep .25
    done
    return 1
}
now_ms() { /usr/bin/perl -MTime::HiRes=time -e 'printf "%.0f",1000*time'; }
sample() {
    printf '%s\t%s\t%s\t%s\n' "$1" "$trial" "$2" "$(( $(now_ms) - begin ))" >> startup.tsv
}
studio_trial() (
    variant=$1
    app=$2
    export HOME="$results/$variant-$trial/h"
    export DOCKER_CONFIG="$results/$variant-$trial/d"
    export SMOLVM_DATA_DIR="$results/$variant-$trial/v"
    mkdir -p "$HOME" "$DOCKER_CONFIG"
    engine="$app/Contents/Resources/engine/smolvm"
    trap '"$engine" machine stop --name smol-studio-containers >/dev/null 2>&1 || true' EXIT
    for stage in fresh restart; do
        begin=$(now_ms)
        "$app/Contents/MacOS/smol-studio" --prepare-containers
        "$app/Contents/Resources/docker/bin/docker" --context smol info --format '{{.ServerVersion}} {{.NCPU}} {{.MemTotal}}'
        sample "$variant" "$stage"
        "$engine" machine stop --name smol-studio-containers
    done
)
trap 'start_desktop >/dev/null' EXIT
printf 'runtime\ttrial\tstage\telapsed_ms\n' >startup.tsv
for trial in 1 2 3; do
    "$docker" desktop stop --timeout 90
    begin=$(now_ms)
    start_desktop
    sample 'Docker Desktop' 'existing VM'
    "$docker" desktop stop --timeout 90
    if [[ $trial == 2 ]]; then
        studio_trial bundled "$bundled_app"
        studio_trial registry "$registry_app"
    else
        studio_trial registry "$registry_app"
        studio_trial bundled "$bundled_app"
    fi
    start_desktop
done
