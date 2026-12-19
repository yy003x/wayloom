#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
case "${1:-}" in start|init|reconfigure|rollback) remember_start ;; esac
if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
shift
source "$root/scripts/colima.sh"
source "$root/scripts/corplink/image.sh"
unset CORPLINK_PASSWORD_ID
conf="$CORPLINK_DATA_DIR/config.json"
if [[ $1 == rollback && -f $conf ]]; then
    CORPLINK_PASSWORD_ID=$(password_id "$conf")
    export CORPLINK_PASSWORD_ID
fi

case "$1" in
    build)
        /bin/bash "$root/scripts/corplink/build.sh" runtime --load-runtime
        image=$(dc image inspect -f '{{.Id}}' local-proxy/corplink:local)
        record_image_selection manual "$image" ;;
    rollback)
        remember_start
        guard_start
        desired || fail '代理已停止或暂停，请先执行 make corplink start。'
        switch_image rollback "$(managed_id)" local-proxy/corplink corplink ;;
    stop)
        rm -f "$settings/enabled" "$control/misses"
        touch "$settings/stopped"
        check_legacy_proxy stop
        case $(profile_state) in Stopped|Absent) echo '已记录停止意图。'; exit 0 ;; esac
        stop_managed_if_running
        echo '飞连代理已停止。' ;;
    start|init|reconfigure)
        remember_start
        guard_start
        operation_phase '正在准备飞连配置和登录数据'
        check_legacy_proxy
        [[ ! -f $settings/colima-paused ]] || fail 'Colima 已主动停止，请先执行 make colima start。'
        dc info >/dev/null || fail 'Colima 未运行，请先执行 make colima start。'
        mkdir -p "$CORPLINK_DATA_DIR"
        if [[ ( ! -f $conf && $1 == init ) || $1 == reconfigure ]]; then
            printf '飞连企业识别码：' >&2
            IFS= read -r company || fail '请输入一行飞连企业识别码。'
            configure_company "$company" "$1" "${2:-tps}"
            CORPLINK_PASSWORD_ID=$(password_id "$conf") || fail '飞连配置或凭据编号无效，请修复 config.json。'
        elif [[ -f $conf ]]; then
            CORPLINK_PASSWORD_ID=$(password_id "$conf") || fail '飞连配置或凭据编号无效，请修复 config.json。'
            retry_password_cleanup
            company=$(jq -er '.company_name' "$conf")
            if [[ -n $CORPLINK_PASSWORD_ID ]]; then import_login_password "$CORPLINK_PASSWORD_ID" "$company"; fi
            company_files restore "$company"
        else
            echo '请执行 make corplink auth 完成首次配置。'
            exit 0
        fi
        export CORPLINK_PASSWORD_ID
        if [[ -n ${PROBE_URLS:-} ]]; then
            tmp_probe=$(mktemp "$settings/.probe.XXXXXX")
            printf '%s\n' "$PROBE_URLS" >"$tmp_probe"
            mv "$tmp_probe" "$settings/probe-urls"
        fi
        id=$(managed_id)
        if [[ -f $runtime_assets/image.id ]]; then
            start_bundle_image "$runtime_assets" "$id" local-proxy/corplink corplink
        else
            if ! dc image inspect local-proxy/corplink:local >/dev/null 2>&1 || ! supports_login local-proxy/corplink:local; then
                operation_phase '正在构建飞连镜像'
                /bin/bash "$root/scripts/corplink/build.sh" runtime --load-runtime
            fi
            switch_image up "$id" local-proxy/corplink corplink
        fi
        check_start
        touch "$settings/enabled"
        rm -f "$settings/stopped" "$control/misses"
        echo '代理已启动。SOCKS5 地址为 127.0.0.1:1080。' ;;
    *) fail '未知服务操作' ;;
esac
