# No I/O in the engine

The engine takes a request and gives back a response. It opens no socket, sets no timer and spawns
no task, so it runs on any executor. HTTP, WebSockets and the server are layers around it.

## Why

An engine that is tied to one runtime cannot be used on another. Its tests need sockets and real
time. And it leaves the decision of when work starts to a scheduler that it does not control.

Protocol rules have the same problem. If they live beside the sockets, they cannot be tested without
them.

## The idea

There are three layers, and each has one job.

- **The engine.** A request goes in and a response comes out. In between is one future, which uses
  no runtime. Everything a request waits for is polled inside that future.
- **The protocol.** GraphQL over HTTP, server-sent events and the WebSocket protocol are plain
  values and state machines. They say what to answer. They do not send it.
- **The host.** It has the sockets, the time and the tasks, and decides nothing of GraphQL.

A deadline shows how they meet. The engine has a handle that stops a request. The host has the
timer. When the time is over, the host uses the handle, and the request answers with what it has.

## Consequences

- The engine depends on nothing but the standard library.
- Its tests run on a small `block_on`, with no runtime.
- The limits on what a request may use are in the engine, so they hold on every transport. The time
  that a request may take is the host's to measure.
- The engine catches no panic. To contain one is the host's choice, and the server that comes with
  the library does.
- A server on another stack can be built on the protocol layer.
- The server's handler can be mounted in an application that is there already, such as a router of
  axum.

## Not this

- A runtime that the engine depends on.
- A timer inside the engine.
- A task spawned on the runtime for each field.
- Rules of GraphQL in the server.

See [Nothing waits on a clock](release.md) for how the engine decides when work starts,
[A stopped request still answers](../openings/a-stopped-request-answers.md), and
[Checked against a naive executor](../openings/checked-against-a-naive-executor.md) for what tests
without a runtime allow.

## Spelled today

The engine is the crate `manifold-engine`, which is `manifold::engine`. The protocol is
`manifold-http`, which is `manifold::http` with the feature `http`. Its `Endpoint` answers requests
over HTTP, and its `Socket` says what a WebSocket is to send. The host is `manifold-server`, on
tokio and hyper, which is `manifold::server` with the feature `server`. Its `Handler` answers
requests and is a service of tower and of hyper. Its `Server` listens. `Stop` is the handle that
stops a request, and `Budget` has the limits. This section may rot; the rest must not.
