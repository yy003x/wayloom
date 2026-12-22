#!/bin/bash
# 使用独立的钥匙串服务和构建虚拟机。测试入口不能读取正式服务的密码。
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/dev-env.sh
stage=$(mktemp -d "$TMPDIR/corplink-login.XXXXXX")
trap 'rm -rf "$stage"' EXIT
export CORPLINK_DATA_DIR="$stage/data" CORPLINK_STATE_DIR="$stage/state"
HOME="$stage/home" source scripts/corplink/common.sh
source scripts/corplink/build-context.sh
prepare_build_context
docker_context=$DOCKER_CONTEXT
login_guest=(colima ssh --profile wayloom-build -- sudo -n)
if ! dc image inspect local-proxy/corplink:recovery >/dev/null 2>&1; then
    /bin/bash scripts/corplink/build.sh recovery
fi
runtime_assets="$stage/Resources/corplink"
mkdir -p "$runtime_assets/bin" "$stage/Helpers" "$settings" "$CORPLINK_DATA_DIR"
xcrun --sdk macosx swiftc -parse-as-library scripts/corplink/keychain.swift tests/corplink-login.swift \
    -o "$stage/Helpers/wayloom-keychain"

rid=$(uuidgen)
name="wayloom-login-$rid"
legacy="/var/lib/wayloom/corplink-login/$rid"
temp="/run/wayloom/corplink-login/$rid"
cleanup() {
    if [[ -n ${holder:-} ]]; then dc rm -f "$holder" >/dev/null; fi
    login_keychain delete "$rid"
    "${login_guest[@]}" rm -f "$legacy" "$temp" </dev/null
    rm -rf "$stage"
}
trap cleanup EXIT
jq -cn --arg id "$rid" '{company_name:"test.invalid",wayloom_password_id:$id}' > "$CORPLINK_DATA_DIR/config.json"
record=$(uuidgen | jq -RSc '{company:"test.invalid",username:"temporary",password:rtrimstr("\n")}')
printf '%s' "$record" |
    "${login_guest[@]}" sh -ec 'umask 077; mkdir -p /var/lib/wayloom/corplink-login; cat > "$1"' sh "$legacy"
prepare_login "$rid" test.invalid
"${login_guest[@]}" test ! -e "$legacy" </dev/null
[[ $("${login_guest[@]}" stat -c '%u:%a' "$temp" </dev/null) == 0:600 ]]
cmp -s <(jq -cS . <<<"$record") <("${login_guest[@]}" cat "$temp" </dev/null | jq -cS .)
rc=0
bytes=$(login_keychain read "$rid" | wc -c) || rc=$?
[[ $rc == 2 && $bytes -eq 0 ]]
clear_runtime_login
if printf '%s' other.invalid | login_keychain deliver "$rid" 2>"$stage/mismatch"; then exit 1; fi
grep -q '不匹配' "$stage/mismatch"
"${login_guest[@]}" test ! -e "$temp" </dev/null

# 外层已持有停止保护时，启动子进程失败仍须清理未被挂载的临时文件。
rc=0
(
    export WAYLOOM_START_GUARDED=1
    guard_start || exit 1
    prepare_login "$rid" test.invalid || exit 1
    "${login_guest[@]}" test -s "$temp" </dev/null || exit 1
    exit 42
) || rc=$?
[[ $rc == 42 ]]
"${login_guest[@]}" test ! -e "$temp" </dev/null
prepare_login "$rid" test.invalid
# 失败回退后，仍有容器读取这份挂载时不能清理。持有真实只读挂载，不连接企业。
holder=$(dc run -d --network none --name "$name" --stop-timeout 1 \
    --label com.docker.compose.project=local-proxy --label com.docker.compose.service=corplink \
    --mount "type=bind,src=$temp,dst=/run/secrets/wayloom-corplink,readonly" \
    --entrypoint /bin/sleep local-proxy/corplink:recovery 60)
clear_unused_login "$rid"
"${login_guest[@]}" test -s "$temp" </dev/null
stop_managed_if_running
clear_unused_login "$rid"
"${login_guest[@]}" test ! -e "$temp" </dev/null
forget_password "$rid"
rc=0
printf '%s' test.invalid | login_keychain deliver "$rid" || rc=$?
[[ $rc == 44 ]]
"${login_guest[@]}" test ! -e "$temp" </dev/null
echo '飞连登录迁移、禁止导出、企业校验、失败回收、保留在用挂载、重试与删除通过。'
