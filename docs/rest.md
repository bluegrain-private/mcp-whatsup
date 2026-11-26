# REST API

The API publishes `/api/v1/openapi.json`. All data operations are owner/account scoped. Console management requires a browser session and CSRF/Origin checks. Scripts use `Authorization: Bearer wu_...`; create a read-only personal key in Connections and enable sending for that key only if needed.

## Read and search

```sh
curl -H "Authorization: Bearer $WHATSUP_KEY" "$WHATSUP_URL/api/v1/accounts"
curl -H "Authorization: Bearer $WHATSUP_KEY" "$WHATSUP_URL/api/v1/accounts/$ACCOUNT/chats?limit=50"
curl --get -H "Authorization: Bearer $WHATSUP_KEY" \
  --data-urlencode query=invoice \
  "$WHATSUP_URL/api/v1/accounts/$ACCOUNT/search"
curl --get -H "Authorization: Bearer $WHATSUP_KEY" \
  --data-urlencode kind=personal --data-urlencode source_id=+18095550123 \
  "$WHATSUP_URL/api/v1/accounts/$ACCOUNT/messages"
```

Send the returned opaque `next_cursor` as a query parameter to continue. `truncated` and `history_gap` describe result boundaries. Search can include `kind` plus `source_id` to constrain a conversation. Groups use exact `@g.us` IDs; Channels use `@newsletter` IDs.

Every MCP tool is also available as a typed JSON call at `POST /api/v1/tools/<tool_name>`. The OpenAPI document includes the input schema for all 14 tools. These calls share the same service as the resource-shaped routes.

## History, media, and sends

```sh
curl -H "Authorization: Bearer $WHATSUP_KEY" -H 'Content-Type: application/json' \
  -d '{"source":{"kind":"personal","id":"+18095550123"}}' \
  "$WHATSUP_URL/api/v1/accounts/$ACCOUNT/history"

curl -H "Authorization: Bearer $WHATSUP_KEY" \
  "$WHATSUP_URL/api/v1/accounts/$ACCOUNT/jobs/$JOB"

curl -H "Authorization: Bearer $WHATSUP_KEY" -H 'Content-Type: application/json' \
  -d '{"source":{"kind":"personal","id":"+18095550123"},"text":"Your booking is confirmed.","idempotency_key":"booking-123-confirmation"}' \
  "$WHATSUP_URL/api/v1/accounts/$ACCOUNT/send/text"
```

Media uploads require a browser session or a send-enabled personal key: `POST /accounts/<id>/media?kind=document&mime=application/pdf&filename=invoice.pdf` accepts raw bytes. Uploads are bounded to 32 MiB. `wa_download_media` retrieves an existing attachment into encrypted storage; its result or durable job result provides an authenticated `/media/<id>/content` path. No server path or arbitrary remote URL is accepted.

`POST /accounts/<id>/send/media` takes `source`, `media_id`, `idempotency_key`, and an optional `caption`. The attachment must belong to the owner/account, be unexpired, and have available bytes. Audio captions are rejected. Documents need filenames and all media needs concrete MIME types.

Sending requires both token capability and a current sending grant. Responses contain `operation_id`; inspect `/accounts/<id>/outbox/<operation_id>`. Reusing the same key and payload returns the same operation. Reusing it with another payload fails. Never create another key to retry an unknown operation.

Metrics are authenticated and tenant-scoped at `/api/v1/metrics`; they contain counts, byte totals, queue/send outcomes, and observed-message lag, without message content or contact labels. Message lag is not proof of an incomplete sync on an idle account.

## Limits and retries

All routes share process admission before authentication. A limit rejection returns HTTP 429 and `Retry-After`; pilot account capacity returns 503 with retry guidance. HTTP 409 covers conflicting idempotency keys and media/workspace quota conflicts. JSON errors contain safe `error` and `code` fields, and HTTP responses carry `X-Request-ID`. MCP tool failures expose equivalent `status`, `code`, and `retry_after_seconds` fields. A queued media download/avatar job may finish with `state=failed` and `result.status=409` when workspace cache quota is full.

Send keys remain bound to their canonical account, recipient, send kind, and request after payload purge. Retry an identical request with its original key to retrieve the original operation even if the media has been deleted. A different or unrecoverable legacy request returns 409. Queued sends expire after 24 hours; dispatching/unknown sends are never automatically replaced. Account lists include `capacity_warning` when the global pilot capacity is reached.

## Trial and billing

`GET /api/v1/billing` requires the owner's browser session and returns trial state (`not_started`, `trial`, `expired`, or future `paid`), start/end timestamps, server time, no-card/checkout availability and the USD $10/account/month pricing estimate. `GET /api/v1/me` includes the same object under `access`. No API permits clients to change access dates or activate payment. Content/new-work endpoints return HTTP 402 with `code=trial_expired` after expiry; MCP tool errors carry the same numeric status/code. Account/status lists, job/send status and management/deletion remain available. The first successful WhatsApp link starts seven days; an account request alone does not. See [trial/payment details](trial-and-payments.md).

Identical send retries remain reconciliation-only after expiry: the original idempotency key returns its existing operation, and a different request with that key returns 409. Only new send intents are denied with 402. Account lists and `wa_get_status` expose the `access` object to MCP clients too.
