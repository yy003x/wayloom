#!/bin/bash
set -euo pipefail
umask 077
source "$(dirname "$0")/environment.sh"
old="$HOME/.colima"
legacy="$HOME/.config/wayloom/corplink/config.json"
[[ -f $legacy && -d $old/_lima/colima && ! -e $COLIMA_HOME/default ]] || exit 0
if [[ ${1:-} != --locked ]]; then
    exec /usr/bin/lockf -k "$docker_root/import.lock" /bin/bash "$0" --locked
fi
# 只有停止的磁盘才能复制。绝不停止共享实例，也不读取来宾中的密码。
state=$(COLIMA_HOME="$old" LIMA_HOME="$old/_lima" COLIMA_CACHE_HOME="$HOME/.cache/colima" \
    colima list --json | jq -ers 'map(select(.name=="default")) | .[0].status')
[[ $state == Stopped ]] || { echo '请先停止原 Colima default 实例，再迁移 Wayloom 飞连磁盘。' >&2; exit 1; }
if [[ -d $LIMA_HOME ]]; then
    colima list --json | jq -es 'all(.[]; .status=="Stopped")' >/dev/null || {
        echo '请先停止 Wayloom 专用目录中的虚拟机，再迁移旧实例。' >&2; exit 1;
    }
fi
stage=$(mktemp -d "$docker_root/.import.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/colima/_lima/_disks" "$stage/colima/_store"
for part in default _lima/colima _lima/_config _lima/_disks/colima _store/colima.json; do
    [[ ! -e $old/$part ]] || cp -cpR "$old/$part" "$stage/colima/$part"
done
# Colima 会在启动时生成 SSH 配置和端口转发，首次读取旧实例时也要指向新位置。
export WAYLOOM_OLD_COLIMA="$old"
for file in "$stage/colima/_lima/colima/"{ssh.config,lima.yaml,colima.yaml,cloud-config.yaml} "$stage/colima/default/colima.yaml"; do
    [[ ! -f $file ]] || /usr/bin/perl -pi -e 's|\Q$ENV{WAYLOOM_OLD_COLIMA}\E/|$ENV{COLIMA_HOME}/|g; s|\Q$ENV{HOME}/.cache/colima\E/|$ENV{COLIMA_CACHE_HOME}/|g' "$file"
done
if [[ -d $HOME/.cache/colima/caches ]]; then
    mkdir -p "$COLIMA_CACHE_HOME/caches"
    for file in "$HOME/.cache/colima/caches/"*; do
        [[ -f $file && ! -e $COLIMA_CACHE_HOME/caches/${file##*/} ]] || continue
        if grep -Fq "$COLIMA_CACHE_HOME/caches/${file##*/}" "$stage/colima/_lima/colima/lima.yaml"; then
            cp -cp "$file" "$COLIMA_CACHE_HOME/caches/"
        fi
    done
fi
mkdir -p "$HOME/.wayloom/backups"
backup=$(mktemp -d "$HOME/.wayloom/backups/colima.XXXXXX")
mv "$COLIMA_HOME" "$backup/colima"
if ! mv "$stage/colima" "$COLIMA_HOME"; then mv "$backup/colima" "$COLIMA_HOME"; exit 1; fi
