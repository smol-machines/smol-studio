#!/bin/bash
# Time one previously provisioned but stopped desktop, then a clean build and a one-file rebuild.
set -euo pipefail
ctx=${1:?Usage: trial.sh CONTEXT INPUT_DIRECTORY NEW_RESULT_DIRECTORY APP_BUNDLE}
inputs=$(cd "${2:?}" && pwd)
result=${3:?}
app=${4:?}
mode=${5:-}
[[ $# -le 5 && ( -z $mode || $mode == --running ) ]] || { echo "Optional fifth argument: --running" >&2; exit 2; }
trace=${TRACE_REPLACEMENT:-0}
[[ $trace == 0 || $trace == 1 ]] || { echo "TRACE_REPLACEMENT must be 0 or 1" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
unset DOCKER_HOST DOCKER_CONTEXT BUILDX_BUILDER BUILDKIT_HOST DOCKER_DEFAULT_PLATFORM
case "$ctx" in smol|desktop-linux|orbstack) ;; *) exit 2;; esac
[[ -d "$app/Contents" && $(docker context inspect "$ctx" --format '{{.Endpoints.docker.Host}}') == unix:///* ]]
d=(docker --context "$ctx")
app_running() {
    ps -axo command= | awk -v prefix="$app/Contents/MacOS/" '
        BEGIN {sub("^/private/tmp/", "/tmp/", prefix)}
        {sub("^/private/tmp/", "/tmp/")}
        index($0,prefix)==1 && !index($0," --watch-container-mounts ") && !index($0," --prepare-containers") {seen=1}
        END {exit !seen}'
}
if [[ $mode == --running ]]; then
    "${d[@]}" info >/dev/null
elif app_running || "${d[@]}" info >/dev/null 2>&1; then
    echo "Quit the $ctx desktop and stop its engine before timing launch." >&2; exit 1
fi
mkdir "$result"
result=$(cd "$result" && pwd)
work=$(mktemp -d)
name="studio-loop-$(uuidgen | tr '[:upper:]' '[:lower:]')"
builder=$name
tag="$name:dev"
built=0
cleanup() {
    rc=$?
    trap - EXIT
    if "${d[@]}" container inspect "$name" >/dev/null 2>&1; then
        "${d[@]}" rm -f "$name" >/dev/null || rc=1
    fi
    if (( built )); then
        if "${d[@]}" image inspect "$tag" >/dev/null 2>&1; then "${d[@]}" image rm "$tag" >/dev/null || rc=1; fi
        "${d[@]}" buildx rm "$builder" >/dev/null || rc=1
    fi
    if [[ $rc == 0 && -f $work/times.tsv ]]; then
        cp "$work/times.tsv" "$result/times.tsv" && cat "$result/times.tsv" || rc=1
    fi
    rm -r "$work"
    exit "$rc"
}
trap cleanup EXIT
now() { /usr/bin/perl -MTime::HiRes=clock_gettime,CLOCK_MONOTONIC -e 'printf "%.0f", clock_gettime(CLOCK_MONOTONIC)*1000'; }
pmset -g batt | head -1 >"$result/power-before"
launch=NA
if [[ -z $mode ]]; then
    launch_env=(--env "DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}")
    if [[ $ctx == smol && -n ${SMOLVM_DATA_DIR:-} ]]; then launch_env+=(--env "SMOLVM_DATA_DIR=$SMOLVM_DATA_DIR"); fi
    t0=$(now)
    /usr/bin/open -gj -a "$app" "${launch_env[@]}"
    if [[ $ctx == smol ]]; then
        # Studio opens Home first; request its existing container workspace without a manual click.
        "$app/Contents/MacOS/smol-studio" --prepare-containers >"$result/prepare.log" 2>&1 &
        prepare_pid=$!
    fi
    until "${d[@]}" info --format '{{.ID}}' >"$work/id" 2>/dev/null && [[ -s $work/id ]]; do
        (( $(now) - t0 < 180000 )) || { echo "Engine did not become ready" >&2; exit 1; }
        sleep 0.1
    done
    launch=$(( $(now) - t0 ))
    if [[ $ctx == smol ]]; then wait "$prepare_pid"; fi
    app_running || { echo "The selected desktop bundle did not launch" >&2; exit 1; }
fi
[[ -z $("${d[@]}" ps -q) ]] || { echo "Expected an empty running engine" >&2; exit 1; }
"${d[@]}" info --format '{{.ServerVersion}} {{.NCPU}} {{.MemTotal}}' >"$result/engine.txt"
cd "$work"
mkdir -p app/nginx warm
tar -xzf "$inputs/nginx.tar.gz" -C app/nginx --strip-components=1
cp "$here/Dockerfile" "$here/nginx.conf" app/
"${d[@]}" buildx create --name "$builder" --driver docker-container --driver-opt "image=$(cat "$here/buildkit-image")" --bootstrap >"$result/builder.log" 2>&1
built=1
common=(buildx build --builder "$builder" --platform linux/arm64 --network none --progress plain --provenance=false --build-context "toolchain=oci-layout://$inputs/toolchain@$(cat "$inputs/toolchain.digest")")
printf 'FROM toolchain\nRUN cc --version && ccache --version\n' >warm/Dockerfile
"${d[@]}" "${common[@]}" warm >"$result/warm.log" 2>&1
build() { "${d[@]}" "${common[@]}" --load -t "$tag" app >"$1" 2>&1; }
t0=$(now)
build "$result/clean.log"
clean=$(( $(now) - t0 ))
serve() {
    "${d[@]}" run --pull never -d --name "$name" -p "127.0.0.1:${1}:8080" "$tag" >"$work/cid"
}
verify() {
    local deadline=$(( SECONDS + 25 ))
    until curl -fsS --max-time 1 --noproxy '*' -D "$work/headers" "http://127.0.0.1:$port/" -o "$work/body" 2>/dev/null &&
        grep -Fq 'Welcome to nginx!' "$work/body" && tr -d '\r' <"$work/headers" | grep -Fxiq "Server: $1"; do
        (( SECONDS < deadline )) || { "${d[@]}" logs "$name" >&2; cat "$work/headers" >&2; return 1; }
        sleep 0.05
    done
}
serve ''
port=$("${d[@]}" port "$name" 8080/tcp | awk -F: '$1=="127.0.0.1"{print $NF}')
[[ $port =~ ^[0-9]+$ ]]
verify nginx
file=app/nginx/src/http/ngx_http_header_filter_module.c
grep -Fq '"Server: nginx" CRLF' "$file"
t0=$(now)
sed -i.bak 's/"Server: nginx" CRLF/"Server: nginx-bench" CRLF/' "$file"
rm "$file.bak"
build "$result/rebuild.log"
if (( trace )); then built_at=$(now); fi
"${d[@]}" rm -f "$name" >/dev/null
if (( trace )); then removed_at=$(now); fi
serve "$port"
if (( trace )); then started_at=$(now); fi
verify nginx-bench
ready_at=$(now)
rebuild=$(( ready_at - t0 ))
# Require a cold compiler cache on the first build and exactly one recompiled file on the second.
for phase in clean rebuild; do
    awk -v phase="$phase" '
        $3=="Hits:" && $5=="/" { hits=$4; total=$6 }
        END { exit !(total>1 && hits==(phase=="clean" ? 0 : total-1)) }
    ' "$result/$phase.log" || { echo "Unexpected $phase compiler cache counts" >&2; exit 1; }
done
pmset -g batt | head -1 >"$result/power-after"
cmp "$result/power-before" "$result/power-after"
printf 'context\tlaunch_ms\tclean_build_ms\tedit_to_response_ms\n%s\t%s\t%d\t%d\n' "$ctx" "$launch" "$clean" "$rebuild" >"$work/times.tsv"
if (( trace )); then
    printf 'edit_build_load_ms\tremove_ms\trun_ms\thost_http_ms\n%d\t%d\t%d\t%d\n' \
        "$((built_at-t0))" "$((removed_at-built_at))" "$((started_at-removed_at))" "$((ready_at-started_at))" >"$result/phases.tsv"
    bash "$here/replacement/probe.sh" "$ctx" "$tag" "$result/replacement"
fi
