package whatsapp

import (
	"bytes"
	"compress/zlib"
	"context"
	"errors"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
	"io"
	"sort"
	"strconv"
	"time"
)

var ErrDiscoveryExpired = errors.New("temporary discovery expired; search again to regenerate the selection")

const discoveryLimit = 94 << 20

type catalogCache struct {
	at   time.Time
	keys []string
	gaps []string
}
type discoveryBuffer struct {
	catalogs      map[string]catalogCache
	id            string
	ctx           context.Context
	cancel        context.CancelFunc
	started, last time.Time
	timer         *time.Timer
	sources       map[string]Source
	messages      map[string]*Message
	images        map[string][]byte
	avatars       map[string]Avatar
	bytes         int
	mediaBytes    int
	partial       bool
	gaps          []string
}

// All discovery content and notification keys are volatile, never SQLite.
func (c *Client) discoveryValid(id string) bool {
	d := c.discovery
	return d != nil && d.id == id && d.ctx.Err() == nil && time.Since(d.last) < 30*time.Minute && time.Since(d.started) < 2*time.Hour
}
func (c *Client) BeginDiscovery(id string) error {
	if id == "" {
		return errors.New("discovery ID required")
	}
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	pending := c.notifications
	if c.discovery != nil {
		pending = nil
	}
	c.endDiscoveryLocked()
	c.notifications = pending
	ctx, cancel := context.WithCancel(c.ctx)
	now := time.Now()
	d := &discoveryBuffer{id: id, ctx: ctx, cancel: cancel, started: now, last: now, sources: map[string]Source{}, messages: map[string]*Message{}, images: map[string][]byte{}, avatars: map[string]Avatar{}, catalogs: map[string]catalogCache{}}
	c.discovery = d
	d.timer = time.AfterFunc(30*time.Minute, func() { c.expireDiscoveryIfIdle(id) })
	return nil
}
func (c *Client) expireDiscoveryIfIdle(id string) {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if c.discovery == nil || c.discovery.id != id {
		return
	}
	if c.discoveryValid(id) {
		c.discovery.timer.Reset(min(30*time.Minute-time.Since(c.discovery.last), time.Until(c.discovery.started.Add(2*time.Hour))))
		return
	}
	c.endDiscoveryLocked()
}
func (c *Client) endDiscoveryLocked() {
	if d := c.discovery; d != nil {
		d.cancel()
		d.timer.Stop()
		c.discovery = nil
	}
	c.notifications = nil
}
func (c *Client) EndDiscovery(id string) {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if c.discovery != nil && (id == "" || c.discovery.id == id) {
		c.endDiscoveryLocked()
	}
}
func (c *Client) discoveryOperation(parent context.Context, id string) (context.Context, func(), error) {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return nil, nil, err
	}
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) {
		done()
		return nil, nil, ErrDiscoveryExpired
	}
	d := c.discovery
	d.last = time.Now()
	remaining := min(30*time.Minute, time.Until(d.started.Add(2*time.Hour)))
	d.timer.Reset(remaining)
	scoped, cancel := context.WithCancel(ctx)
	stop := context.AfterFunc(d.ctx, cancel)
	return scoped, func() { stop(); cancel(); done() }, nil
}
func messageKey(m *Message) string { return m.Source.Key() + "/" + m.ID }
func (c *Client) addSourceLocked(s Source) {
	d := c.discovery
	if s.DisplayName == "" {
		for _, name := range s.Names {
			if name != "" {
				s.DisplayName = name
				break
			}
		}
		if s.DisplayName == "" && s.Ref.Kind == "personal" {
			s.DisplayName = s.Ref.ID
		}
	}
	old := d.sources[s.Ref.Key()]
	size := func(v Source) int {
		n := len(v.Ref.Key()) + len(v.DisplayName) + len(v.avatarURL) + 192
		for _, name := range v.Names {
			n += len(name)
		}
		return n
	}
	if len(old.Names) > 0 && len(s.Names) == 0 {
		return
	}
	delta := size(s)
	if old.Ref.ID != "" {
		delta -= size(old)
	}
	if d.bytes+delta > discoveryLimit {
		d.partial = true
		return
	}
	d.bytes += delta
	d.sources[s.Ref.Key()] = s
}
func (c *Client) bufferMessage(ctx context.Context, m *Message) {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	d := c.discovery
	if ctx.Err() != nil || d == nil || !c.discoveryValid(d.id) {
		return
	}
	key := messageKey(m)
	if _, ok := d.messages[key]; ok {
		return
	}
	n := len(m.Text) + len(m.ID) + len(m.Sender) + len(m.Chat) + 1024
	if m.Media != nil {
		n += proto.Size(m.Media.payload.(proto.Message))
	}
	if d.bytes+n > discoveryLimit {
		d.partial = true
		return
	}
	d.bytes += n
	d.messages[key] = m
	c.addSourceLocked(Source{Ref: m.Source})
}
func (c *Client) captureNotification(n *waE2E.HistorySyncNotification) {
	copy := proto.Clone(n).(*waE2E.HistorySyncNotification)
	// Inline content cannot be fetched later without retaining unapproved history.
	// Retain only bounded download metadata while waiting for approval.
	copy.InitialHistBootstrapInlinePayload = nil
	if proto.Size(copy) > 64<<10 {
		return
	}
	c.discoveryMu.Lock()
	if len(c.notifications) < 32 {
		c.notifications = append(c.notifications, copy)
	} else if c.discovery != nil {
		c.discovery.partial = true
	}
	active := c.discovery != nil && c.discoveryValid(c.discovery.id)
	c.discoveryMu.Unlock()
	c.selection.RLock()
	selected := len(c.chats) > 0
	c.selection.RUnlock()
	if selected && !active {
		go c.loadSelectedHistory()
	}
}
func (c *Client) loadSelectedHistory() {
	ctx, done, err := c.operation(c.ctx)
	if err != nil {
		return
	}
	defer done()
	c.discoveryMu.Lock()
	if c.discovery != nil {
		c.discoveryMu.Unlock()
		return
	}
	notifications := c.notifications
	c.notifications = nil
	c.discoveryMu.Unlock()
	for _, n := range notifications {
		h, err := c.downloadHistory(ctx, n)
		if err != nil {
			c.emit(Event{Kind: "history_incomplete"})
			continue
		}
		c.history(ctx, h)
	}
}
func (c *Client) downloadHistory(ctx context.Context, n *waE2E.HistorySyncNotification) (*waHistorySync.HistorySync, error) {
	data := n.GetInitialHistBootstrapInlinePayload()
	var err error
	if data == nil {
		data, err = c.wire.Download(ctx, n)
		if err != nil {
			return nil, err
		}
	}
	zr, err := zlib.NewReader(bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	defer zr.Close()
	raw, err := io.ReadAll(io.LimitReader(zr, discoveryLimit+1))
	if err != nil {
		return nil, err
	}
	if len(raw) > discoveryLimit {
		return nil, ErrMediaTooLarge
	}
	var h waHistorySync.HistorySync
	if err = proto.Unmarshal(raw, &h); err != nil {
		return nil, err
	}
	return &h, nil
}

// LoadDiscoveryHistory downloads buffered notifications only after approval.
// Decompression is bounded as well as the encrypted network response.
func (c *Client) LoadDiscoveryHistory(parent context.Context, id string) error {
	ctx, done, err := c.discoveryOperation(parent, id)
	if err != nil {
		return err
	}
	defer done()
	c.discoveryMu.Lock()
	notifications := c.notifications
	c.notifications = nil
	c.discoveryMu.Unlock()
	for _, n := range notifications {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		history, err := c.downloadHistory(ctx, n)
		if err != nil {
			c.discoveryGap(id, "history_download_incomplete_or_size_limited")
			continue
		}
		if ctx.Err() != nil {
			return ctx.Err()
		}
		c.history(ctx, history)
	}
	return ctx.Err()
}
func (c *Client) discoveryGap(id, gap string) {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if c.discoveryValid(id) {
		c.discovery.gaps = append(c.discovery.gaps, gap)
	}
}
func (c *Client) history(ctx context.Context, h *waHistorySync.HistorySync) {
	for _, conv := range h.GetConversations() {
		if ctx.Err() != nil {
			return
		}
		jid, err := types.ParseJID(conv.GetID())
		if err != nil {
			continue
		}
		alt, _ := types.ParseJID(conv.GetPnJID())
		source := c.source(ctx, types.MessageSource{Chat: jid, SenderAlt: alt})
		c.discoveryMu.Lock()
		if ctx.Err() == nil && c.discovery != nil && c.discoveryValid(c.discovery.id) && source.ID != "" {
			c.addSourceLocked(Source{Ref: source, Names: []string{conv.GetName()}})
		}
		c.discoveryMu.Unlock()
		for _, item := range conv.GetMessages() {
			msg, err := c.protocol.ParseWebMessage(jid, item.GetMessage())
			if err != nil {
				continue
			}
			msg.Info.SenderAlt, msg.Info.RecipientAlt = alt, alt
			c.message(ctx, msg, true)
		}
	}
}
func (c *Client) Buffered(parent context.Context, id string) ([]Message, []string, error) {
	_, done, err := c.discoveryOperation(parent, id)
	if err != nil {
		return nil, nil, err
	}
	defer done()
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) {
		return nil, nil, ErrDiscoveryExpired
	}
	out := []Message{}
	for _, m := range c.discovery.messages {
		out = append(out, *m)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Timestamp.Equal(out[j].Timestamp) {
			return messageKey(&out[i]) < messageKey(&out[j])
		}
		return out[i].Timestamp.Before(out[j].Timestamp)
	})
	gaps := append([]string{"available_history_only_completeness_unknown"}, c.discovery.gaps...)
	if c.discovery.partial {
		gaps = append(gaps, "memory_limit_partial")
	}
	return out, gaps, nil
}
func (c *Client) RequestOlder(parent context.Context, id string, source SourceRef) error {
	ctx, done, err := c.discoveryOperation(parent, id)
	if err != nil {
		return err
	}
	defer done()
	jid, err := source.JID()
	if err != nil {
		return err
	}
	if source.Kind == "channel" {
		return c.pollChannel(ctx, source, true)
	}
	c.discoveryMu.Lock()
	var anchor *Message
	for _, m := range c.discovery.messages {
		if m.Source == source && (anchor == nil || m.Timestamp.Before(anchor.Timestamp)) {
			copy := *m
			anchor = &copy
		}
	}
	c.discoveryMu.Unlock()
	if anchor == nil {
		return errors.New("missing_history_anchor; available history is incomplete")
	}
	info := &types.MessageInfo{MessageSource: types.MessageSource{Chat: jid, IsFromMe: anchor.FromMe, IsGroup: source.Kind == "group"}, ID: anchor.ID, Timestamp: anchor.Timestamp}
	if source.Kind == "group" {
		info.Sender, _ = types.ParseJID(anchor.Sender)
	}
	_, err = c.catalog.SendPeerMessage(ctx, c.catalog.BuildHistorySyncRequest(info, 50))
	return err
}
func (c *Client) DiscoveryImage(parent context.Context, id string, source SourceRef, messageID string) ([]byte, string, error) {
	ctx, done, err := c.discoveryOperation(parent, id)
	if err != nil {
		return nil, "", err
	}
	defer done()
	key := source.Key() + "/" + messageID
	c.discoveryMu.Lock()
	if !c.discoveryValid(id) {
		c.discoveryMu.Unlock()
		return nil, "", ErrDiscoveryExpired
	}
	m := c.discovery.messages[key]
	cached := c.discovery.images[key]
	c.discoveryMu.Unlock()
	if m == nil || m.Kind != "image" || m.Media == nil {
		return nil, "", errors.New("image unavailable in this source")
	}
	if cached != nil {
		return append([]byte(nil), cached...), m.Media.MIME, nil
	}
	data, err := c.download(ctx, m.Media, false)
	if err != nil {
		return nil, "", errors.New("image unavailable or download incomplete")
	}
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) || ctx.Err() != nil {
		return nil, "", ErrDiscoveryExpired
	}
	if c.discovery.mediaBytes+len(data) > 32<<20 {
		c.discovery.partial = true
		return nil, "", ErrMediaTooLarge
	}
	c.discovery.mediaBytes += len(data)
	c.discovery.images[key] = data
	return append([]byte(nil), data...), m.Media.MIME, nil
}
func (c *Client) RetrievedImage(id string, m Message) []byte {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) {
		return nil
	}
	return append([]byte(nil), c.discovery.images[messageKey(&m)]...)
}

