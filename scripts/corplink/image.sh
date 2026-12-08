start_client_image() {
    local service=$1 query_state=$2 state deadline
    compose up -d --no-build "$service" || return
    deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
        state=$("$query_state" "$service") || state=unavailable
        case "$state" in
            ready|pending) return 0 ;;
            failed) break ;;
        esac
        sleep 1
    done
    echo "飞连客户端未就绪（授权状态：$state）。" >&2
    return 1
}

record_image_selection() {
    local tmp
    tmp=$(mktemp "$settings/.image-selection.XXXXXX") || return
    printf '%s %s\n' "$1" "$2" >"$tmp" && mv "$tmp" "$settings/image-selection"
}

start_bundle_image() {
    local bundle=$1 id=$2 repo=$3 service=$4 query_state=${5:-auth_state}
    local expected current actual running selection=
    expected=$(cat "$bundle/image.id") || return
    [[ $expected =~ ^sha256:[[:xdigit:]]{64}$ ]] || { echo '随包镜像 ID 无效。' >&2; return 1; }
    current=$(dc image ls --no-trunc -q "$repo:local") || return
    if [[ -f $settings/image-selection ]]; then
        selection=$(cat "$settings/image-selection") || return
    fi
    if [[ -n $current && $current != "$expected" && -n $id && -z $selection ]]; then
        running=$(dc inspect -f '{{.Image}}' "$id") || return
        # 旧安装还没有来源记录；已准备好、尚未启动的本地镜像属于用户选择。
        if [[ $running != "$current" ]]; then selection="manual $current"; fi
    fi
    if [[ -n $current && ( $selection == "manual $current" ||
          ( $selection == 'bundle '* && $selection != "bundle $current" && $current != "$expected" ) ) ]]; then
        switch_image up "$id" "$repo" "$service" "$query_state" || return
        record_image_selection manual "$current"
        return
    fi
    if [[ $current != "$expected" ]]; then
        dc image load --input "$bundle/image.tar.gz" || return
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
    fi
    if [[ -n $current && $current != "$target" ]]; then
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
