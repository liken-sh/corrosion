# The liken fork of Corrosion

This repository is [liken](https://liken.sh/)'s fork of
[superfly/corrosion](https://github.com/superfly/corrosion). The
liken operators run Corrosion agents as sidecars, and this fork
exists for two reasons:

1. To publish an image, `ghcr.io/liken-sh/corrosion`, that the
   operators build on. Upstream publishes binaries, not an image.
2. To carry the changes that liken's clusters need, whether or not
   upstream merges them.

The fork takes any change that liken needs, such as the settings that
secure gossip with mutual TLS and each pod's certificate from
Kubernetes. It stays rebased on upstream's `main`, so it keeps
upstream's fixes and improvements, and so it never moves, renames, or
restructures upstream's code in a way that makes the next rebase hard.
A change that anyone who runs Corrosion would want can go upstream as
a pull request, but the stack does not wait for upstream to merge it.
`AGENTS.md` states these rules.

## The branches

`main` is a mirror of upstream `main`. Nothing commits to it. A sync
is a fetch from upstream and a push:

    git fetch upstream main
    git push origin upstream/main:main

`liken` is the default branch. It is `main` plus a short stack of
commits, in this order:

1. The bottom commits add the fork's own files and nothing else:
   this directory, `AGENTS.md`, `docker-bake.hcl`,
   `.github/workflows/liken.yaml`, and `.github/workflows/scan.yaml`.
2. Each commit above them is one change to Corrosion. A change with
   a pull request against upstream names it in its commit message. A
   liken-only change says so in its message.

Upstream's files are never edited on the bottom commits, so those
commits never conflict with a sync.

## The stack

This list is the whole state of the fork. Keep it current.

| commit | change | upstream |
|---|---|---|
| (bottom) | the fork's files: this directory, the workflows, `AGENTS.md` | never |
| c3a44759 | stream forwarders wait for events and disconnects instead of polling; adds `perf.stream_flush_timeout` | [superfly/corrosion#564](https://github.com/superfly/corrosion/pull/564), closed unmerged |
| 54369cc7 | adds `gossip.remove_down_after_secs` to configure how long gossip retains a down member and keeps sending it announcements; defaults to two days | [superfly/corrosion#573](https://github.com/superfly/corrosion/pull/573), closed unmerged |
| 66912148 | the buffered-change sweep clears every orphaned version at startup and on each five-minute tick, not one per tick; the tick is a backstop for clears that a running agent drops, which no event reports | liken only |
| 176df508 | the orphan sweep runs its chunks back to back; only the live clear keeps the two-second pause | liken only |
| 2dcc9ee2 | build-info and build-info-build move to 0.0.47, which builds against git2 0.21 for git2's Buf advisory | liken only |
| 9ead4169 | the SWIM sender runs until the runtime loop drops its channel, so the leave announcement goes out after SIGTERM | not sent |
| 56aca3be | a leaving agent gossips its down update to every member and waits up to five seconds for each to confirm with `TurnUndead`, instead of sleeping five seconds | not sent |
| cb351a3f | adds `gossip.restore_members`; when false, an agent deletes the members it stored instead of loading them at start, so a short-lived agent does not revive members that are gone | liken only |
| c137feda | cargo-platform moves to 0.3.3 in the lockfile, which needs Rust 1.91, older than the Rust that the image builds with | liken only |
| 285259cd | rustls, thin-vec, time, and rand move to patched releases in the lockfile; serde_with moves to 3.24, opentelemetry to 0.33 with tracing-opentelemetry 0.34, and rcgen to 0.14, which removes ring 0.16; the certificate generators port to the rcgen 0.14 API | liken only |
| 37b05694 | every crate in the lockfile moves to its newest semver-compatible release, including the advisory fixes in tokio, h2, anyhow, crossbeam-epoch, ctutils, and libz-sys | liken only |
| 8305efbb | zstd moves to 0.14 with zstd-safe 8, and circular-buffer to 2.0, for their advisories; the RTT window takes the renamed `FixedCircularBuffer` | liken only |
| 3e91c888 | corro-tpl renders a template with its result typed as `()`, because Rust 1.100 infers `!` for the untyped result of `rhai_tpl::Template::render` and every render fails | not sent |
| e623b7f2 | every crate in the lockfile moves to its newest semver-compatible release, among them hyper 1.13.0, h2 0.4.21, and zstd-sys 2.2.0, which bundles zstd 1.6.0 | liken only |
| b14d10a6 | `rust-toolchain.toml` names Rust 1.100.1, the toolchain of the release image, because the lockfile does not build on upstream's 1.89 | liken only |
| 1bb68109 | the fork carries quinn-plaintext 0.3.0 in `crates/quinn-plaintext`, which the workspace depends on by path; a malformed transport parameter refuses one connection, and a packet shorter than its tag is dropped, instead of panicking and poisoning the endpoint's mutex | liken only |
| c61e9005 | every rustls user, and quinn, pgwire, reqwest, and rcgen, moves from ring to aws-lc-rs; adds `tls.key_exchange_groups`, default `X25519MLKEM768,SECP256R1MLKEM768`; pins quinn-proto to exactly 0.11.19 for its private `__rustls-post-quantum-test` feature | liken only |
| 2859e952 | adds `tls.mode = "mutual"` and `tls.peer_uri_san`: each side verifies the peer's chain to `ca_file` and its URI SAN, with no IP or DNS name check, from one credential file | liken only |
| f666037a | a `tls.mode` agent watches its credential and CA directories with inotify and reloads them; it closes a connection whose peer the new CAs refuse, and each connection at its peer certificate's `notAfter` | liken only |
| 204f4e82 | TLS gossip uses the QUIC version 0x6c6b6e31 and plaintext keeps version 1, so both share a port; adds `tls.mode = "permissive"`, which accepts both and falls back to plaintext on Version Negotiation; an agent with `plaintext = true` and a `tls.mode` refuses to start | liken only |
| c3cbcdff | adds the gossip TLS metrics: certificate expiry, CAs, failed reloads, refused peers by reason, closed connections by reason, and connections by direction, mode, and key exchange group | liken only |
| 649941f6 | the workspace passes `cargo clippy --all-targets -- -D warnings` under Rust 1.100 | liken only |
| e4642c3c | a version that carries two changes at one seq, which cr-sqlite writes when a copy merges versions out of order, keeps both: the sync chunker reads every change at `last_seq` and splits only between seqs, and `__corro_buffered_changes` is keyed on the change, through an unnumbered migration | not sent |

The upstream column lists the pull request, `liken only` for a
change that serves only liken's use, or `not sent` for a universal
change with no pull request.

## Adding a change

Cut the branch for the change from `main`, not from `liken`, so a
pull request contains no commits from this fork:

    git checkout -b <slug> main
    # make the change, run the tests
    git push origin <slug>

If the change is universal, you can open a pull request from that
branch:

    gh pr create --repo superfly/corrosion --base main --head liken-sh:<slug>

Either way, put the same commit on the stack, list it in the table
above, and push:

    git checkout liken
    git cherry-pick <slug>
    git push origin liken

## Moving to a newer upstream

Sync `main`, then rebase the stack onto it. `make -C liken sync`
runs these four commands:

    git fetch upstream main
    git push origin upstream/main:main
    git rebase main liken
    git push --force-with-lease origin liken

A commit whose pull request upstream merged drops out of the stack
during the rebase. Remove its row from the table. A liken-only
commit stays until upstream makes it unnecessary.

The `liken` branch is the one branch in the liken organization that
rewrites its history, because a stack has to move. The clusters pin
images by digest, so a rewrite moves nothing that runs.

## Releasing

A pushed tag is a release. The tag names a version in liken's
calendar scheme, `2026.09.09-001`, and the workflow builds
`liken/Dockerfile` through `docker-bake.hcl` and pushes the image
under that tag and `:latest`. A push to `liken` builds a development image,
`2026.09.09-001-dev-002-abcdef01`, and pushes only that version.

    git tag 2026.09.09-001
    git push origin 2026.09.09-001

`make -C liken release` picks today's next serial and runs those two
commands. `make -C liken image` runs `docker buildx bake --load
corrosion` at the top of the repository, which builds the same image
on a workstation as `ghcr.io/liken-sh/corrosion:local`.

`docker-bake.hcl` holds the image's tags, platform, cache, and
attestations, and its OCI labels: `title`, `description`,
`documentation`, `url`, `licenses`, `vendor`, and, in CI, `source`,
`revision`, `version`, and `created`. The Dockerfile sets no label, so
a change to a label never invalidates a layer.

Each pushed image carries an SBOM and the build's provenance as
attestations in its index, and cosign signs the index digest keyless
as the `liken` workflow. The binary is built with `cargo auditable`,
so the SBOM lists every crate compiled into it. Verify the signature
and read the attestations of a digest with:

    image=ghcr.io/liken-sh/corrosion
    cosign verify "$image@$digest" \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com \
      --certificate-identity-regexp '^https://github\.com/liken-sh/corrosion/\.github/workflows/liken\.yaml@refs/(heads/liken|tags/[0-9]{4}\.[0-9]{2}\.[0-9]{2}-[0-9]{3})$'
    docker buildx imagetools inspect "$image@$digest" --format '{{ json .SBOM }}'
    docker buildx imagetools inspect "$image@$digest" --format '{{ json .Provenance }}'

The identity accepts only a run on the `liken` branch or at a
release tag, because the workflow pushes from no other ref.

## Vulnerability scans

The repository's Security tab reports the known vulnerabilities in
what the fork ships, from these sources:

- Dependabot reads `Cargo.lock` on the `liken` branch and matches
  each crate against the GitHub Advisory Database.
- After each push, `liken.yaml` calls `.github/workflows/scan.yaml`,
  which scans the image that the push published with Trivy and
  uploads the findings under the code scanning category
  `trivy/corrosion`. Trivy reads the records of the Debian packages
  that `liken/closure.sh` copied files from, and the crates that
  `cargo auditable` recorded in the binary. It reports only a vulnerability that has a fixed
  version.
- `scan.yaml` also runs on a timer, on every third day of the month,
  and scans the newest published image again. A vulnerability that
  a database records after a publish reaches the Security tab only
  at a later scan, and the databases publish no event that a
  workflow can subscribe to. `gh workflow run scan.yaml` scans at
  once, and `-f version=<version>` scans one version.
- CodeQL's default setup, which the repository's code scanning
  settings turn on, analyzes the Rust, Python, and Actions code of
  the `liken` branch.

The Trivy pin and the action pins follow the liken repository's
`ci/trivy.go` and `ci/actions.go`.

## The build

`liken/Dockerfile` compiles in three stages with cargo-chef, so the
registry cache at `ghcr.io/liken-sh/corrosion:buildcache` keeps the
compiled dependencies between runs. A commit that touches only the
workspace's own crates compiles those crates and nothing else. A
change to `Cargo.lock` or a manifest compiles the dependencies once
more, and the next run keeps that too. The `image` job of `liken.yaml`
builds the image while the `test` job runs, and pushes it by its digest,
with no tag. The `release` job waits for both, then tags that image and
signs it. When a test fails, the image stays in the registry with no
tag.

The image is built from `scratch`, and a fourth stage runs
`liken/closure.sh` to copy in the part of Debian that the binary
loads. Corrosion embeds a prebuilt cr-sqlite shared object and loads
it at run time, and that object needs glibc and libgcc. A static musl
binary could not load it. So the image contains glibc's loader,
`libc`, `libm`, and `libgcc_s`, the dpkg records of `libc6`,
`libgcc-s1`, and `base-files` that a scanner reads, and their
copyright files. Corrosion writes the cr-sqlite object to a new
directory under `/tmp` on each start, so the script also creates
`/tmp`.

A consumer pins the image by digest, and the digest moves only when
the consumer chooses to move it. So a Corrosion change reaches a
cluster in two releases: one here, then one in the operator that
references the new digest.

## Tests

The `test` job of `liken.yaml` runs the workspace's tests with
upstream's nextest profile `ci` on each push, and the release waits
for it. Upstream's CI tests upstream's commits and the pull requests
that the fork sends, so this job is the only CI of a liken-only commit.
Run the same tests on a workstation with:

    cargo nextest run --profile ci --workspace

`liken/interop.sh` starts an older agent beside a newer one in
plaintext and in the permissive mode, and passes when they replicate
each other's rows. Run it with the older and the newer binary before a
release that changes how agents connect.

## Gossip over mutual TLS

liken's library-operator gives each catalog and progress agent a
certificate from Kubernetes, and the agent reads these settings from
its environment:

- `GOSSIP__TLS__MODE` is `permissive` or `mutual`, with
  `GOSSIP__PLAINTEXT=false`. An agent that sets both
  `GOSSIP__PLAINTEXT=true` and a mode refuses to start. In a mode, the agent presents one
  credential as its server and its client certificate, and accepts a
  peer only when the peer's certificate chains to a CA in `ca_file` and
  has the URI SAN in `GOSSIP__TLS__PEER_URI_SAN`. It checks no IP and no
  DNS name, because agents dial each other by IP.
- `GOSSIP__TLS__CERT_FILE` and `GOSSIP__TLS__KEY_FILE` can name the
  same file, which is how the kubelet writes a pod's credential.
- `GOSSIP__TLS__KEY_EXCHANGE_GROUPS` is a comma-separated list, and its
  default is `X25519MLKEM768,SECP256R1MLKEM768`.

TLS gossip uses the QUIC version `0x6c6b6e31`, and plaintext keeps
version 1, so a cluster can move between them on one port. The
`permissive` mode accepts both, and dials plaintext when a peer answers
its TLS dial with Version Negotiation. The `mutual` mode accepts TLS
alone. The agent reloads its files when the kubelet replaces them, and
reports its metrics under `corro.gossip.tls.` and
`corro.gossip.connections`.

The fork carries a copy of quinn-plaintext 0.3.0 in
`crates/quinn-plaintext`, because the release on crates.io panics on a
malformed transport parameter or a packet shorter than its tag, and
any peer can send either one. Its repository has not changed since
2025-08-27.

## Upstream's workflows

Upstream's workflows stay in the tree so that a sync never
conflicts, and they are disabled in this repository's Actions
settings. `liken.yaml` and `scan.yaml` are the only workflows that
run here. A sync that brings a new upstream workflow needs one more
`gh workflow disable`.

## Dropping back to upstream

Every consumer can point at an image built from `main`, which is
upstream with no stack, with one edit to its Dockerfile. Do that
first when a bug looks like it could be ours.
