# Changelog

## Unreleased

- `host::jobs().enqueue(function, params, options)` queues another function of the same project to run in the
  background, with an optional delay and deduplication key. The calling function declares `jobs.enqueue` in
  `[capabilities] allowed`, and the platform must support that capability.

## 0.1.1

- `ExecutionContext.user_id` and `user_role` carry the caller: the native worker reads them from the
  `identity` object the platform sends with each job of an `authenticated` or `authorized` route. A job without
  an identity (a route with auth mode `none`, or an older platform) leaves both `None`, as in 0.1.0.
- `picusbase-agent-runtime` 0.1.1 is the same code as 0.1.0, released with the same number.

## 0.1.0

First release as a crate (the code was vendored by apps before).

- The worker reads the variables the platform injects into the guest pod as `PICUSBASE_MEDIATOR_TCP_ADDR`,
  `PICUSBASE_PROJECT_REF` and `PICUSBASE_FUNCTION_ID`. The old `PICUS_<name>` names are still read when the new
  one is unset, so a function built with this version keeps working on a cluster older than the rename
  (2026-11-16). A build that only reads the old names fails every database or HTTP call with
  "mediator address not set" on a cluster that injects the new ones.
