#!/usr/bin/env bash
# Checks the MFT parser against a volume written by ntfs-3g.
#
# Needs Linux, root (for mounting) and the ntfs-3g package.
# Usage: ci/ntfs-linux.sh path/to/sizehound
set -euo pipefail

sizehound=$(realpath "$1")
work=$(mktemp -d)
image=$work/disk.img
mnt=$work/mnt
mkdir "$mnt"
trap 'sudo umount "$mnt" 2>/dev/null || true; rm -rf "$work"' EXIT

truncate -s 256M "$image"
mkntfs --force --fast --label hound "$image" >/dev/null
sudo mount -t ntfs-3g -o "loop,streams_interface=windows,uid=$(id -u),gid=$(id -g)" "$image" "$mnt"

echo "populating the volume"
python3 - "$mnt" <<'PY'
import os, random, sys
root = sys.argv[1]
random.seed(1)
for d in range(60):
    path = os.path.join(root, f"dir{d}", "nested", "deeper")
    os.makedirs(path)
    for f in range(50):
        with open(os.path.join(path, f"file {f}.bin"), "wb") as out:
            out.write(os.urandom(random.choice([0, 1, 500, 700, 4096, 5000, 70_000])))
with open(os.path.join(root, "日本語 ünïcödé 🦀.txt"), "w") as out:
    out.write("names are UTF-16 on disk")
# Enough long names to push the record's attributes into extension records.
target = os.path.join(root, "linked")
with open(target, "wb") as out:
    out.write(b"x" * 100_000)
for i in range(60):
    os.link(target, os.path.join(root, "dir0", f"another rather long name for the same file {i}"))
with open(os.path.join(root, "sparse"), "wb") as out:
    out.seek(50_000_000)
    out.write(b"end")
with open(os.path.join(root, "with-stream:hidden"), "wb") as out:
    out.write(b"y" * 20_000)
for i in range(20):
    path = os.path.join(root, "dir1", f"deleted-{i}.tmp")
    with open(path, "wb") as out:
        out.write(b"z" * (i * 1000))
PY
sync
rm "$mnt"/dir1/deleted-*.tmp
sudo umount "$mnt"

# Remount read-only, so nothing can change between the two scans.
sudo mount -t ntfs-3g -o "ro,loop,uid=$(id -u),gid=$(id -g)" "$image" "$mnt"
"$sizehound" verify "$mnt" --image "$image" | tee "$work/verify.txt"
grep -Eq '^ +3,0[0-9]{2}  files agree exactly' "$work/verify.txt" || {
    echo "far fewer files agreed than were written" >&2
    exit 1
}

echo "looking for the deleted files"
found=$("$sizehound" deleted "$image" -n 1000 | grep -c 'dir1/deleted-' || true)
echo "$found of 20 still listed in the file table"
test "$found" -ge 15 # a few records may already have been reused
