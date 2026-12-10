#!/bin/bash
# 在 MSYS2 UCRT64 中收集无界面启动所需的 Windows 运行时，用户端无需 MSYS2。
set -euo pipefail
export LC_ALL=C
dest=$(cygpath -u "$1")
mkdir -p "$dest"/{bios,licenses/msys2}
queue=("$MINGW_PREFIX/bin/qemu-system-x86_64.exe")
declare -A seen
for ((i=0; i<${#queue[@]}; i++)); do
    file=${queue[i]}
    name=${file##*/}
    if [[ -n ${seen[${name,,}]:-} ]]; then continue; fi
    seen[${name,,}]=1
    cp "$file" "$dest/$name"
    dump=$(objdump -p "$file")
    while read -r dll; do
        if [[ -f $MINGW_PREFIX/bin/$dll && -z ${seen[${dll,,}]:-} ]]; then
            queue+=("$MINGW_PREFIX/bin/$dll")
        fi
    done < <(awk '/DLL Name:/{gsub(/\r/,"",$3);print $3}' <<<"$dump")
done
for name in bios.bin bios-256k.bin kvmvapic.bin linuxboot.bin linuxboot_dma.bin; do
    cp "$MINGW_PREFIX/share/qemu/$name" "$dest/bios/"
done
owners=$(pacman -Qqo "${queue[@]}" | sort -u)
pacman -Q $owners > "$dest/licenses/msys2-packages.txt"
pacman -Ql $owners | awk '{print $2}' | grep '/share/licenses/' | while read -r f; do
    if [[ -f $f ]]; then
        target="$dest/licenses/msys2/${f#*/share/licenses/}"
        mkdir -p "$(dirname "$target")"
        cp "$f" "$target"
    fi
done
version=$(pacman -Q mingw-w64-ucrt-x86_64-qemu | awk '{print $2}' | cut -d- -f1)
printf '%s\n' "https://download.qemu.org/qemu-$version.tar.xz" "https://repo.msys2.org/mingw/sources/" >> "$dest/licenses/msys2-packages.txt"
