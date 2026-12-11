#!/bin/bash

prepare_signing() {
    signing_mode=$1
    case $signing_mode in
        app|local-dmg) return ;;
        dmg) ;;
        *) echo '用法：macos.sh app|local-dmg|dmg' >&2; return 1 ;;
    esac
    if [[ ! -f ${WAYLOOM_SIGNING_P12:-} || ! -r ${WAYLOOM_SIGNING_P12:-} ||
          ! -f ${WAYLOOM_SIGNING_PASSWORD_FILE:-} || ! -r ${WAYLOOM_SIGNING_PASSWORD_FILE:-} ]]; then
        echo '公开发行签名需要可读的 WAYLOOM_SIGNING_P12 和 WAYLOOM_SIGNING_PASSWORD_FILE。' >&2
        return 1
    fi
    command -v rcodesign >/dev/null || { echo '公开发行签名需要 rcodesign。' >&2; return 1; }
    signing_pin=$(tr '[:lower:]' '[:upper:]' < "$2") || return 1
    [[ $signing_pin =~ ^[A-F0-9]{40}$ ]] || { echo '项目签名证书指纹无效。' >&2; return 1; }
    release_identity=(--p12-file "$WAYLOOM_SIGNING_P12" --p12-password-file "$WAYLOOM_SIGNING_PASSWORD_FILE")
    local leaf
    leaf=$(rcodesign -C /dev/null analyze-certificate "${release_identity[@]}" |
        awk '/^SHA-1 fingerprint:/ && !seen++ { print toupper($NF) }') || return 1
    [[ $leaf == "$signing_pin" ]] || { echo '离线证书与项目固定的发行证书不匹配。' >&2; return 1; }
}

sign_binary() {
    local path=$1 identifier=$2
    shift 2
    if [[ $signing_mode == dmg ]]; then
        rcodesign -C /dev/null sign "${release_identity[@]}" --timestamp-url none \
            --binary-identifier "$identifier" "$@" "$path"
    else
        /usr/bin/codesign --force --sign - --timestamp=none --identifier "$identifier" "$@" "$path"
    fi
}

sign_app() {
    local app=$1 work=$2 bundle="$1/Contents" bin id helper_hash kernel_hash
    for bin in "$bundle"/Helpers/*; do
        id=${bin##*/}
        # 控制程序沿用已安装后台使用的标识。
        if [[ $id == wayloom ]]; then id=local-proxy; fi
        sign_binary "$bin" "io.localproxy.$id"
    done
    if [[ -f "$bundle/Frameworks/libWayloomUpdates.dylib" ]]; then
        sign_binary "$bundle/Frameworks/libWayloomUpdates.dylib" io.localproxy.updates
    fi
    # 后台按签名后的两个文件识别版本，封装 App 时保留这些独立签名。
    helper_hash=$(/usr/bin/shasum -a 256 < "$bundle/Helpers/wayloom")
    kernel_hash=$(/usr/bin/shasum -a 256 < "$bundle/Helpers/sing-box")
    plutil -replace WayloomTUNBuild -string "${helper_hash%% *} ${kernel_hash%% *}" "$bundle/Info.plist"
    for bin in "$bundle"/Resources/corplink/bin/{colima,limactl,docker,docker-compose}; do
        id="io.localproxy.${bin##*/}"
        if [[ $signing_mode != dmg ]]; then
            sign_binary "$bin" "$id" --preserve-metadata=entitlements
        else
            # limactl 需要随上游二进制分发的虚拟化授权。显式使用嵌入的 plist。
            local entitlements="$work/${bin##*/}.entitlements"
            /usr/bin/codesign -d --entitlements "$entitlements" --xml "$bin"
            if [[ -s $entitlements ]]; then
                sign_binary "$bin" "$id" --entitlements-xml-file "$entitlements"
            else
                sign_binary "$bin" "$id"
            fi
        fi
    done
    if [[ $signing_mode == dmg ]]; then
        # Sparkle 内含独立安装器和 XPC 服务，按嵌套顺序用同一发行身份签名。
        rcodesign -C /dev/null sign "${release_identity[@]}" --timestamp-url none "$bundle/Frameworks/Sparkle.framework"
        rcodesign -C /dev/null sign "${release_identity[@]}" --timestamp-url none --shallow \
            --exclude 'Contents/Helpers/*' "$app"
        /usr/bin/codesign --verify --strict --deep "-R=certificate leaf = H\"$signing_pin\"" "$app"
    else
        /usr/bin/codesign --force --sign - --timestamp=none "$app"
        /usr/bin/codesign --verify --strict --deep "$app"
    fi
}

sign_dmg() {
    sign_binary "$1" io.localproxy.dmg
    if [[ $signing_mode == dmg ]]; then
        /usr/bin/codesign --verify --strict "-R=certificate leaf = H\"$signing_pin\"" "$1"
    else
        /usr/bin/codesign --verify --strict "$1"
    fi
    hdiutil verify -quiet "$1"
}
