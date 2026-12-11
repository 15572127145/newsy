FROM rust:1.100-slim-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential cmake perl pkg-config libsqlite3-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY src ./src
COPY briefing.example.toml ./
RUN cargo build --release --locked

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin newsy \
    && mkdir -p /data \
    && chown -R newsy:newsy /data

COPY --from=builder /src/target/release/newsy /usr/local/bin/newsy
COPY --from=builder /src/briefing.example.toml /usr/local/share/newsy/briefing.example.toml

ENV NEWSY_HOME=/data
VOLUME ["/data"]
USER newsy
ENTRYPOINT ["newsy"]
CMD ["run"]
