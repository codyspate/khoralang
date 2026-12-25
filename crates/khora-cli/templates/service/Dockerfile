FROM alpine:3.24 AS build
RUN apk add --no-cache ca-certificates clang curl lld
WORKDIR /src

# The toolchain khora.toml pins, in a layer of its own so that a change to the source keeps it.
COPY khora.toml .
RUN version=$(sed -n '/^\[toolchain\]/,/^version/s/^version = "\(.*\)"$/\1/p' khora.toml) \
    && curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh -o /tmp/install.sh \
    && sh /tmp/install.sh --version "$version" --to /opt/khora --no-modify-path
ENV PATH="/opt/khora/bin:${PATH}"

COPY . .
RUN khora build . --release --out /out/my_service

# On Alpine a build is one static file, so the image needs nothing else.
FROM scratch
# For calls to other services over HTTPS.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /out/my_service /my_service
USER 10001
EXPOSE 8080
ENTRYPOINT ["/my_service"]
