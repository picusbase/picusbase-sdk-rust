# Changelog

## 0.2.1

- `host::push().send(title, body, options)` sends a push notification to users of the project, named by id or
  by role. The calling function declares `push.send` in `[capabilities] allowed`, and the platform must support
  that capability.
- `picusbase-agent-runtime` 0.2.1 is the same code as 0.2.0, released with the same number.

## 0.2.0

Breaking: `HttpRequest` has two new fields, so code that builds one (a test, for example) must set them.

- `HttpRequest.raw_body` and `raw_body_bytes()`: the body exactly as it was sent, to check the signature of a
  webhook. Needs `raw_body = true` in `picus.toml`. `raw_query` is the query string before decoding.
- `HttpResponse::text`, `file` and `redirect` for answers that are not JSON.
- `host::http_request_with`: form and text bodies, response headers, and secrets of the project written as
  `{{secret:NAME}}`.
- `host::secret_sign`: HMAC with a secret of the project. Needs `secret.sign` in `picus.toml`.
- `host::jobs().enqueue(function, params, options)` queues another function of the same project to run in the
  background, with an optional delay and deduplication key. The calling function declares `jobs.enqueue` in
  `[capabilities] allowed`, and the platform must support that capability.
- `host::uploads().permit(entity, record, options)` returns an address to which a browser sends one file without
  signing in, for public forms. The calling function declares `uploads.permit` in `[capabilities] allowed`, and the
  platform must support that capability.
- `picusbase-agent-runtime` 0.2.0 is the same code as 0.1.1, built on this version.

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
