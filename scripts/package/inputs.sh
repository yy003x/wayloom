#!/bin/bash
source "$(dirname "${BASH_SOURCE[0]}")/../download-cache.sh"

bottle_info() {
    case "$1" in
        sing-box) echo "1.14.8 695d58b7de72f1817f8967d4d5a3d821683af7f48615e295c3ccf0f1d1a504a5" ;;
        colima) echo "0.10.3 56ea218ab2b408e940c4d690a547c082b5be3cd3cf581ddbfe0f3a0166434ae1" ;;
        docker) echo "29.10.1 693029c407a07cb708b1f886cdb058e8b322b27ba789c4e08aad25f373fa57f9" ;;
        docker-compose) echo "5.8.1 bd97ac3447b1125a0dfa92d109a92a387d3d5ad9a499c3741c78a6da51ab067a" ;;
        lima) echo "2.3.0 c50b922d11d6d9b3ca799bca38f185600c9d6c662ad3516e15759f4514e2789a" ;;
        *) return 2 ;;
    esac
}

sparkle_version=2.10.1
sparkle_digest=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
lima_archive_digest=b7af444bd8f91d3c307477e562f2cf3bd7595d62b9429185e4fa841563578cfc

pin_build_downloads() {
    local inputs=$1 scope=$2 name digest version record key
    local -a selected=() bottles=()
    case $scope in
        app) bottles=(sing-box colima docker docker-compose lima) ;;
        corplink) bottles=(colima docker docker-compose lima) ;;
        test) ;;
        *) return 2 ;;
    esac
    if [[ $scope != test ]]; then
        selected+=("packaging/$lima_archive_digest")
        for name in "${bottles[@]}"; do
            read -r version digest < <(bottle_info "$name") || return 1
            selected+=("packaging/$digest")
        done
    fi
    if [[ $scope != corplink && ( ! -x $LOCAL_PROXY_WORK_DIR/sparkle-$sparkle_version/bin/generate_appcast || ! -f $LOCAL_PROXY_WORK_DIR/sparkle-$sparkle_version/.verified-$sparkle_digest ) ]]; then
        selected+=("packaging/$sparkle_digest")
    fi
    if [[ ! -f $HOME/.wayloom/docker/build/colima/_lima/colima-wayloom-build/disk ]]; then
        record=$(colima_image_record) || return 1
        if [[ -f $record ]] && read -r key digest <"$record" &&
            [[ $key =~ ^[0-9a-f]{64}$ && $digest =~ ^[0-9a-f]{64}$ ]]; then
            selected+=("colima/$digest")
        fi
    fi
    pin_downloads "$inputs" ${selected[@]+"${selected[@]}"}
}
