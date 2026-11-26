// Package whatsapp provides a standalone linked-device network client for
// WhatsApp Messenger and WhatsApp Business accounts using whatsmeow.
package whatsapp

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"time"

	_ "github.com/mattn/go-sqlite3"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/store/sqlstore"
	"go.mau.fi/whatsmeow/types"
	waLog "go.mau.fi/whatsmeow/util/log"
)

var (
	ErrClosed          = errors.New("whatsapp client closed")
	ErrRunning         = errors.New("whatsapp client already running")
	ErrChatNotSelected = errors.New("chat is not selected")
	ErrMediaTooLarge   = errors.New("media exceeds configured size limit")
)

// Config is local to one account. Empty Chats selects no conversations.
type Config struct {
	ExpectedPhone string   // Reject pairing to a different account when supplied.
	Chats         []string // Exact E.164 one-to-one phone numbers, including +.
	EnableHistory bool     // Opt in to downloading history provided by the primary phone.
	MaxMediaBytes int64    // Default 32 MiB, maximum 64 MiB.
	// OnEvent runs synchronously on protocol event goroutines. It must be fast,
	// concurrency-safe, and must not call Close. Events may be delivered again;
	// persist/deduplicate by account, chat and message ID in the host application.
	OnEvent func(Event)
}

type QRCode struct {
	Code      string // Render locally as a QR code; never log it or keep it after pairing.
	ExpiresIn time.Duration
}

type transport interface {
	ConnectContext(context.Context) error
	Disconnect()
	GetQRChannel(context.Context) (<-chan whatsmeow.QRChannelItem, error)
	SendMessage(context.Context, types.JID, *waE2E.Message, ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error)
	Upload(context.Context, []byte, whatsmeow.MediaType) (whatsmeow.UploadResponse, error)
	Download(context.Context, whatsmeow.DownloadableMessage) ([]byte, error)
}

type Client struct {
	avatarHTTP         *http.Client
	catalog            sourceCatalog
	channelMu          sync.Mutex
	channelHigh        map[string]types.MessageServerID
	channelBefore      map[string]types.MessageServerID
	channelPendingHigh map[string]types.MessageServerID
	discoveryMu        sync.Mutex
	discovery          *discoveryBuffer
	notifications      []*waE2E.HistorySyncNotification
	wire               transport
	protocol           *whatsmeow.Client
	device             *store.Device
	container          *sqlstore.Container
	config             Config
	ctx                context.Context
	cancel             context.CancelFunc
	terminal           chan error
	running            atomic.Bool
	selection          sync.RWMutex
	chats              map[string]struct{}
	mu                 sync.Mutex
	closed             bool
	ops                sync.WaitGroup
	closeOnce          sync.Once
	closeErr           error
}

// Open creates or restores exactly one account in a private directory.
// Use a different directory for each account/workshop and one process per directory.
// No network connection is made until Run. SQLite requires CGO and a C compiler.
func Open(ctx context.Context, directory string, cfg Config) (*Client, error) {
	if cfg.ExpectedPhone != "" {
		if _, err := PhoneJID(cfg.ExpectedPhone); err != nil {
			return nil, err
		}
	}
	chats, err := parseChats(cfg.Chats)
	if err != nil {
		return nil, err
	}
	if cfg.MaxMediaBytes == 0 {
		cfg.MaxMediaBytes = 32 << 20
	}
	if cfg.MaxMediaBytes < 1 || cfg.MaxMediaBytes > 64<<20 {
		return nil, errors.New("MaxMediaBytes must be between 1 and 64 MiB")
	}
	if directory == "" {
		return nil, errors.New("session directory is required")
	}
	directory, err = filepath.Abs(directory)
	if err != nil {
		return nil, err
	}
	if err = os.MkdirAll(directory, 0700); err != nil {
		return nil, err
	}
	if err = os.Chmod(directory, 0700); err != nil {
		return nil, err
	}
	path := filepath.Join(directory, "session.sqlite")
	f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0600)
	if err != nil {
		return nil, err
	}
	if err = f.Chmod(0600); err != nil {
		_ = f.Close()
		return nil, err
	}
	if err = f.Close(); err != nil {
		return nil, err
	}
	u := url.URL{Scheme: "file", Path: path, RawQuery: "_foreign_keys=on&_busy_timeout=5000&_journal_mode=WAL"}
	container, err := sqlstore.New(ctx, "sqlite3", u.String(), waLog.Noop)
	if err != nil {
		return nil, fmt.Errorf("open session store: %w", err)
	}
	devices, err := container.GetAllDevices(ctx)
	if err != nil {
		_ = container.Close()
		return nil, err
	}
	if len(devices) > 1 {
		_ = container.Close()
		return nil, errors.New("session directory contains multiple accounts")
	}
	var device *store.Device
	if len(devices) == 1 {
		device = devices[0]
	} else {
		device = container.NewDevice()
	}
	lifetime, cancel := context.WithCancel(context.Background())
	c := &Client{device: device, container: container, config: cfg, ctx: lifetime,
		cancel: cancel, terminal: make(chan error, 1), chats: chats}
	c.protocol = whatsmeow.NewClient(device, waLog.Noop)
	c.catalog = c.protocol
	c.channelHigh = map[string]types.MessageServerID{}
	c.channelBefore = map[string]types.MessageServerID{}
	c.channelPendingHigh = map[string]types.MessageServerID{}
	if cfg.ExpectedPhone != "" {
		c.protocol.PrePairCallback = func(jid types.JID, _, _ string) bool { return "+"+jid.User == cfg.ExpectedPhone }
		if device.ID != nil && "+"+device.ID.User != cfg.ExpectedPhone {
			_ = container.Close()
			cancel()
			return nil, errors.New("saved account differs from requested phone")
		}
	}
	c.protocol.BackgroundEventCtx = lifetime
	c.protocol.ManualHistorySyncDownload = !cfg.EnableHistory
	c.protocol.UseRetryMessageStore = false
	c.protocol.SetMediaHTTPClient(&http.Client{Timeout: 2 * time.Minute,
		Transport: boundedTransport{base: http.DefaultTransport, limit: cfg.MaxMediaBytes + 64}})
	c.wire = c.protocol
	c.protocol.AddEventHandler(c.handleEvent)
	return c, nil
}

