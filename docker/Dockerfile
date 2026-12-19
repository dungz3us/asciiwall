# Dev image for asciiwall. Same Ubuntu release as the host, so binaries
# built here run directly on the host.
FROM ubuntu:26.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl pkg-config git \
        ffmpeg \
        libwayland-dev libxkbcommon-dev libvulkan-dev \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup \
    PATH=/opt/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | CARGO_HOME=/opt/cargo sh -s -- -y --profile minimal \
          --component rustfmt,clippy \
    && chmod -R a+rwX /opt/rustup /opt/cargo

WORKDIR /work
CMD ["bash"]