// PollChannels catches up selected Channels without following new ones.
func (c *Client) PollChannels(parent context.Context) error {
	ctx, done, err := c.operation(parent)
	if err != nil {
		return err
	}
	defer done()
	c.selection.RLock()
	refs := []SourceRef{}
	for id := range c.chats {
		s := SourceRef{"channel", id}
		if _, err := s.JID(); err == nil {
			refs = append(refs, s)
		}
	}
	c.selection.RUnlock()
	errs := []error{}
	for _, s := range refs {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if err := c.pollChannel(ctx, s, false); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}
func (c *Client) pollChannel(ctx context.Context, s SourceRef, older bool) error {
	ctx, cancel := context.WithTimeout(ctx, 50*time.Second)
	defer cancel()
	jid, err := s.JID()
	if err != nil {
		return err
	}
	before := types.MessageServerID(0)
	if older {
		c.discoveryMu.Lock()
		if c.discovery != nil {
			for _, m := range c.discovery.messages {
				if m.Source == s && m.ServerID > 0 && (before == 0 || m.ServerID < before) {
					before = m.ServerID
				}
			}
		}
		c.discoveryMu.Unlock()
	}

	c.channelMu.Lock()
	defer c.channelMu.Unlock()
	high := c.channelHigh[s.ID]
	if !older {
		before = c.channelBefore[s.ID]
	}
	latest := c.channelPendingHigh[s.ID]
	for page := 0; page < 20; page++ {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if !older && !c.selected(s.ID) {
			return ErrChatNotSelected
		}
		list, err := c.catalog.GetNewsletterMessages(ctx, jid, &whatsmeow.GetNewsletterMessagesParams{Count: 50, Before: before})
		if err != nil {
			return err
		}
		reached := len(list) < 50
		next := types.MessageServerID(0)
		for _, m := range list {
			if m.MessageServerID > latest {
				latest = m.MessageServerID
			}
			if next == 0 || m.MessageServerID < next {
				next = m.MessageServerID
			}
			if !older && high > 0 && m.MessageServerID <= high {
				reached = true
				continue
			}
			if ctx.Err() != nil {
				return ctx.Err()
			}
			id := m.MessageID
			if id == "" {
				id = strconv.Itoa(int(m.MessageServerID))
			}
			c.message(ctx, &events.Message{Info: types.MessageInfo{MessageSource: types.MessageSource{Chat: jid, Sender: jid}, ID: id, Timestamp: m.Timestamp, ServerID: m.MessageServerID}, Message: m.Message}, true)
		}
		if older {
			return nil
		}
		if reached || next == 0 {
			c.emit(Event{Kind: "channel_checkpoint", ChannelCheckpoint: &ChannelCheckpoint{Source: s, High: int(latest)}})
			c.channelHigh[s.ID] = latest
			delete(c.channelBefore, s.ID)
			delete(c.channelPendingHigh, s.ID)
			return nil
		}
		if next == before {
			return errors.New("channel_catchup_incomplete_provider_cursor_did_not_advance")
		}
		before = next
	}
	c.channelBefore[s.ID] = before
	c.channelPendingHigh[s.ID] = latest
	return errors.New("channel_catchup_partial_continues_next_poll")
}
