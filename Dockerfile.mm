FROM rust:1.98-alpine@sha256:7cc1c22d77d9432f7fe012a70e6d3e555af54c2a6832700ed7d553f1769ae89f AS build
WORKDIR /src
ARG CARGO_BUILD_JOBS=10
ENV CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS
RUN apk add --no-cache musl-dev
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --locked --release -p optn-mm

FROM alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f
COPY --from=build /src/target/release/optn-mm /usr/local/bin/optn-mm
USER 65534:65534
ENTRYPOINT ["optn-mm"]
CMD ["run"]
