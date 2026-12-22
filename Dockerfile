FROM rust:1-trixie AS build
WORKDIR /whipsaw
COPY . .
RUN cargo build --release --locked

FROM debian:trixie-slim
ARG optical_gid
ARG uid=1000

RUN apt-get update && apt-get install --no-install-recommends -y \
    ca-certificates \
    cd-paranoia \
    cdrdao \
    eject \
    ffmpeg \
    && rm -rf /var/lib/apt/lists/*

# add user (+ group workaround for ArchLinux)
RUN useradd -m worker --uid ${uid} -G cdrom \
    && if [ -n "${optical_gid}" ]; then groupadd -f -g "${optical_gid}" optical \
    && usermod -a -G "${optical_gid}" worker; fi \
    && mkdir -p /output /home/worker/.config/whipsaw \
    && chown worker: /output /home/worker/.config/whipsaw
VOLUME ["/home/worker/.config/whipsaw", "/output"]

COPY --from=build /whipsaw/target/release/whipsaw /usr/local/bin/
RUN whipsaw -v

ENV LC_ALL=C.UTF-8

USER worker
WORKDIR /output
ENTRYPOINT ["whipsaw"]
