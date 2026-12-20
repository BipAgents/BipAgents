#!/usr/bin/env bash
# Build an offline throwaway image from the build host's interpreters.
# Use an empty, temporary HOME and a dedicated rootless Podman store.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
mkdir -p root/{tmp,root,usr,dev,etc}
ln -s usr/bin root/bin
ln -s usr/lib64 root/lib64
ln -s usr/lib root/lib
printf 'root:x:0:0:root:/root:/bin/sh\n' > root/etc/passwd
printf 'root:x:0:\n' > root/etc/group
bins=(/usr/bin/{sh,bash,sleep,rm,cat,ls,mv,python3,node,mkdir,cp,truncate,rmdir,git})
# Ubuntu packages the Node builtins separately from the executable.
for path in /usr/share/nodejs /usr/share/git-core/templates; do
  if [[ -d "$path" ]]; then mkdir -p "root$(dirname "$path")"; cp -a "$path" "root$path"; fi
done
stdlib=$(python3 -c 'import sysconfig;print(sysconfig.get_path("stdlib"))')
{ printf '%s\n' "${bins[@]}" "$stdlib"
  ldd "${bins[@]}" "$stdlib"/lib-dynload/*.so 2>/dev/null | awk '$2=="=>" && $3~/^\// {print $3} $1~/^\// {print $1}' | grep -v ':$' | sed 's@^/lib@/usr/lib@' | sort -u
} > paths
tar -chf - --exclude='site-packages' --exclude='__pycache__' -T paths | tar -xf - -C root
tar --owner=0 --group=0 -cf - -C root . | podman import - localhost/bip-guard:test
