package whatsapp

import (
	"context"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"strings"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

type SendResult struct {
	ID        string
	Timestamp time.Time // Server acknowledgement, not delivery/read confirmation.
}

// SendError preserves the submitted ID when the send outcome may be unknown.
// Reconcile receipts before retrying; never generate another ID automatically.
type SendError struct {
	ID    string
	Cause error
}

func (e *SendError) Error() string {
	return fmt.Sprintf("send %s has an unknown outcome: %v", e.ID, e.Cause)
}
func (e *SendError) Unwrap() error { return e.Cause }

// NewMessageID generates an ID to persist with a reviewed outbound operation
// before sending. Reuse that same ID when reconciling that operation.
func (c *Client) NewMessageID() string { return string(c.protocol.GenerateMessageID()) }

func (c *Client) recipient(phone, id string) (types.JID, error) {
	jid, err := PhoneJID(phone)
	if err != nil {
		return types.EmptyJID, err
	}
	if !c.selected(phone) {
		return types.EmptyJID, ErrChatNotSelected
	}
	if len(id) == 0 || len(id) > 128 {
		return types.EmptyJID, errors.New("a persisted message ID is required (1-128 ASCII letters/digits)")
	}
	for _, ch := range id {
		if !(ch >= 'A' && ch <= 'Z' || ch >= 'a' && ch <= 'z' || ch >= '0' && ch <= '9') {
			return types.EmptyJID, errors.New("message ID must contain only ASCII letters and digits")
		}
	}
	return jid, nil
}

func (c *Client) send(ctx context.Context, to types.JID, id string, message *waE2E.Message) (SendResult, error) {
	if !c.selected("+" + to.User) {
		return SendResult{}, ErrChatNotSelected
	}
	resp, err := c.wire.SendMessage(ctx, to, message, whatsmeow.SendRequestExtra{ID: id})
	if err != nil {
		return SendResult{ID: id}, &SendError{ID: id, Cause: err}
	}
	return SendResult{ID: string(resp.ID), Timestamp: resp.Timestamp}, nil
}

// SendText sends only when explicitly called. The host owns confirmation,
// authorization, opt-outs, durable outbox handling, and duplicate suppression.
func (c *Client) SendText(parent context.Context, phone, id, text string) (SendResult, error) {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return SendResult{}, err
	}
	defer done()
	to, err := c.recipient(phone, id)
	if err != nil {
		return SendResult{}, err
	}
	if strings.TrimSpace(text) == "" || len(text) > 65536 {
		return SendResult{}, errors.New("text must contain 1-65536 bytes and cannot be blank")
	}
	return c.send(ctx, to, id, &waE2E.Message{Conversation: proto.String(text)})
}

// Attachment contains already encoded bytes; the library does not transcode.
// Kind is image, video, audio, or document. Audio cannot have a caption.
type Attachment struct {
	Kind, MIME, Filename, Caption string
	Data                          []byte
}

func (c *Client) SendMedia(parent context.Context, phone, id string, a Attachment) (SendResult, error) {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return SendResult{}, err
	}
	defer done()
	to, err := c.recipient(phone, id)
	if err != nil {
		return SendResult{}, err
	}
	if len(a.Data) == 0 {
		return SendResult{}, errors.New("attachment is empty")
	}
	if int64(len(a.Data)) > c.config.MaxMediaBytes {
		return SendResult{}, ErrMediaTooLarge
	}
	mediaType, err := validateAttachment(a)
	if err != nil {
		return SendResult{}, err
	}
	upload, err := c.wire.Upload(ctx, a.Data, mediaType)
	if err != nil {
		return SendResult{}, fmt.Errorf("upload media before send: %w", err)
	}
	message := mediaMessage(a, upload)
	return c.send(ctx, to, id, message)
}

func validateAttachment(a Attachment) (whatsmeow.MediaType, error) {
	m, _, err := mime.ParseMediaType(a.MIME)
	if err != nil || !strings.Contains(m, "/") || strings.Contains(m, "*") {
		return "", errors.New("a concrete MIME type is required")
	}
	if len(a.Caption) > 65536 {
		return "", errors.New("caption exceeds 65536 bytes")
	}
	switch a.Kind {
	case "image":
		if strings.HasPrefix(m, "image/") {
			return whatsmeow.MediaImage, nil
		}
	case "video":
		if strings.HasPrefix(m, "video/") {
			return whatsmeow.MediaVideo, nil
		}
	case "audio":
		if strings.HasPrefix(m, "audio/") && a.Caption == "" {
			return whatsmeow.MediaAudio, nil
		}
	case "document":
		if a.Filename != "" {
			return whatsmeow.MediaDocument, nil
		}
	}
	return "", errors.New("unsupported attachment kind, MIME type, filename or audio caption")
}

