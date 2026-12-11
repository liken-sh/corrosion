#!/bin/sh
# closure.sh writes to $1 the files that the programs named after it
# need from Debian, so that the image is built from scratch and has
# nothing else: each library that the loader resolves for them, the
# loader itself, and its cache. It also writes the record of the
# packages that those files came from, and their copyright files.
#
# The image has no /var/lib/dpkg/status, the file that a scanner reads
# to learn which packages an image has. syft and Trivy also read
# /var/lib/dpkg/status.d/, one file for each package, which is the
# layout of Google's distroless images. So for each package, this
# script writes the package's stanza from the builder's dpkg status
# into status.d/<package>, and the lines of the package's md5sums that
# name a copied file into status.d/<package>.md5sums. A scanner matches
# the packages to the advisories of the release that /etc/os-release
# and /etc/debian_version name, so those files and base-files, the
# package that contains them, are in the image too.
#
# The liken repository's vulkan/closure.sh does the same for liken's
# own images. Its record of sources names the snapshot.debian.org
# date of Debian sid that those builders install from. This builder
# is the rust image on Debian trixie, and liken/Dockerfile names its
# sources, so this script is separate.
set -eu

out=$1
shift

# Every hop of a symlink chain, then the file at the end of it. The
# loader opens a library by its soname, which is a link to a versioned
# file, so a copy of only one end of the chain fails to load.
hops() {
	path=$1
	while [ -L "$path" ]; do
		printf '%s\n' "$path"
		target=$(readlink "$path")
		case $target in
		/*) path=$target ;;
		*) path=$(dirname "$path")/$target ;;
		esac
	done
	printf '%s\n' "$path"
}

# /bin, /lib, and /lib64 are links into /usr, and ldd reports each
# library through them, so the links come first and every copy below
# writes its path as ldd reported it. The directories that the links
# name come first, because cp follows a link that has no target as if
# it were missing and fails to create a directory at its path.
mkdir -p "$out/usr/lib/x86_64-linux-gnu" "$out/usr/lib64" "$out/usr/bin"
for link in /bin /lib /lib64; do
	if [ -L "$link" ]; then
		cp -a --parents "$link" "$out"
	fi
done

# A library that the builder lacks prints "not found", and the program
# would fail at its first start in a pod, so the build fails here.
for program in "$@"; do
	if ldd "$program" | grep 'not found' >&2; then
		echo "$program needs a library that this builder does not have" >&2
		exit 1
	fi
	ldd "$program" | sed -n 's/.*=> \(\/[^ ]*\).*/\1/p; s/^\t\(\/[^ ]*\) (0x.*/\1/p' | while read -r path; do
		hops "$path"
	done
done | sort -u >/tmp/closure
for path in /etc/os-release /etc/debian_version; do
	hops "$path"
done >>/tmp/closure
while read -r path; do
	cp -a --parents "$path" "$out"
done </tmp/closure

# The loader's built-in search list does not name the multiarch
# directory that contains every library above, so without a cache it
# finds none of them.
lib=$(dirname "$(realpath /lib/x86_64-linux-gnu/libc.so.6)")
mkdir -p "$out/etc"
printf '%s\n' "$lib" >"$out/etc/ld.so.conf"
ldconfig -r "$out"

status=$out/var/lib/dpkg/status.d
mkdir -p "$status"
xargs -n1 realpath </tmp/closure | xargs dpkg -S | cut -d: -f1 | sort -u | while read -r package; do
	dpkg-query -s "$package" >"$status/$package"
	while read -r sum path; do
		if [ -e "$out/$path" ]; then
			printf '%s  %s\n' "$sum" "$path"
		fi
	done <"$(dpkg-query --control-path "$package" md5sums)" >"$status/$package.md5sums"
	mkdir -p "$out/usr/share/doc/$package"
	cp -L "/usr/share/doc/$package/copyright" "$out/usr/share/doc/$package/copyright"
done
cp -a --parents /usr/share/common-licenses "$out"

# corrosion writes its cr-sqlite extension to a new directory under
# /tmp on each start and loads it from there, and scratch has no /tmp.
mkdir -p "$out/tmp"
chmod 1777 "$out/tmp"
