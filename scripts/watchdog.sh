#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/corplink/common.sh"
if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
shift

label=local-proxy.corplink
domain="gui/$(id -u)"
plist="$HOME/Library/LaunchAgents/$label.plist"
case ${1:-} in
    enable)
        mkdir -p "$(dirname "$plist")"
        tmp=$(mktemp "${plist}.XXXXXX")
        trap 'rm -f "$tmp"' EXIT
        cp "$root/launchd/$label.plist" "$tmp"
        args=$(jq -cn --arg script "$root/scripts/corplink/watchdog.sh" '["/bin/bash", $script, "recover"]')
        plutil -replace ProgramArguments -json "$args" "$tmp"
        plutil -replace EnvironmentVariables.PATH -string "$(brew --prefix)/bin:/usr/bin:/bin:/usr/sbin:/sbin" "$tmp"
        for key in HOME XDG_CONFIG_HOME XDG_STATE_HOME CORPLINK_DATA_DIR CORPLINK_STATE_DIR; do
            if [[ $key == CORPLINK_DATA_DIR && $CORPLINK_DATA_DIR == "$HOME/.wayloom/corplink/data" ]]; then continue; fi
            if [[ -n ${!key:-} ]]; then plutil -insert "EnvironmentVariables.$key" -string "${!key}" "$tmp"; fi
        done
        if launchctl print "$domain/$label" >/dev/null 2>&1; then
            if cmp -s "$tmp" "$plist"; then echo '登录守护已启用。'; exit 0; fi
            launchctl bootout "$domain/$label"
        fi
        mv "$tmp" "$plist"
        launchctl bootstrap "$domain" "$plist"
        echo '登录守护已启用。' ;;
    disable)
        if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
        rm -f "$plist"
        echo '登录守护已停用。' ;;
    *) fail '用法：make watchdog enable 或 make watchdog disable' ;;
esac
