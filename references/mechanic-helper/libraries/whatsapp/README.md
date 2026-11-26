# Standalone WhatsApp client

Go library for linked-device network connections to existing WhatsApp Messenger and WhatsApp Business accounts. Pair through **Linked devices** in either phone app. Each account uses its own client and directory; no Cloud API token or Android intent is involved.

[whatsmeow](https://github.com/tulir/whatsmeow), pinned to commit `0b0a1cdac3e2` (2026-10-16), supplies the WebSocket/Noise transport, pairing, Signal sessions, protobuf messages, encrypted media and protocol reconnection. This module adds account storage, lifecycle management, typed personal/group/Channel sources, temporary discovery, and explicit send/download operations. It does not implement primary-phone registration or claim a complete reconstruction of the APKs. See the [APK inspection](../../docs/whatsapp-android-analysis.md).

This independent module requires **Go 1.26+**, `CGO_ENABLED=1`, and a C compiler for SQLite. The API and Android onboarding use it for linked-device pairing and selected evidence; the Cloud API report worker remains separate.

## Pair an account

From this directory:

```sh
go test -race ./...
go vet ./...
go run ./cmd/wa-client -session ../../.local/whatsapp-personal
```

Open `.local/whatsapp-personal/pairing.png` on this computer and scan it from **Linked devices → Link a device** on the phone. The PNG rotates with QR expiry and is removed after connection or exit. Keep it private. Wait for `connected`; `paired` alone does not mean the authenticated connection is ready. Restart the command to resume the saved session. Ctrl+C disconnects while retaining credentials.

Use `../../.local/whatsapp-business` for a separate Business account. Run one process per account directory. Verify the unpaired network handshake without linking an account:

```sh
go run ./cmd/wa-client -session ../../.local/whatsapp-check -check
```

The example never sends messages and prints event kinds without message content. Selection starts empty. After reviewing exact contact numbers, supply `-chats +18095550123,+18095550456`. `-history` opts in to available phone-supplied history; completeness is not guaranteed.

## Use the library

Import path: `mechanic-helper/whatsapp`. A sibling module can add a local replacement:

```sh
go mod edit -replace=mechanic-helper/whatsapp=/absolute/path/to/mechanic-helper/libraries/whatsapp
go get mechanic-helper/whatsapp@v0.0.0
```

Construct and run the client using a cancellable context:

```go
client, err := whatsapp.Open(ctx, accountDirectory, whatsapp.Config{
    Chats: confirmedContactNumbers, // Empty means none.
    OnEvent: func(event whatsapp.Event) {
        // Persist selected evidence and reconcile receipts in the host.
        // This callback can run concurrently and must return promptly.
    },
})
if err != nil {
    return err
}
defer client.Close()
return client.Run(ctx, func(q whatsapp.QRCode) {
    // Render q.Code locally; replace it after q.ExpiresIn.
    // The CLI above provides a working PNG renderer.
})
```

After a `connected` event, a separate host task can send reviewed content:

```go
id := client.NewMessageID()
// Persist id, recipient and reviewed content in the account's outbox first.
result, err := client.SendText(ctx, "+18095550123", id, "Your car is ready.")
```

`SendMedia` takes an `Attachment` with `Kind` (`image`, `video`, `audio`, `document`), concrete `MIME`, encoded `Data`, optional `Caption`, and `Filename` for documents. Audio captions are rejected. Upload keys/hashes are included in the outgoing message. The library does not transcode.

Events are `message`, `receipt`, `connected`, `disconnected`, `paired`, or `error`. Messages carry a typed `Source`, conversation `Chat`, separate protocol `Sender`, message/server IDs, timestamp, direction, text/caption, content kind, history/edit/ephemeral flags and optional opaque `Media`. Groups and Channels use canonical protocol IDs; personal sources use E.164 numbers. Call `client.Download(ctx, event.Message.Media)` to decrypt an attachment explicitly. References belong to the producing client instance; host code must store downloaded bytes or design durable download-reference storage for use after restarting.

## Storage and recovery boundaries

- `SetSources` atomically replaces the host-approved typed selection, validating the whole list first. `SetChats` remains a personal-only convenience for standalone callers. Broadcasts, unresolved LIDs and unselected sources produce no application message callbacks. LIDs use authenticated phone mappings, never numeric guesses or display names.
- Selection is an **application delivery filter**, not an upstream collection boundary. Linked-device synchronization and protocol storage can receive/store broader contact mappings, account metadata, cryptographic identities and app state. History can download broader batches before callback filtering. Use a dedicated workshop account if account-wide protocol storage conflicts with the deployment's collection policy.
- This wrapper does not durably store application message history. Owner-requested discovery uses bounded process memory only. The protocol has its own session/retry caches. Raw events and account-wide history batches are not exposed to callbacks. View-once content is skipped; the host owns ephemeral retention and edit/deletion semantics.
- Session directories use mode `0700`; SQLite uses `0600`. Session keys are not encrypted at rest by this module. Protect the directory as account credentials and keep it outside version control. Phone-side device revocation invalidates the session. A permanent disconnect returns from `Run`; reopen to pair again after revocation. `Close` preserves the existing session.
- Supply selection again at startup. Owner authorization, opt-outs, confirmation, report freezing, durable outbox/evidence storage and duplicate suppression remain host responsibilities. Integrating the workshop backend requires those checks before calling the library.
- `SendResult` means server acknowledgement, not delivery. Receipt events carry IDs and protocol receipt types. `SendError` preserves the submitted ID when the outcome may be unknown. The wrapper does not retry failed sends; upstream protocol handling may resend frames with the same ID. Reconcile before another send. Reusing an ID alone does not guarantee exactly-once delivery. Deduplicate inbound events by account/chat/message ID.
- Contact removal is rechecked before sending, after upload, and before/after downloads. It cannot recall a request/callback already in flight. Media defaults to 32 MiB with a configurable maximum of 64 MiB. HTTP bodies are bounded before decryption, including chunked responses, with a small encryption allowance; oversized history/media transfers can fail. HTTP media operations have a two-minute timeout plus caller cancellation.
- Callbacks may run concurrently; queue host database/UI work separately. Neither event nor QR callbacks may call `Close` synchronously. Cancel `Run` or request shutdown from another goroutine. `Close` waits for active operations/callbacks before closing SQLite.

Business catalogs, payments, calls, new-number registration, joining/following sources, full native-app parity and guaranteed historical recovery are outside this API. Protocol changes can require dependency updates and live regression checks. Upstream whatsmeow is MPL-2.0 licensed.

## Verification

`go test -race ./...` checks SQLite identity restoration, account separation, permissions, filtering, alternate LID addresses, opt-in history, encrypted media fields, chat removal during upload, account-bound downloads, bounded chunked responses, preserved send IDs, pairing timeout and cancellation during connection/send. `go vet ./...` checks the library and CLI.

On 2026-10-16 the CLI completed an unpaired network handshake and obtained a real QR using `-check`. No account was paired and no message was sent. Authenticated behavior and both account types still need live verification: pair each account separately, exchange selected-contact text/image/document messages in both directions, observe receipts, verify exclusion of another contact, then restart and verify the saved session reconnects.

`Config.ExpectedPhone` rejects pairing/saved sessions for a different account. After the first QR callback, `PairPhone` can obtain a same-phone pairing code. `SavedPhone` identifies a restored account before `Run`; never call it concurrently with pairing.

## Temporary discovery and source selection

The host calls `BeginDiscovery(randomSessionID)` when the authenticated owner requests source discovery, then `LoadDiscoveryHistory` and `Enumerate`. Enumeration searches protocol contacts, available history titles, joined groups and followed Channels; it never joins or follows. Before-discovery notification storage strips inline content and retains at most 32 bounded download notifications. `ManualHistorySyncDownload` remains on in the backend. Decoding/decompression and retained content are bounded; failed downloads are reported as gaps.

`Buffered` returns available messages to the host, which must return only bounded pages to its model. `RequestOlder` uses the oldest available source-bound anchor and requests 50 messages; a missing anchor is an explicit error. Channels use `GetNewsletterMessages` with `Count:50` and `Before`. `DiscoveryImage` requires the same discovery ID, source and message and downloads actual bytes; `RetrievedImage` supports retention only after confirmation. References cannot cross client instances or conversations. View-once content is excluded.

`EndDiscovery` cancels active work and clears messages, sources, images and notification keys. Inactivity expires after 30 minutes, with a two-hour hard maximum. The library reserves 94 MiB of retained text/metadata, 2 MiB of notification metadata and 32 MiB of pictures; the host reserves at most 32 MiB for its candidate/result references, totaling the backend's 128 MiB text/metadata budget plus pictures. Limits return explicit gaps. The host must additionally bind every operation to current owner/session/workshop/account/conversation authorization. Restart loses all discovery state.

Confirmed selected-source messages continue after discovery ends. `PollChannels` runs every minute and after reconnect in the backend, pages in batches of 50, and emits a `channel_checkpoint` only after catch-up reaches its previous boundary. The backend stores confirmed-source checkpoints separately from discovery. `SetChannelCursors` restores them after restart. Partial catch-up resumes on the next poll; process restart safely replays from the last completed checkpoint. Deduplicate evidence by linked account, conversation and message ID. Group/Channel senders must never advance a personal customer's messaging window.

`Enumerate` defaults to personal chats and groups, excluding Channels. `EnumerateKind` requests only the relevant source types; an explicit channel/all request can include Channels. Independent catalog calls run concurrently and reuse temporary metadata for a minute. Successful lookups are cached; failed providers are retried and remain explicit gaps.

New race tests cover cancellation during image downloads, expired/replaced discovery sessions, source-bound image access, metadata limits, personal/group/Channel filtering, missing/real history anchors and exact 50-message requests, multi-page Channel catch-up and checkpoint replay. Live history availability and image interpretation still require an owner-requested linked-account pilot.


`Source` now separates exact `display_name`, `verified` and available `followers` from `Ref` and searchable aliases. Channel identity is taken from newsletter thread metadata, not the administrator contact. `SourceAvatar` fetches the actual source icon into bounded temporary memory and `RetrievedAvatar` allows the host to retain only confirmed-source icons. CDN URLs stay private to the library; host/UI callers use account/session/source-bound references. No arbitrary remote URL can be supplied by a model or client.
