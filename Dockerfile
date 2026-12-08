# syntax=docker/dockerfile:1

FROM --platform=$BUILDPLATFORM tonistiigi/xx:1.10.0 AS xx

FROM --platform=$BUILDPLATFORM node:25-alpine AS ui
RUN corepack enable && corepack prepare pnpm@11.25.0 --activate
WORKDIR /src/ui
COPY ui/package.json ui/pnpm-lock.yaml ui/pnpm-workspace.yaml ./
RUN --mount=type=cache,target=/root/.local/share/pnpm/store \
    pnpm install --frozen-lockfile
COPY ui/ ./
RUN pnpm build

FROM --platform=$BUILDPLATFORM alpine:3.24 AS build
COPY --from=xx / /
RUN apk add --no-cache clang gcc lld musl-dev rustup
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY rust-toolchain.toml .
RUN rustup-init -y --no-modify-path --profile minimal --default-toolchain none \
    && rustup toolchain install
COPY . .
COPY --from=ui /src/ui/dist /src/ui/dist
RUN --mount=type=cache,target=/root/.cargo/registry/index \
    --mount=type=cache,target=/root/.cargo/registry/cache \
    --mount=type=cache,target=/root/.cargo/git/db \
    cargo fetch --locked
ARG TARGETPLATFORM
RUN xx-apk add --no-cache gcc musl-dev
RUN --mount=type=cache,target=/root/.cargo/registry/index \
    --mount=type=cache,target=/root/.cargo/registry/cache \
    --mount=type=cache,target=/root/.cargo/git/db \
    --mount=type=cache,target=/src/target,id=target-$TARGETPLATFORM \
    OPENGATEWAY_REQUIRE_UI=1 xx-cargo build --release --locked --offline --package opengateway --target-dir target \
    && xx-verify --static target/$(xx-cargo --print-target-triple)/release/opengateway \
    && cp target/$(xx-cargo --print-target-triple)/release/opengateway /opengateway \
    && mkdir /data

FROM scratch AS binary
COPY --from=build /opengateway /opengateway

FROM gcr.io/distroless/static-debian13:nonroot
COPY --from=build /opengateway /usr/local/bin/opengateway
COPY --from=build --chown=nonroot:nonroot /data /data
ENV OPENGATEWAY_HOME=/data
VOLUME /data
EXPOSE 8787
ENTRYPOINT ["opengateway"]
CMD ["serve", "--listen", "0.0.0.0:8787"]
