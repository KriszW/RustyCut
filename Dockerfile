# The complete server: API, live collaboration, rendering and the web interface.

FROM rust:1-slim-trixie AS build
ARG TARGETARCH
ARG TRUNK_VERSION=0.22.3
RUN apt-get update && apt-get install -y --no-install-recommends curl xz-utils \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add wasm32-unknown-unknown
RUN set -eux; \
    case "$TARGETARCH" in amd64) arch=x86_64 ;; arm64) arch=aarch64 ;; esac; \
    curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v$TRUNK_VERSION/trunk-$arch-unknown-linux-musl.tar.gz" \
        | tar -xz -C /usr/local/bin
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY third_party third_party
COPY design-system design-system
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p rustycut-cli \
    && cp target/release/rustycut /usr/local/bin/ \
    && cd crates/rustycut-ui && trunk build --release --locked --dist /web \
    && gzip -9 --keep /web/*.wasm /web/*.js /web/*.css

# Speech recognition for captions. It picks the fastest code for the processor when it starts.
FROM debian:trixie-slim AS whisper
ARG WHISPER_VERSION=v1.9.6
ARG WHISPER_COMMIT=96ec4d9823e9d0211944172da35f9f29134af990
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates cmake g++ git make
RUN set -eux; \
    git clone --quiet --depth 1 --branch "$WHISPER_VERSION" https://github.com/ggml-org/whisper.cpp /src; \
    cd /src; \
    test "$(git rev-parse HEAD)" = "$WHISPER_COMMIT"; \
    cmake -B build -DCMAKE_BUILD_TYPE=Release -DGGML_BACKEND_DL=ON -DGGML_CPU_ALL_VARIANTS=ON \
        -DGGML_NATIVE=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF \
        -DCMAKE_BUILD_WITH_INSTALL_RPATH=ON '-DCMAKE_INSTALL_RPATH=$ORIGIN'; \
    cmake --build build --parallel "$(nproc)" --target whisper-cli; \
    mkdir /whisper; \
    find build \( -name whisper-cli -o -name '*.so*' \) \( -type f -o -type l \) \
        -exec cp --no-dereference {} /whisper \;; \
    /whisper/whisper-cli --help > /dev/null

FROM python:3.14-slim-trixie
# The fonts are for writing systems that the built-in ones do not cover.
RUN apt-get update && apt-get install -y --no-install-recommends \
        ffmpeg fonts-noto-core fonts-noto-cjk libgomp1 tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 1000 --create-home rustycut \
    && install -d -o rustycut -g rustycut /data
COPY --from=whisper /whisper /opt/whisper
COPY backend /app
RUN pip install --no-cache-dir /app
COPY --from=build /usr/local/bin/rustycut /usr/local/bin/
COPY --from=build /web /web
ENV RUSTYCUT_DATA_DIR=/data RUSTYCUT_WEB_DIR=/web PYTHONUNBUFFERED=1 \
    RUSTYCUT_WHISPER_CLI=/opt/whisper/whisper-cli
USER rustycut
VOLUME /data
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s \
    CMD ["python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8000/api/server', timeout=4)"]
ENTRYPOINT ["tini", "--"]
# One process only: every project has a single actor, and actors live in this process.
CMD ["uvicorn", "--factory", "rustycut_server.main:create_app", "--host", "0.0.0.0", "--port", "8000"]
