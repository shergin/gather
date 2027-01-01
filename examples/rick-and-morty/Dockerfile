# The example as an image that holds the program and nothing else. It is built from the root of the
# repository, since the example takes `manifold` by its path:
#
#     docker build -f examples/rick-and-morty/Dockerfile -t manifold-rick-and-morty .
#
# What the build is given is in Dockerfile.dockerignore.

FROM rust:1-alpine AS build
# What the macros are linked with: they are libraries that the compiler loads.
RUN apk add --no-cache musl-dev
WORKDIR /manifold
COPY . .
RUN cargo build --release --locked -p manifold-rick-and-morty

# On Alpine Rust links the C library into a program, so it needs no system around it.
FROM scratch
COPY --from=build /manifold/target/release/manifold-rick-and-morty /manifold-rick-and-morty
ENV ADDRESS=0.0.0.0:8080
EXPOSE 8080
# Nobody in particular, and not root.
USER 65534:65534
# The server winds down on Ctrl-C, which is SIGINT. `docker stop` sends SIGTERM unless this says
# otherwise, and the first process of a container is not ended by a signal that it does not handle.
STOPSIGNAL SIGINT
ENTRYPOINT ["/manifold-rick-and-morty"]
