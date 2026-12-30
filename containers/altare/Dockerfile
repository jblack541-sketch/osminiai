# syntax=docker/dockerfile:1
# OSminiAI container for Altare Docker Apps (linux/amd64) and other Docker hosts
# (multi-arch: linux/amd64 and linux/arm64).
#
# Build (CI builds both arches): docker buildx build --platform linux/amd64,linux/arm64 -f containers/altare/Dockerfile .
# The image holds the OSminiAI program built from this source, the bundled
# OSminiBrowser and VROOOM (downloaded from the pinned runtime release and
# checked against pinned SHA-256 values), the Tailscale helper, and the
# free-ai-stack Python environment. Data lives on the /data volume.

FROM ubuntu:24.04 AS build
ARG TARGETARCH
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl unzip xz-utils build-essential pkg-config git && rm -rf /var/lib/apt/lists/*
# Rust and Go toolchains
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable
ARG GO_VERSION=1.27.4
RUN case "$TARGETARCH" in amd64) GA=amd64 ;; arm64) GA=arm64 ;; *) echo unsupported; exit 1 ;; esac && \
    curl -fsSL "https://go.dev/dl/go${GO_VERSION}.linux-${GA}.tar.gz" -o /tmp/go.tgz && tar -C /usr/local -xzf /tmp/go.tgz
ENV PATH=/root/.cargo/bin:/usr/local/go/bin:$PATH GOTOOLCHAIN=auto
WORKDIR /src
COPY . /src
RUN cargo build --release --locked
RUN case "$TARGETARCH" in amd64) GA=amd64 ;; arm64) GA=arm64 ;; esac && \
    cd tailnet && CGO_ENABLED=0 GOOS=linux GOARCH=$GA go build -trimpath -ldflags "-s -w" -o /src/osminiai-tailnet ./helper

# Pinned browser and VROOOM runtimes, checksum verified.
FROM ubuntu:24.04 AS runtime
ARG TARGETARCH
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl unzip && rm -rf /var/lib/apt/lists/*
ARG RUNTIME_BASE_URL=https://github.com/jblack541-sketch/osminiai/releases/download/osminibrowser-runtime-2026-12-28
RUN set -eu; cd /tmp; \
  RT=$TARGETARCH; [ "$RT" = amd64 ] && RT=x86_64; \
  case "$TARGETARCH" in \
    amd64) B=cfe8058338b74ab19228c5c9f55aaa1844c2644dc1ecf3e1aa79ff1dbff6349e; V=0084d4208d8449df4e1ea243f556e736aa30b849ddd1a071eb901dcd7037f4d1 ;; \
    arm64) B=0ef90175ac0175c91ea4a79d06a0d6f6158cb9ad726c0c1e84330050187bd438; V=84199aadcf0bd62eb3c8625c217eb61e2ffc099438497aeec2378ec51a74ad78 ;; \
    *) echo unsupported arch; exit 1 ;; esac; \
  curl -fsSL --retry 3 "$RUNTIME_BASE_URL/osminibrowser-linux-${RT}.zip" -o b.zip; echo "$B  b.zip" | sha256sum -c -; \
  curl -fsSL --retry 3 "$RUNTIME_BASE_URL/vrooom-linux-${RT}.zip" -o v.zip; echo "$V  v.zip" | sha256sum -c -; \
  mkdir -p /rt/osminibrowser /rt/vrooom; unzip -q b.zip -d /rt/osminibrowser; unzip -q v.zip -d /rt/vrooom; \
  chmod +x /rt/osminibrowser/headless_shell || true; \
  if [ -f /rt/vrooom/libvulkan_vrooom.stripped.so ]; then mv /rt/vrooom/libvulkan_vrooom.stripped.so /rt/vrooom/libvulkan_vrooom.so; fi; \
  ls -la /rt/osminibrowser /rt/vrooom

FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl python3 python3-venv python3-pip tini procps iproute2 \
    libwayland-client0 libxcb1 libxcb-shm0 libvulkan1 libnss3 libnspr4 libatk1.0-0t64 libatk-bridge2.0-0t64 \
    libcups2t64 libdrm2 libgbm1 libasound2t64 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 libxkbcommon0 \
    libatspi2.0-0t64 libdbus-1-3 fonts-liberation \
  && rm -rf /var/lib/apt/lists/*
RUN python3 -m venv /opt/osminiai/venv && /opt/osminiai/venv/bin/pip install --no-cache-dir --upgrade pip >/dev/null \
  && /opt/osminiai/venv/bin/pip install --no-cache-dir "litellm[proxy]" PyYAML >/dev/null
COPY --from=build /src/target/release/osminiai /opt/osminiai/bin/osminiai
COPY --from=build /src/osminiai-tailnet /opt/osminiai/bin/osminiai-tailnet
COPY --from=runtime /rt/osminibrowser /opt/osminiai/bin/osminibrowser
COPY --from=runtime /rt/vrooom /opt/osminiai/bin/vrooom
COPY skills /opt/osminiai/bin/skills
COPY free-ai-stack /opt/osminiai/free-ai-stack
COPY docs /opt/osminiai/docs
COPY containers/altare/supervise.py /opt/osminiai/supervise.py
RUN rm -f /opt/osminiai/free-ai-stack/.env && chmod 755 /opt/osminiai/bin/osminiai /opt/osminiai/bin/osminiai-tailnet \
  && /opt/osminiai/bin/osminiai --version && sha256sum /opt/osminiai/bin/osminiai > /opt/osminiai/bin/osminiai.sha256 \
  && useradd -m -u 10001 osminiai && mkdir -p /data && chown osminiai /data
ENV OSMINIAI_APP=/opt/osminiai OSMINIAI_DATA=/data PATH=/opt/osminiai/bin:$PATH
# Altare replaces files outside the data folder on redeploy; keep everything important in /data.
VOLUME ["/data"]
EXPOSE 8080
# Runs as root so the /data volume is writable whoever owns it (Altare mounts it).
ENTRYPOINT ["/usr/bin/tini", "--", "/opt/osminiai/venv/bin/python", "/opt/osminiai/supervise.py"]
