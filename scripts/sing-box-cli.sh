#!/bin/bash
# App 和 Make 必须使用同一个控制程序及其随包内核，才能共用已授权的后台和钥匙串身份。
supports_saved_start() {
    [[ $1 =~ ^wayloom[[:space:]]+([0-9]+)\.([0-9]+)\.[0-9]+$ ]] &&
        (( BASH_REMATCH[1] > 1 || (BASH_REMATCH[1] == 1 && BASH_REMATCH[2] >= 1) ))
}
select_proxy_cli() {
    local purpose=$1 app bundled bin new_cli
    cli=
    for app in "/Applications/Wayloom.app" "$HOME/Applications/Wayloom.app" "/Applications/local-proxy.app" "$HOME/Applications/local-proxy.app"; do
        [[ -e $app ]] || continue
        case ${app##*/} in
            Wayloom.app) bundled="$app/Contents/Helpers/wayloom" ;;
            *) bundled="$app/Contents/Helpers/local-proxy" ;;
        esac
        if [[ ! -x $bundled || $(/usr/bin/plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist") != io.localproxy.app ]]; then
            echo "已安装的 App 无法使用，请重新安装：$app" >&2
            return 1
        fi
        cli=$bundled
        return 0
    done

    source "$root/scripts/dev-env.sh" || return 1
    bin="$HOME/Library/Application Support/local-proxy/bin"
    if [[ $purpose == status ]]; then
        if [[ -x $bin/local-proxy ]]; then cli="$bin/local-proxy"
        elif [[ -x $CARGO_TARGET_DIR/release/wayloom ]]; then cli="$CARGO_TARGET_DIR/release/wayloom"
        fi
        return 0
    fi
    if command -v cargo >/dev/null; then
        (cd "$root" && cargo build --quiet --release --locked -p wayloom) || return 1
    fi
    cli="$bin/local-proxy"
    if [[ -x "$CARGO_TARGET_DIR/release/wayloom" ]] && ! cmp -s "$CARGO_TARGET_DIR/release/wayloom" "$cli"; then
        # 源码模式的 mixed LaunchAgent 在重启后仍需通过固定路径运行。
        mkdir -p "$bin" || return 1
        new_cli=$(mktemp "$bin/.local-proxy.XXXXXX") || return 1
        if ! install -m 755 "$CARGO_TARGET_DIR/release/wayloom" "$new_cli" || ! mv -f "$new_cli" "$cli"; then
            rm -f "$new_cli"
            return 1
        fi
    fi
    [[ -x $cli ]] || { echo '未找到 Wayloom App 或 Rust 控制程序，请安装 App 或运行 make deps。' >&2; return 1; }
}