func mediaMessage(a Attachment, u whatsmeow.UploadResponse) *waE2E.Message {
	n := uint64(len(a.Data))
	switch a.Kind {
	case "image":
		return &waE2E.Message{ImageMessage: &waE2E.ImageMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileEncSHA256: u.FileEncSHA256, FileSHA256: u.FileSHA256, FileLength: &n, Mimetype: &a.MIME, Caption: &a.Caption}}
	case "video":
		return &waE2E.Message{VideoMessage: &waE2E.VideoMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileEncSHA256: u.FileEncSHA256, FileSHA256: u.FileSHA256, FileLength: &n, Mimetype: &a.MIME, Caption: &a.Caption}}
	case "audio":
		return &waE2E.Message{AudioMessage: &waE2E.AudioMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileEncSHA256: u.FileEncSHA256, FileSHA256: u.FileSHA256, FileLength: &n, Mimetype: &a.MIME}}
	default:
		return &waE2E.Message{DocumentMessage: &waE2E.DocumentMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileEncSHA256: u.FileEncSHA256, FileSHA256: u.FileSHA256, FileLength: &n, Mimetype: &a.MIME, Caption: &a.Caption, FileName: &a.Filename}}
	}
}

// Media holds an opaque, account-bound download reference. Exported fields are
// descriptive only. Download rechecks the current selection and byte limit.
type Media struct {
	Kind, MIME, Filename string
	Size                 uint64
	owner                *Client
	phone                string
	payload              whatsmeow.DownloadableMessage
}

func (c *Client) Download(parent context.Context, media *Media) ([]byte, error) {
	return c.download(parent, media, true)
}
func (c *Client) download(parent context.Context, media *Media, selected bool) ([]byte, error) {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return nil, err
	}
	defer done()
	if media == nil || media.owner != c || media.payload == nil {
		return nil, errors.New("media reference must originate from this client")
	}
	if selected && !c.selected(media.phone) {
		return nil, ErrChatNotSelected
	}
	if sized, ok := media.payload.(interface{ GetFileLength() uint64 }); ok && sized.GetFileLength() > uint64(c.config.MaxMediaBytes) {
		return nil, ErrMediaTooLarge
	}
	data, err := c.wire.Download(ctx, media.payload)
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > c.config.MaxMediaBytes {
		return nil, ErrMediaTooLarge
	}
	if selected && !c.selected(media.phone) {
		return nil, ErrChatNotSelected
	}
	return data, nil
}

// Limit encrypted HTTP bodies before whatsmeow buffers/decrypts them. The
// allowance covers AES padding and the MAC; plaintext is checked separately.
type boundedTransport struct {
	base  http.RoundTripper
	limit int64
}

func (t boundedTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	resp, err := t.base.RoundTrip(r)
	if err != nil {
		return nil, err
	}
	limit := t.limit
	// Upload responses contain JSON metadata rather than an encrypted attachment.
	// Give them their own bound so tiny attachment limits still permit uploads.
	if r.Method != http.MethodGet {
		limit = 64 << 10
	}
	if resp.ContentLength > limit {
		_ = resp.Body.Close()
		return nil, ErrMediaTooLarge
	}
	resp.Body = &boundedBody{ReadCloser: resp.Body, remaining: limit}
	return resp, nil
}

type boundedBody struct {
	io.ReadCloser
	remaining int64
}

func (b *boundedBody) Read(p []byte) (int, error) {
	if b.remaining < 0 {
		return 0, ErrMediaTooLarge
	}
	if int64(len(p)) > b.remaining+1 {
		p = p[:b.remaining+1]
	}
	n, err := b.ReadCloser.Read(p)
	b.remaining -= int64(n)
	if b.remaining < 0 {
		err = ErrMediaTooLarge
	}
	return n, err
}
