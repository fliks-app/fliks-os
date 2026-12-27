FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
# What one image needs besides: board/<image>/container
ARG EXTRA=
RUN apt-get update && apt-get install -y --no-install-recommends \
    bash bc binutils build-essential bzip2 ca-certificates cmake cpio diffutils file findutils \
    git gzip libncurses-dev lzip openssl patch perl python3 rsync sed tar unzip wget which xz-utils $EXTRA \
 && rm -rf /var/lib/apt/lists/*
