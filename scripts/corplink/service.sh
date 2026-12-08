#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
shift
source "$root/scripts/colima.sh"
source "$root/scripts/corplink/image.sh"

case "$1" in
    build)
        /bin/bash "$root/scripts/corplink/build.sh"
        image=$(dc image inspect -f '{{.Id}}' local-proxy/corplink:local)
        record_image_selection manual "$image" ;;
    rollback)
        desired || fail '代理已停止或暂停，请先执行 make corplink start。'
        switch_image rollback "$(managed_id)" local-proxy/corplink corplink ;;
    stop)
        rm -f "$settings/enabled" "$control/misses"
        touch "$settings/stopped"
        case $(profile_state) in Stopped|Absent) echo '已记录停止意图。'; exit 0 ;; esac
        stop_managed_if_running
        old=$(legacy_id)
        if [[ -n $old ]]; then
            disable_legacy_restart "$old"
            dc stop "$old" >/dev/null
        fi
        echo '飞连代理已停止。' ;;
    start|init)
        [[ ! -f $settings/colima-paused ]] || fail 'Colima 已主动停止，请先执行 make colima start。'
        dc info >/dev/null || fail 'Colima 未运行，请先执行 make colima start。'
        old=$(legacy_id)
        if [[ -n $old && $(dc inspect -f '{{.State.Running}}' "$old") == true ]]; then
            fail '旧代理仍在运行，请先执行 make corplink stop，再执行 make corplink start。'
        fi
        mkdir -p "$CORPLINK_DATA_DIR"
        if [[ -n ${PROBE_URLS:-} ]]; then
            tmp_probe=$(mktemp "$settings/.probe.XXXXXX")
            printf '%s\n' "$PROBE_URLS" >"$tmp_probe"
            mv "$tmp_probe" "$settings/probe-urls"
        fi
        conf="$CORPLINK_DATA_DIR/config.json"
        if [[ ! -f $conf && $1 == init ]]; then
            printf '飞连企业识别码：' >&2
            IFS= read -r company && [[ -n $company ]] || fail '企业识别码不能为空。'
            tmp=$(mktemp "$CORPLINK_DATA_DIR/.config.XXXXXX")
            trap 'rm -f "$tmp"' EXIT
            jq --arg company "$company" '.company_name=$company' "$root/config/corplink.example.json" >"$tmp"
            mv "$tmp" "$conf"
        fi
        if [[ ! -f $conf ]]; then echo '请执行 make corplink auth 完成首次配置。'; exit 0; fi
        if [[ -n $old && ! -d $settings/before-migration ]]; then
            # 在新客户端首次写入前保存旧格式的配置和 cookie，保留原容器用于回退。
            tmpdir=$(mktemp -d "$settings/.backup.XXXXXX")
            cp -p "$conf" "$tmpdir/"
            for f in "$CORPLINK_DATA_DIR"/*cookies.json; do
                if [[ -f $f ]]; then cp -p "$f" "$tmpdir/"; fi
            done
            mv "$tmpdir" "$settings/before-migration"
        fi
        if [[ -n $old ]]; then disable_legacy_restart "$old"; fi
        id=$(managed_id)
        if [[ -f $root/image.id ]]; then
            start_bundle_image "$root" "$id" local-proxy/corplink corplink
        else
            if ! dc image inspect local-proxy/corplink:local >/dev/null 2>&1; then
                /bin/bash "$root/scripts/corplink/build.sh"
            fi
            switch_image up "$id" local-proxy/corplink corplink
        fi
        touch "$settings/enabled"
        rm -f "$settings/stopped" "$control/misses"
        echo '代理已启动。SOCKS5 地址为 127.0.0.1:1080。' ;;
    *) fail '未知服务操作' ;;
esac
