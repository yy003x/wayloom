#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
source "$root/scripts/corplink/storage.sh"
name=local-proxy-corplink
auth_url=http://127.0.0.1:18080
umask 077

fail() { echo "$*" >&2; exit 1; }
docker_context=colima
dc() { docker --context "$docker_context" "$@"; }
compose_file() {
    local file=$1
    shift
    if [[ -x $root/bin/docker-compose ]]; then
        DOCKER_CONTEXT="$docker_context" "$root/bin/docker-compose" -f "$file" "$@"
    elif dc compose version >/dev/null 2>&1; then
        dc compose -f "$file" "$@"
    else
        DOCKER_CONTEXT="$docker_context" docker-compose -f "$file" "$@"
    fi
}
compose() {
    if [[ -f $settings/probe-urls ]]; then
        CORPLINK_PROBES=$(cat "$settings/probe-urls")
        export CORPLINK_PROBES
    fi
    compose_file "$root/compose.yaml" "$@"
}
locked() {
    mkdir -p "$control" "$settings"
    /usr/bin/lockf -k "$settings/service.lock" /bin/bash "$@"
}
auth_state() { curl --disable --noproxy '*' -fsS --connect-timeout 1 --max-time 2 "$auth_url/auth-status" 2>/dev/null; }
desired() { [[ -f $settings/enabled && ! -f $settings/colima-paused ]]; }
managed_id() {
    dc ps -aq --filter "name=^/${name}$" --filter label=com.docker.compose.project=local-proxy --filter label=com.docker.compose.service=corplink
}
stop_managed_if_running() {
    local id
    id=$(managed_id)
    if [[ -n $id && $(dc inspect -f '{{.State.Running}}' "$id") == true ]]; then dc stop "$id" >/dev/null; fi
}
legacy_id() {
    local id
    id=$(dc ps -aq --filter 'name=^/local-proxy$') || return
    if [[ -n $id ]]; then
        local previous_dir=$CORPLINK_DATA_DIR
        if [[ $legacy_data -ef $CORPLINK_DATA_DIR ]]; then
            previous_dir=$legacy_data
        fi
        dc inspect "$id" | jq -r --arg dir "$CORPLINK_DATA_DIR" --arg previous "$previous_dir" '.[0] |
            select(.Config.Image == "goooyi/corplink-rs:0.5.5-patched" and
            any(.Mounts[]; (.Source == $dir or .Source == $previous) and .Destination == "/data") and
            .HostConfig.PortBindings["1080/tcp"] == [{HostIp:"127.0.0.1",HostPort:"1080"}]) | .Id'
    fi
}
disable_legacy_restart() {
    local id=$1 record="$settings/legacy-restart-$1.json" tmp
    if [[ ! -f $record ]]; then
        tmp=$(mktemp "$settings/.restart.XXXXXX")
        dc inspect -f '{{json .HostConfig.RestartPolicy}}' "$id" >"$tmp"
        mv "$tmp" "$record"
    fi
    dc update --restart=no "$id" >/dev/null
}
