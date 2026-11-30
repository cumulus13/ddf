# syntax=docker/dockerfile:1
FROM rust:1-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
RUN useradd -m ddf
COPY --from=build /src/target/release/ddf /usr/local/bin/ddf
USER ddf
WORKDIR /work
ENTRYPOINT ["ddf"]
