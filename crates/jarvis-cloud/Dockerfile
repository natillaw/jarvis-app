# Construir desde la raíz del repositorio:  docker build -f crates/jarvis-cloud/Dockerfile -t jarvis-cloud .
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p jarvis-cloud

FROM debian:bookworm-slim
# tzdata: sin él el contenedor vive en UTC y «a las 8:30» o el resumen matutino salen a la hora equivocada (define TZ).
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl tzdata && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home jarvis \
    && mkdir /data && chown jarvis /data
COPY --from=build /src/target/release/jarvis-cloud /usr/local/bin/jarvis-cloud
USER jarvis
ENV PORT=3000 JARVIS_DATA_DIR=/data TZ=UTC
VOLUME /data
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1
CMD ["jarvis-cloud"]
