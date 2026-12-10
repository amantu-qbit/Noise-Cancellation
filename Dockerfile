# quelld, the Quell noise cancellation server, in a minimal image.
#
#   docker build -t quelld .
#   docker run --rm -p 8080:8080 quelld
#
# Settings are flags or QUELL_* environment variables; see `quelld --help`.
# Change the listen address with -e QUELL_LISTEN=..., not with --listen: the
# health check runs on its own and sees the environment only.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p quell-server -p quell-cli

# glibc and nothing else: no shell, no package manager, not root.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/quelld /src/target/release/quell /usr/local/bin/
ENV QUELL_LISTEN=0.0.0.0:8080
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=2s CMD ["/usr/local/bin/quelld", "--check"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/quelld"]
