#!/bin/bash
# 仅发布维护时运行。普通构建和用户启动都使用仓库中的固定快照。
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
source "$root/scripts/dev-env.sh"
stage=$(mktemp -d "$TMPDIR/rules.XXXXXX")
trap 'rm -rf "$stage"' EXIT
site=https://raw.githubusercontent.com/SagerNet/sing-geosite/2e7430fc56a8e24d8311220dd891af95fe91dd9b
ip_revision=f226b6e815eed007f7ce1051ad54ebd8593e9c1d
ip=https://raw.githubusercontent.com/ipverse/country-ip-blocks/$ip_revision
domain=https://raw.githubusercontent.com/v2fly/domain-list-community/3b638b55da25c985a89e9e00fe124030dea87eab
fetch() { curl -qfLsS --retry 2 --proto '=https' --proto-redir '=https' "$1" -o "$stage/$2"; }
fetch "$site/geosite-cn.srs" geosite-cn.srs
fetch "https://codeload.github.com/ipverse/country-ip-blocks/tar.gz/$ip_revision" countries.tar.gz
fetch "$ip/LICENSE" ipverse-LICENSE.txt
fetch "$domain/LICENSE" v2fly-LICENSE.txt
mkdir "$stage/services"
# 同时更新已有的个人规则库和服务分类新增引用的规则库。
{
    for snapshot in "$root"/config/sing-box/rules/services/geosite-*.srs; do
        name=$(basename "$snapshot" .srs)
        printf '%s\n' "${name/-non-cn/-!cn}"
    done
    jq -r '.[].rule_set[]? | select(startswith("geosite-preset-")) | sub("geosite-preset-"; "geosite-")' "$root/config/sing-box/system-rules.json"
} | sort -u | while read -r name; do
    fetch "$site/$name.srs" "services/${name/-!cn/-non-cn}.srs"
done
(
    cd "$stage"
    shasum -a 256 -c <<'DIGESTS'
4062b6a591409470f8b6de8eb23cee4125c059b59160dad1efe8263286ba36a0  geosite-cn.srs
d30a62083d178d66f34415d1b6a71fd984f352f5b4fe57f7d7f95eb8d3df44d3  countries.tar.gz
DIGESTS
    tar -xzf countries.tar.gz
    countries=country-ip-blocks-$ip_revision/country
    for region in cn overseas; do
        if [[ $region == cn ]]; then
            files=("$countries/cn/aggregated.json")
        else
            files=()
            for file in "$countries"/??/aggregated.json; do
                [[ $file == "$countries/cn/aggregated.json" ]] || files+=("$file")
            done
        fi
        jq -sc '{version:3,rules:[{ip_cidr:[.[] | .prefixes | (.ipv4[],.ipv6[])]}]}' "${files[@]}" > "geoip-$region.json"
        sing-box rule-set compile "geoip-$region.json" -o "geoip-$region.srs"
    done
)
python3 "$root/scripts/package/build-rule-index.py" "$stage" "$stage/lookup"
out="$root/config/sing-box/rules"
mkdir -p "$out/services"
install -m 644 "$stage/services/"*.srs "$out/services/"
install -m 644 "$stage/"*.srs "$stage/"*LICENSE.txt "$out/"
mkdir -p "$out/lookup"
install -m 644 "$stage/lookup/"* "$out/lookup/"
