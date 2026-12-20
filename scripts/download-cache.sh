#!/bin/bash

colima_image_record() {
    local version
    version=$(colima --version) || return 1
    version=${version##* }
    [[ $version =~ ^[a-zA-Z0-9._+-]+$ ]] || { echo '无法识别 Colima 版本。' >&2; return 1; }
    printf '%s/.wayloom/docker/image-sources/%s-docker-%s\n' "$HOME" "$(uname -m)" "$version"
}

# 父打包任务后面才会启动构建虚拟机、解包工具。先固定已有输入，子脚本共用。
pin_downloads() {
    local inputs=$1 entry file
    shift
    for entry in "$@"; do
        [[ $entry =~ ^(packaging|colima)/[0-9a-f]{64}$ ]] || return 1
        file="$HOME/.wayloom/cache/downloads/$entry"
        [[ -f $file ]] || continue
        mkdir -p "$inputs/${entry%/*}" || return 1
        ln "$file" "$inputs/$entry" 2>/dev/null ||
            cp "$file" "$inputs/$entry" 2>/dev/null ||
            echo "未取得缓存副本，将按需下载：$entry" >&2
    done
    export WAYLOOM_DOWNLOAD_INPUTS="$inputs"
}

archive_digest() {
    local measured
    measured=$(/usr/bin/shasum -a 256 <"$1") || return 1
    printf '%s\n' "${measured%% *}"
}

# 先取得任务自己的副本，再校验并使用。拷贝期间缓存消失按未命中处理。
restore_archive() {
    local cache_file=$1 digest=$2 work_file=$3 pinned
    if [[ -n ${WAYLOOM_DOWNLOAD_INPUTS:-} ]]; then
        pinned="$WAYLOOM_DOWNLOAD_INPUTS/${cache_file#"$HOME/.wayloom/cache/downloads/"}"
        if [[ -f $pinned ]]; then cache_file=$pinned; fi
    fi
    [[ -f $cache_file ]] || return 1
    cp -c "$cache_file" "$work_file" 2>/dev/null || cp "$cache_file" "$work_file" 2>/dev/null || return 1
    [[ $(archive_digest "$work_file") == "$digest" ]]
}

# 只发布完整文件。缓存卷不可写或正在清理时，调用者继续使用工作副本。
publish_archive() (
    local work_file=$1 cache_file=$2 parent=${2%/*} pending
    umask 077
    mkdir -p "$parent" || return 1
    pending=$(mktemp "$parent/.archive.XXXXXX") || return 1
    trap 'rm -f "$pending"' EXIT
    cp -c "$work_file" "$pending" 2>/dev/null || cp "$work_file" "$pending" || return 1
    mv -f "$pending" "$cache_file"
)

# 下载回调将内容写入最后一个参数指定的文件。
packaging_archive() {
    local digest=$1 work_file=$2
    local cache_file="$HOME/.wayloom/cache/downloads/packaging/$digest"
    shift 2
    if restore_archive "$cache_file" "$digest" "$work_file"; then return 0; fi
    "$@" "$work_file" || return 1
    if [[ $(archive_digest "$work_file") != "$digest" ]]; then
        echo "打包依赖摘要不匹配：${work_file##*/}" >&2
        return 1
    fi
    publish_archive "$work_file" "$cache_file" || echo '未能保存下载缓存，本次打包继续。' >&2
}
