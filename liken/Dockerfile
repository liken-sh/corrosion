# syntax=docker/dockerfile:1

# The image this fork publishes: the corrosion binary and the glibc
# and libgcc libraries that it loads, and nothing else. The libraries and clusters that run it layer their own
# configuration and schema on top, so this image knows nothing about
# what it will replicate. The checkout is the build context, so the
# image is exactly the commit that the tag names.
#
# The compile is in three stages so that the image cache keeps the
# dependencies. A planner stage reduces the tree to a recipe of its
# manifests; a build stage compiles every dependency from that
# recipe, then copies the source in and compiles the workspace. The
# recipe changes only when a manifest or the lock file changes, so a
# commit to the workspace's own crates reuses the dependency layer
# from the registry cache and compiles only those crates.
FROM rust:1.100.0-trixie@sha256:e84068000361bf3d4a5ba2b7647f62893528b1eb9f847d7a23b493f5ce8ea254 AS chef

# The builder runs on the same Debian release as the runtime below,
# because the binary links against the builder's glibc and a newer
# glibc than the runtime's fails to load. The base includes the C
# toolchain. .cargo/config.toml links with clang and mold, so those
# two packages are the whole of what the build adds.
#
# The base's Rust is the version that liken's own crates build with,
# and the stack's rust-toolchain.toml names the same version.
# RUSTUP_TOOLCHAIN overrides that file, so the build uses the base's
# toolchain and installs none, even when the two versions differ.
ENV RUSTUP_TOOLCHAIN=1.100.0
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang mold \
    && rm -rf /var/lib/apt/lists/*

# The cache mounts preserve the crate registry and the git checkouts
# between builds on a workstation. A runner starts empty, and the
# registry cache of the image layers is what preserves the work there.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/usr/local/cargo/git \
    cargo install cargo-chef --locked --version 0.1.78

# A Rust binary holds no record of the crates it was compiled from, so
# syft and Trivy list none of them from the image, and a scan matches
# no advisory against them. `cargo auditable build` records the crate
# graph of the build, compressed, in the binary's `.dep-v0` section,
# and syft and Trivy read that section. The build below runs it.
#
# The pin is the version and the digest of the upstream project's
# prebuilt archive for x86_64-unknown-linux-gnu, the target of the
# base above. The version follows the pin in the liken repository,
# toolchains/cargo-auditable/fetch.sh, and this digest is the one that
# file commits for the same version. The download goes to a .partial
# file that takes the archive's name in the cache mount only after its
# digest matches, so a torn or changed download never takes the name
# of a good one. A cached archive that does not match is downloaded
# again.
RUN --mount=type=cache,target=/var/cache/cargo-auditable <<'EOF'
set -eu
version=0.7.7
sha256=4c8d3b08c3c34e9f2333367224dbbfb4aab68067698b43de59fe19aded3416dd
asset=cargo-auditable-x86_64-unknown-linux-gnu
archive="/var/cache/cargo-auditable/$version/$asset.tar.xz"
if ! echo "$sha256  $archive" | sha256sum --check --status 2>/dev/null; then
    mkdir -p "$(dirname "$archive")"
    curl --fail --silent --show-error --location --output "$archive.partial" \
        "https://github.com/rust-secure-code/cargo-auditable/releases/download/v$version/$asset.tar.xz"
    echo "$sha256  $archive.partial" | sha256sum --check --quiet
    mv "$archive.partial" "$archive"
fi
tar -xJf "$archive" -C /usr/local/cargo/bin --strip-components=1 "$asset/cargo-auditable"
EOF

WORKDIR /usr/src/corrosion

# The recipe is written at the root of the filesystem, outside the
# source tree. The final build compiles in a tree that is a git
# checkout, and `crates/corrosion/build.rs` appends `.dirty` to the
# version when `git status --porcelain` prints anything there. A
# `recipe.json` inside the tree would be an untracked file and would
# mark every release dirty.
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path /recipe.json

FROM chef AS build

# The linker settings and the toolchain file come before the cook, so
# the dependencies compile with the flags the final build uses. A
# dependency built with other flags would compile a second time.
COPY .cargo .cargo
COPY rust-toolchain.toml .
COPY --from=planner /recipe.json /recipe.json

# Upstream's release profile keeps debug information, which makes the
# binary 314 MiB. The environment variable overrides that one profile
# setting in both cargo runs, so the image contains the stripped binary
# and Cargo.toml remains as upstream wrote it.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/usr/local/cargo/git \
    CARGO_PROFILE_RELEASE_STRIP=true cargo chef cook --release --locked --bin corrosion --recipe-path /recipe.json

# `cargo auditable` wraps rustc only for the workspace's own crates,
# so the dependencies that the cook compiled with plain cargo keep
# their fingerprints and do not compile again here.
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/usr/local/cargo/git \
    CARGO_PROFILE_RELEASE_STRIP=true cargo auditable build --release --locked --bin corrosion

# The closure is the part of Debian that the binary loads: glibc's
# libraries and its loader, and libgcc. The binary contains a prebuilt
# cr-sqlite shared object, crates/corro-types/crsqlite-linux-x86_64.so,
# and loads it at run time, and that object links against glibc and
# libgcc too, so the script reads the libraries of both. A static musl
# binary could not load the object. The stage runs on the builder's
# image, so the glibc in the image is the one the binary was built
# against.
FROM chef AS closure
COPY --from=build /usr/src/corrosion/target/release/corrosion /corrosion
COPY crates/corro-types/crsqlite-linux-x86_64.so /crsqlite.so
COPY liken/closure.sh /closure.sh
RUN sh /closure.sh /out /corrosion /crsqlite.so

# The runtime is scratch with the closure, and no shell and no tools,
# because an agent stores a replicated database and serves requests
# over its pod's network. An agent's TLS names its own CA file, so the
# image has no CA bundle.
FROM scratch
COPY --from=closure /out /
COPY --from=build /usr/src/corrosion/target/release/corrosion /corrosion

# The entrypoint is the bare binary, so `corrosion agent`, `corrosion
# cluster members`, and the other commands all run from this image
# with their own arguments. There is no default command, because the
# image ships no configuration for one to name.
ENTRYPOINT ["/corrosion"]
