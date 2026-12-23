FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    bash bc binutils build-essential bzip2 ca-certificates cpio diffutils file findutils \
    git gzip libncurses-dev openssl patch perl python3 rsync sed tar unzip wget which xz-utils \
 && rm -rf /var/lib/apt/lists/*
