supports_login() {
    [[ -z ${CORPLINK_PASSWORD_ID:-} ]] ||
        [[ $(dc image inspect -f '{{index .Config.Labels "io.wayloom.corplink.password-file"}}' "$1") == 1 ]]
}

start_client_image() {
    local service=$1 query_state=$2 state deadline
    operation_phase '正在启动飞连容器'
    check_start || return
    compose up -d --no-build "$service" || return
    operation_phase '等待飞连授权服务就绪'
    deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
        check_start || return
        state=$("$query_state" "$service") || state=unavailable
        case "$state" in
            ready) return 0 ;;
            pending) if [[ -z ${CORPLINK_PASSWORD_ID:-} ]]; then return 0; fi ;;
            failed)
                if [[ -n ${CORPLINK_PASSWORD_ID:-} ]]; then
                    echo '账号密码登录失败。请核对凭据，若企业要求额外验证，请改用飞书授权。' >&2
                    return 42
                fi
                break ;;
        esac
        sleep 1
    done
    echo "飞连客户端未就绪（授权状态：${state}）。" >&2
    return 1
}

record_image_selection() {
    local tmp selection="$settings/image-selection"
    # 登录目录可被重建，迁移后的镜像选择应写到兼容链接指向的持久目录。
    if [[ -L $selection && $(readlink "$selection") == "$HOME/.wayloom/docker/image-selection" ]]; then
        selection="$HOME/.wayloom/docker/image-selection"
    fi
    tmp=$(mktemp "${selection%/*}/.image-selection.XXXXXX") || return
    printf '%s %s\n' "$1" "$2" >"$tmp" && mv "$tmp" "$selection"
}

start_bundle_image() {
    local bundle=$1 id=$2 repo=$3 service=$4 query_state=${5:-auth_state}
    local expected current actual selection=
    expected=$(cat "$bundle/image.id") || return
    [[ $expected =~ ^sha256:[[:xdigit:]]{64}$ ]] || { echo '随包镜像 ID 无效。' >&2; return 1; }
    current=$(dc image ls --no-trunc -q "$repo:local") || return
    if [[ -f $settings/image-selection ]]; then
        selection=$(cat "$settings/image-selection") || return
    fi
    if [[ -n $current && ( $selection == "manual $current" ||
          ( $selection == 'bundle '* && $selection != "bundle $current" && $current != "$expected" ) ) ]] && supports_login "$current"; then
        switch_image up "$id" "$repo" "$service" "$query_state" || return
        record_image_selection manual "$current"
        return
    fi
    if [[ $current != "$expected" ]]; then
        operation_phase '正在导入随包飞连镜像'
        if [[ -n ${WAYLOOM_OPERATION_DIR:-} ]]; then
            /usr/bin/perl "$root/scripts/corplink/image-input.pl" "$bundle/image.tar.gz" "$WAYLOOM_OPERATION_DIR/phase" |
                dc image load || return
        else
            dc image load --input "$bundle/image.tar.gz" || return
        fi
        operation_phase '正在校验飞连镜像'
        actual=$(dc image inspect --format '{{.Id}} {{.Os}}/{{.Architecture}}' "$expected") || return
        [[ $actual == "$expected linux/arm64" ]] || { echo '随包飞连镜像与清单不一致。' >&2; return 1; }
        dc tag "$expected" "$repo:local" || return
    fi
    switch_image up "$id" "$repo" "$service" "$query_state" "$current" || return
    record_image_selection bundle "$expected"
}

# 在服务锁内切换。previous 跟踪容器实际使用的镜像，连续 build 不会覆盖它。
switch_image() {
    local op=$1 id=$2 repo=$3 service=$4 query_state=${5:-auth_state} current=${6:-} target prior
    prior=$(dc image ls --no-trunc -q "$repo:previous") || return
    if [[ -n $id ]]; then current=$(dc inspect -f '{{.Image}}' "$id") || return; fi
    if [[ $op == rollback ]]; then
        target=$(dc image inspect -f '{{.Id}}' "$repo:previous") || { echo '没有可回退的镜像。' >&2; return 1; }
        supports_login "$target" || { echo '回退镜像不支持已保存的账号密码。' >&2; return 1; }
        dc tag "$target" "$repo:local" || return
    else
        target=$(dc image inspect -f '{{.Id}}' "$repo:local") || return
    fi
    if [[ -n $current && $current != "$target" ]]; then
        dc tag "$current" "$repo:previous" || return
    fi
    if start_client_image "$service" "$query_state"; then
        if [[ $op == rollback ]]; then
            record_image_selection manual "$target" || return
            echo "已切回镜像 ${target}，继续使用原登录态。"
        fi
        return 0
    else
        # 凭据被拒绝时保留 failed 状态，避免换镜像重复提交同一密码。
        [[ $? != 42 ]] || return 42
    fi
    if [[ -n $current && $current != "$target" ]] && supports_login "$current"; then
        echo '切换失败，正在恢复切换前运行的镜像。' >&2
        dc tag "$current" "$repo:local" && start_client_image "$service" "$query_state" || {
            echo '原镜像恢复失败，已保留 previous 标签。' >&2; return 1;
        }
        if [[ -n $prior ]]; then
            dc tag "$prior" "$repo:previous" || return
        else
            dc image rm "$repo:previous" >/dev/null || return
        fi
    fi
    return 1
}
