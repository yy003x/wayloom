#!/bin/bash
# 在 Debian bookworm 的 x86_64 构建容器内，把飞连根文件系统打成可直接启动的 initramfs。
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends busybox-static kmod cpio e2fsprogs xz-utils zstd ca-certificates
mkdir -p /work/kernel /work/guest /out
cd /work/kernel
kernel_pkg=$(apt-cache depends linux-image-amd64 | awk '/Depends: linux-image-[0-9].*-amd64$/ {print $2; exit}')
test -n "$kernel_pkg"
apt-get download "$kernel_pkg"
deb=$(find . -maxdepth 1 -name '*.deb' -print -quit)
dpkg-deb -x "$deb" /work/kernel
kernel=$(basename /work/kernel/boot/vmlinuz-*)
version=${kernel#vmlinuz-}
depmod -b /work/kernel "$version"
root=/work/guest
tar xf /input/rootfs.tar -C "$root"
mkdir -p "$root"/{dev,run,proc,sys,data,wayloom-bin,wayloom-modules,bin}
install -m 755 /bin/busybox "$root/bin/busybox"
install -m 755 /build/init "$root/init"
touch "$root/load-modules"
for driver in virtio_pci virtio_blk virtio_net tun ext4; do
    modprobe -d /work/kernel -S "$version" --show-depends "$driver"
done > /work/modules
awk '$1=="insmod" && !seen[$2]++ {print $2}' /work/modules | while read -r mod; do
    name=$(basename "$mod")
    dest="/wayloom-modules/${name%%.ko*}.ko"
    case "$mod" in
        *.xz) xz -dc "$mod" > "$root$dest" ;;
        *.zst) zstd -dc "$mod" > "$root$dest" ;;
        *) cp "$mod" "$root$dest" ;;
    esac
    printf 'insmod %s || exit 1\n' "$dest" >> "$root/load-modules"
done
# 厂商授权状态保存在独立磁盘；系统和飞连程序每次从同一只读发行物装入内存。
truncate -s 16M /work/empty.ext4
mkfs.ext4 -q -F -m 0 -E lazy_itable_init=0,lazy_journal_init=0 /work/empty.ext4
gzip -n -9c /work/empty.ext4 > /out/empty.ext4.gz
cp "/work/kernel/boot/$kernel" /out/vmlinuz
(cd "$root" && find . -print0 | cpio --null --quiet -o -H newc | gzip -n -3) > /out/initramfs.gz
mkdir -p /out/licenses
dpkg-deb -f "$deb" Package Version Source Built-Using > /out/licenses/kernel-package.txt
cp "/work/kernel/usr/share/doc/$kernel_pkg/copyright" /out/licenses/kernel-copyright.txt
cp /usr/share/doc/busybox-static/copyright /out/licenses/busybox-copyright.txt
dpkg-query -W -f='busybox source: ${source:Package} ${source:Version}\n' busybox-static >> /out/licenses/kernel-package.txt
printf '%s\n' 'Debian package sources and build instructions: https://snapshot.debian.org/package/linux/ https://snapshot.debian.org/package/busybox/' >> /out/licenses/kernel-package.txt
