# Build:  docker build -t seeagents-relay relay/
# Run:    docker run -p 8080:8080 -v relay-data:/data -v "$PWD/web/dist:/web:ro" seeagents-relay --static-dir /web
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked --bin seeagents-relay && mkdir -p /data

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/seeagents-relay /usr/local/bin/seeagents-relay
# Optional: copy the built phone web app and pass --static-dir /web
# COPY web-dist /web
# The data folder must belong to the nonroot user (a new named volume copies this ownership).
COPY --from=build --chown=nonroot:nonroot /data /data
ENV RELAY_LISTEN=0.0.0.0:8080 \
    RELAY_DATA_DIR=/data
VOLUME ["/data"]
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/seeagents-relay"]
