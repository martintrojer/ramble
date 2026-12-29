# Installing ramble

Prebuilt binaries are published for macOS (Apple silicon) and Linux (`x86_64`, `aarch64`).

## Homebrew (macOS and Linux)

```sh
brew install martintrojer/tap/ramble
```

## Debian 12+ and Ubuntu 22.04+ (APT)

```sh
curl -fsSL https://martintrojer.github.io/apt/martintrojer.gpg | sudo tee /usr/share/keyrings/martintrojer.gpg >/dev/null
cat <<'EOF' | sudo tee /etc/apt/sources.list.d/martintrojer.sources >/dev/null
Types: deb
URIs: https://martintrojer.github.io/apt
Suites: stable
Components: main
Signed-By: /usr/share/keyrings/martintrojer.gpg
EOF
sudo apt update && sudo apt install ramble
```

Individual `.deb` packages are also attached to each [GitHub release](https://github.com/martintrojer/ramble/releases).

## Fedora and EPEL 9/10 (Copr)

```sh
sudo dnf copr enable martintrojer/ramble
sudo dnf install ramble
```

EPEL 9 uses the static musl build automatically (glibc 2.34); Fedora and EPEL 10 use the glibc build.

## Arch Linux (Pacman)

Signed binary packages (`x86_64` and `aarch64`), compatible with `pacman`, `paru`, and `yay`:

```sh
curl -fsSL https://martintrojer.github.io/arch/martintrojer.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 93E2ECB818B105C553936FE2D588210C663CD427
cat <<'EOF' | sudo tee -a /etc/pacman.conf >/dev/null

[martintrojer]
Server = https://martintrojer.github.io/arch/$arch
EOF
sudo pacman -Syu ramble
```

## mise

```sh
mise use -g github:martintrojer/ramble
```

On Linux with glibc older than 2.35 (EL9, Debian 11) or musl hosts, use the static build:

```sh
mise use -g "github:martintrojer/ramble[matching=musl]"
```

## Nix (Linux and macOS)

Use `github:martintrojer/ramble/vVERSION` to pin a release:

```sh
nix profile install github:martintrojer/ramble
```

`flake.nix` provides `ramble`, `ramble-debug`, an overlay (`overlays.default`), and a dev shell (`nix develop`).

## Cargo (from source)

From [crates.io](https://crates.io/crates/ramble) (requires Rust 1.90+):

```sh
cargo install --locked ramble
```

From a local checkout:

```sh
cargo install --path . --bin ramble
```

## Release tarballs

Prebuilt `.tar.gz` archives (`gnu`, static `musl`, and `aarch64-apple-darwin`) with `SHA256SUMS` are on the [releases page](https://github.com/martintrojer/ramble/releases).
