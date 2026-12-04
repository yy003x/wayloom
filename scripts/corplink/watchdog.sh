#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
source "$root/scripts/colima.sh"

case "$1" in
    recover) locked "$0" tick ;;
    tick)
        if ! desired; then
            if [[ -f $control/stopped || -f $control/colima-paused ]]; then
                if [[ $(profile_state) == Running ]]; then stop_managed_if_running; fi
            fi
            exit 0
        fi
        if [[ $(profile_state) != Running ]]; then /bin/bash "$root/scripts/colima-start.sh"; fi
        dc info >/dev/null
        id=$(managed_id)
        if [[ -z $id || $(dc inspect -f '{{.State.Running}}' "$id") != true ]]; then
            /bin/bash "$root/scripts/corplink/service.sh" --locked start
            exit
        fi
        state=$(auth_state) || state=unavailable
        case "$state" in ready|pending|failed) rm -f "$control/misses"; exit ;; esac
        n=0
        if [[ -f $control/misses ]]; then read -r n <"$control/misses"; fi
        if (( n+1 >= 5 )); then
            rm -f "$control/misses"
            dc restart "$id" >/dev/null
        else
            printf '%s\n' "$((n+1))" >"$control/misses"
        fi ;;
    *) fail '未知守护操作' ;;
esac
