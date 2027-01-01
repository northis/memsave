# memsave web server image: a static binary and the PWA shell, no Python.
# trixie (glibc 2.41) is required: the ONNX Runtime binary that fastembed links
# against needs glibc 2.38+, which bookworm (2.36) does not have.
FROM rust:1-trixie AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
ARG MEMSAVE_COMMIT=""
ARG MEMSAVE_REPO=""
ENV MEMSAVE_COMMIT=${MEMSAVE_COMMIT} \
    MEMSAVE_REPO=${MEMSAVE_REPO}
RUN cargo build --release -p memsave-server

FROM debian:trixie-slim

# The image only needs a trust store: rustls reads the system one.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

ARG MEMSAVE_COMMIT=""
ARG MEMSAVE_VERSION=""
ARG MEMSAVE_COMMIT_DATE=""
ARG MEMSAVE_CREATED=""
ENV MEMSAVE_COMMIT=${MEMSAVE_COMMIT} \
    MEMSAVE_VERSION=${MEMSAVE_VERSION} \
    MEMSAVE_COMMIT_DATE=${MEMSAVE_COMMIT_DATE} \
    MEMSAVE_CREATED=${MEMSAVE_CREATED} \
    MEMSAVE_DATA_DIR=/data \
    HOST=0.0.0.0 \
    PORT=8780

WORKDIR /app
COPY --from=builder /src/target/release/memsave-server /app/memsave-server
COPY static /app/static

RUN mkdir -p /data
EXPOSE 8780

HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \
    CMD /app/memsave-server --healthcheck >/dev/null 2>&1 || exit 1

STOPSIGNAL SIGTERM
CMD ["/app/memsave-server"]
