# Build context: the repository root.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p sfu

FROM debian:bookworm-slim
COPY --from=build /src/target/release/sfu /usr/local/bin/sfu
ENTRYPOINT ["sfu", "--config", "/data/sfu.toml"]