// SavedPhone returns the account restored by Open, or empty for a new session.
// It is intended for startup before Run; pairing completion comes via events.
func (c *Client) SavedPhone() string {
	if c.device.ID == nil {
		return ""
	}
	return "+" + c.device.ID.User
}

// PairPhone requests a linked-device code after Run has emitted its first QR.
// Enter it in WhatsApp's Link with phone number screen, never in assistant chat.
func (c *Client) PairPhone(parent context.Context, phone string) (string, error) {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return "", err
	}
	defer done()
	if _, err = PhoneJID(phone); err != nil {
		return "", err
	}
	if c.config.ExpectedPhone != "" && phone != c.config.ExpectedPhone {
		return "", errors.New("pairing phone differs from expected account")
	}
	return c.protocol.PairPhone(ctx, phone, false, whatsmeow.PairClientChrome, "Chrome (Linux)")
}

// SetChats atomically replaces the host-approved selection. Call only after the
// host has confirmed its settings change. It does not delete previous imports.
func (c *Client) SetChats(phones []string) error {
	chats, err := parseChats(phones)
	if err != nil {
		return err
	}
	c.selection.Lock()
	c.chats = chats
	c.selection.Unlock()
	return nil
}

func (c *Client) selected(phone string) bool {
	c.selection.RLock()
	_, ok := c.chats[phone]
	c.selection.RUnlock()
	return ok
}

func (c *Client) operation(parent context.Context) (context.Context, func(), error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return nil, nil, ErrClosed
	}
	c.ops.Add(1)
	ctx, cancel := context.WithCancel(parent)
	stop := context.AfterFunc(c.ctx, cancel)
	return ctx, func() { stop(); cancel(); c.ops.Done() }, nil
}

// Run connects until cancellation or a permanent failure. Scan a fresh QR code
// using Linked devices in either Android app. A paired account reconnects from
// disk without another QR. Wait for a connected event before sending.
// onQR must return promptly and must not call Close. It is called again when the code rotates.
func (c *Client) Run(parent context.Context, onQR func(QRCode)) error {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return err
	}
	defer done()
	if !c.running.CompareAndSwap(false, true) {
		return ErrRunning
	}
	defer c.running.Store(false)
	defer c.wire.Disconnect()
	select {
	case <-c.terminal:
	default:
	}
	var qr <-chan whatsmeow.QRChannelItem
	if c.device.ID == nil {
		if onQR == nil {
			return errors.New("QR callback required for an unpaired account")
		}
		qr, err = c.wire.GetQRChannel(ctx)
		if err != nil {
			return err
		}
	}
	if err = c.wire.ConnectContext(ctx); err != nil {
		return err
	}
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case err = <-c.terminal:
			return err
		case item, ok := <-qr:
			if !ok {
				qr = nil
				continue
			}
			switch item.Event {
			case "code":
				onQR(QRCode{Code: item.Code, ExpiresIn: item.Timeout})
			case "success": // Pairing is followed by an authenticated reconnection.
			case "error":
				return fmt.Errorf("pairing failed: %w", item.Error)
			default:
				return fmt.Errorf("pairing stopped: %s", item.Event)
			}
		}
	}
}

// Close cancels Run and outstanding operations, disconnects, and closes SQLite.
// It preserves the linked-device credentials for the next Open.
func (c *Client) Close() error {
	c.closeOnce.Do(func() {
		c.mu.Lock()
		c.closed = true
		c.cancel()
		c.mu.Unlock()
		c.EndDiscovery("")
		c.ops.Wait()
		c.wire.Disconnect()
		c.closeErr = c.container.Close()
	})
	return c.closeErr
}

func parseChats(phones []string) (map[string]struct{}, error) {
	out := make(map[string]struct{}, len(phones))
	for _, phone := range phones {
		if _, err := PhoneJID(phone); err != nil {
			return nil, err
		}
		out[phone] = struct{}{}
	}
	return out, nil
}

// PhoneJID accepts exact E.164 format, never group, broadcast, or device JIDs.
func PhoneJID(phone string) (types.JID, error) {
	if len(phone) < 8 || len(phone) > 16 || phone[0] != '+' || phone[1] < '1' || phone[1] > '9' {
		return types.EmptyJID, errors.New("expected an E.164 phone number, e.g. +18095550123")
	}
	for _, ch := range phone[2:] {
		if ch < '0' || ch > '9' {
			return types.EmptyJID, errors.New("phone number must contain only ASCII digits after +")
		}
	}
	return types.NewJID(phone[1:], types.DefaultUserServer), nil
}
