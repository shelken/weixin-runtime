# Stage 1: Build wx CLI, weixin-gateway (HTTP/HTTPS proxy + MCP + /skill), and libptracer_any.so
FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential cmake perl pkg-config && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /src

# Build wx-cli (SQLCipher DB decryptor + history CLI/daemon)
COPY wx-cli/Cargo.toml wx-cli/Cargo.lock ./wx-cli/
COPY wx-cli/src ./wx-cli/src
RUN cargo build --release --manifest-path wx-cli/Cargo.toml

# Build weixin-gateway (unified Web Basic Auth proxy + /mcp Bearer + /skill public)
COPY skills ./skills
COPY gateway/Cargo.toml gateway/Cargo.lock ./gateway/
COPY gateway/src ./gateway/src
RUN cargo build --release --manifest-path gateway/Cargo.toml

# Build tiny LD_PRELOAD helper for same-UID /proc/<pid>/mem scanning under Yama ptrace_scope=1
COPY csrc/ptracer_any.c ./csrc/ptracer_any.c
RUN gcc -shared -fPIC -O2 csrc/ptracer_any.c -o /tmp/libptracer_any.so -ldl

# Stage 2: Unified WeChat Selkies + wx CLI + MCP runtime
FROM ghcr.io/selkies-project/selkies/base:main-ubuntu26.04@sha256:25c3b941fe56b6f689c83c7e26334affa742e68ae2e3b9a0a34437d8048b9867

USER 0
SHELL ["/bin/sh", "-c"]
WORKDIR /tmp

LABEL org.opencontainers.image.title="WeChat Runtime"
LABEL org.opencontainers.image.description="Unified WeChat Linux desktop (Selkies WebRTC + Pelorus) and local history CLI/MCP (wx-cli) in a single container"
LABEL org.opencontainers.image.source="https://github.com/shelken/weixin-runtime"
LABEL org.opencontainers.image.documentation="https://github.com/shelken/weixin-runtime#readme"
LABEL org.opencontainers.image.licenses="MIT"

ARG TARGETPLATFORM
ARG BUILDPLATFORM
ARG INSTALL_QQ=false
ARG INSTALL_PCMANFM=true
RUN echo "Building weixin-runtime on $BUILDPLATFORM, targeting $TARGETPLATFORM"

RUN apt-get update && apt-get install -y --no-install-recommends \
        fonts-noto-cjk python3-gi gir1.2-atspi-2.0 at-spi2-core inotify-tools xterm locales \
        libatk1.0-0t64 libatk-bridge2.0-0t64 && \
    localedef -i zh_CN -f UTF-8 zh_CN.UTF-8 && \
    if [ "$INSTALL_PCMANFM" = "true" ]; then apt-get install -y --no-install-recommends pcmanfm; fi

# Install official WeChat Linux package
ARG WECHAT_AMD64_URL="https://dldir1v6.qq.com/weixin/Universal/Linux/WeChatLinux_x86_64.deb"
ARG WECHAT_ARM64_URL="https://dldir1v6.qq.com/weixin/Universal/Linux/WeChatLinux_arm64.deb"
ARG WECHAT_AMD64_SHA256
ARG WECHAT_ARM64_SHA256
RUN ARCH="${TARGETPLATFORM}"; \
    if [ -z "$ARCH" ]; then \
        case "$(uname -m)" in \
            x86_64|amd64) ARCH="linux/amd64" ;; \
            aarch64|arm64) ARCH="linux/arm64" ;; \
        esac; \
    fi && \
    case "$ARCH" in \
    "linux/amd64") \
        WECHAT_URL="$WECHAT_AMD64_URL"; \
        WECHAT_SHA256="$WECHAT_AMD64_SHA256"; \
        WECHAT_ARCH="x86_64" ;; \
    "linux/arm64") \
        WECHAT_URL="$WECHAT_ARM64_URL"; \
        WECHAT_SHA256="$WECHAT_ARM64_SHA256"; \
        WECHAT_ARCH="arm64" ;; \
    *) \
        echo "Unsupported platform: $ARCH" >&2; \
        exit 1 ;; \
    esac && \
    echo "Downloading WeChat for $WECHAT_ARCH..." && \
    curl -fsSL --connect-timeout 30 --max-time 600 --retry 3 --retry-delay 10 --retry-connrefused -o wechat.deb "$WECHAT_URL" && \
    if [ -n "$WECHAT_SHA256" ]; then echo "$WECHAT_SHA256  wechat.deb" | sha256sum -c -; fi && \
    (dpkg -i wechat.deb || (apt-get update && apt-get install -f -y && dpkg -i wechat.deb)) && \
    mv /opt/wechat/RadiumWMPF/runtime/WeChatAppEx /opt/wechat/RadiumWMPF/runtime/WeChatAppEx.bin && \
    rm -f wechat.deb

