# Contributing

Reports, ideas and changes are welcome, in
[issues](https://github.com/amantu-qbit/Noise-Cancellation/issues) and pull
requests. If something sounds wrong, a recording says more than any
description; please only attach voices whose owners agree.

## What is where

| Path                  | What it is                                                                       |
| --------------------- | -------------------------------------------------------------------------------- |
| `crates/quell`        | The engine: transforms, both models, echo, streams, WAV and PCM. No dependencies |
| `crates/quell-cli`    | The `quell` command                                                              |
| `crates/quell-server` | `quelld` and `quell-loadtest`                                                    |
| `crates/quell-ffi`    | The C interface                                                                  |
| `apps`                | The desktop app, a [workspace of its own](apps/README.md)                        |
| `training`            | How the network was trained, in Python and C                                     |
| `docs`, `examples`    | What you are reading, and a client for the server                                |
| `packaging`           | What a release is made with                                                      |

## Tests

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

The tests include the server from end to end over real sockets, a check that
processing never allocates, a C program built against the header, every Rust
example of the documentation, and a comparison of the network with what PyTorch
computes. CI runs them on Linux, Windows and macOS for every push.

Two more configurations are worth running after a change of the SIMD code: the
fallback without intrinsics, and ARM under emulation.

```bash
RUSTFLAGS="--cfg quell_scalar" cargo test -p quell
```

```bash
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER="qemu-aarch64 -L /usr/aarch64-linux-gnu" cargo test -p quell --target aarch64-unknown-linux-gnu
```

A change of how something sounds needs numbers.
[`training/README.md`](training/README.md) says how the [published
ones](docs/quality.md) were made.

## Releases

1. Give `Cargo.toml` and `apps/Cargo.toml` the new version, and `CHANGELOG.md`
   a section `## 1.2.3 (date)`. `packaging/version.sh` checks that they agree.
2. Bring that to `main`, and wait for CI.
3. On GitHub open **Actions**, **Release**, **Run workflow**, choose `main`,
   tick **Publish** and start it.

The [release workflow](.github/workflows/release.yml) then builds the
installers, the programs and the container image, tries each installer on the
systems that it is for, and only then sets the tag and publishes everything,
with checksums and a proof of where it was built. If a build or a trial fails,
nothing is published. Without the tick it does all of it except publishing.

Pushing a tag such as `v1.2.3` does the same as the tick.
