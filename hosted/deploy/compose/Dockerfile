FROM ubuntu:24.04

LABEL org.zenith-relay.hosted.text-api=true

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        acl ca-certificates caddy curl libssl3t64 libzstd1 openssl postgresql-client-16 python3 util-linux \
    && install -m 0755 /usr/bin/caddy /usr/local/bin/caddy \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/relay
COPY server/ server/
COPY web/ web/
COPY deploy/ deploy/
COPY LICENSE release.json ./
RUN chmod -R a+rX /opt/relay && chmod 0555 server/zenith-relay-hosted
ENV PYTHONDONTWRITEBYTECODE=1
USER 10001:10001
ENTRYPOINT ["/opt/relay/server/zenith-relay-hosted"]