# Optional QQ installation
ARG QQ_AMD64_URL="https://qqdl.gtimg.cn/qqfile/QQNT/9.9.33/release/c97651b2/QQ_3.2.32_260730_amd64_01.deb"
ARG QQ_ARM64_URL="https://qqdl.gtimg.cn/qqfile/QQNT/9.9.33/release/c97651b2/QQ_3.2.32_260730_arm64_01.deb"
ARG QQ_AMD64_SHA256=81ae2b8542ef5311fc72ecf53c9a523923c834569c7b0da52e0bf4360b9cb5f9
ARG QQ_ARM64_SHA256=ecc02e27b0ae55aba721f0671d44a919c26643456674a1857a2d0cde806e0d7e
RUN if [ "$INSTALL_QQ" = "true" ]; then \
        ARCH="${TARGETPLATFORM}"; \
        if [ -z "$ARCH" ]; then \
            case "$(uname -m)" in \
                x86_64|amd64) ARCH="linux/amd64" ;; \
                aarch64|arm64) ARCH="linux/arm64" ;; \
            esac; \
        fi && \
        case "$ARCH" in \
        "linux/amd64") \
            QQ_URL="$QQ_AMD64_URL"; \
            QQ_SHA256="$QQ_AMD64_SHA256" ;; \
        "linux/arm64") \
            QQ_URL="$QQ_ARM64_URL"; \
            QQ_SHA256="$QQ_ARM64_SHA256" ;; \
        *) \
            echo "Unsupported platform: $ARCH" >&2; \
            exit 1 ;; \
        esac && \
        (curl -fsSL --connect-timeout 30 --max-time 600 --retry 3 -o qq.deb "$QQ_URL" || \
         { test -n "$QQ_SHA256" && curl -fsSL --retry 3 -o qq.deb \
           "https://github.com/Rodert/qq-versions/releases/download/qq-packages-20260730-8b1562d3/${QQ_URL##*/}"; }) && \
        if [ -n "$QQ_SHA256" ]; then echo "$QQ_SHA256  qq.deb" | sha256sum -c -; fi && \
        (dpkg -i qq.deb || (apt-get update && apt-get install -f -y && dpkg -i qq.deb)) && \
        rm -f qq.deb; \
    fi

# Install compiled wx CLI, weixin-gateway, libptracer_any.so, and public SKILL.md
COPY --from=builder /src/wx-cli/target/release/wx /usr/local/bin/wx
COPY --from=builder /src/gateway/target/release/weixin-gateway /usr/local/bin/weixin-gateway
COPY --from=builder /tmp/libptracer_any.so /usr/local/lib/libptracer_any.so
COPY skills/weixin-runtime/SKILL.md /etc/weixin-runtime/SKILL.md

ENV TITLE="WeChat-Runtime"
ENV TZ="Asia/Shanghai"
ENV LANG="zh_CN.UTF-8" LANGUAGE="zh_CN:zh" LC_ALL="zh_CN.UTF-8"
ENV AUTO_START_WECHAT="true"
ENV AUTO_START_QQ="false"
ENV ENABLE_WECHAT_NIGHTLY_RESTART="false"
ENV WECHAT_NIGHTLY_STOP_TIME="23:30"
ENV WECHAT_NIGHTLY_START_TIME="01:30"
ENV ENABLE_WECHAT_AUTO_LOGIN="true"
ENV AUTO_LOGIN_DELAY="3"

ENV HOME=/config \
    SELKIES_WM=true \
    SELKIES_DESKTOP=true \
    SELKIES_WM_MAXIMIZE=false \
    SELKIES_PELORUS=true \
    SELKIES_PORT="" \
    SELKIES_ENABLE_HTTPS=false \
    SELKIES_HTTPS_PORT="" \
    SELKIES_INTERNAL_PORT="18080" \
    SELKIES_FILE_TRANSFERS="upload,download" \
    SELKIES_FILE_MANAGER_PATH="/config/files" \
    FILE_MANAGER_PATH="/config/files" \
    TOKEN_FILE="/config/token" \
    QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 \
    GATEWAY_DISABLE_BASIC_AUTH="false" \
    DISPLAY_SIZEW="1920" \
    DISPLAY_SIZEH="1080" \
    SELKIES_FRAMERATE="" \
    SELKIES_VIDEO_BITRATE="" \
    SELKIES_EXTRA_ARGS="" \
    SELKIES_UI_ICON=/usr/share/icons/hicolor/512x512/apps/wechat.png \
    SKILL_FILE=/etc/weixin-runtime/SKILL.md

RUN mkdir -p /etc/xdg/openbox /config /etc/weixin-runtime && \
    chown ubuntu:ubuntu /config && \
    usermod -d /config ubuntu && \
    rm -rf /var/lib/apt/lists/*

COPY --chown=1000:1000 root/ /
COPY --chown=1000:1000 root/defaults/autostart /etc/xdg/openbox/autostart
RUN chmod +x /wechat-container-start \
             /etc/selkies-entrypoint.sh \
             /etc/service/weixin-gateway/run \
             /opt/wechat/RadiumWMPF/runtime/WeChatAppEx \
             /scripts/start.sh \
             /scripts/refresh-menu.sh \
             /scripts/wechat/*.sh \
             /scripts/wechat/*.py \
             /scripts/qq/*.sh && \
    chown -R ubuntu:ubuntu /etc/service

WORKDIR /config
EXPOSE 3000 3001
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \
    CMD prefix="${SELKIES_SUBFOLDER:-${SUBFOLDER:-/}}"; prefix="${prefix#/}"; prefix="${prefix%/}"; \
        curl -fs -o /dev/null "http://127.0.0.1:${SELKIES_INTERNAL_PORT:-18080}${prefix:+/${prefix}}/api/health" && \
        curl -fs -o /dev/null "http://127.0.0.1:${GATEWAY_HTTP_PORT:-${SELKIES_PORT:-${CUSTOM_PORT:-3000}}}${prefix:+/${prefix}}/skill"
ENTRYPOINT ["/wechat-container-start"]
