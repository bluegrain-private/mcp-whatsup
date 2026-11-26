package whatsapp

import (
	"context"
	"errors"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

type ChannelCheckpoint struct {
	Source SourceRef
	High   int
}
type Event struct {
	ChannelCheckpoint *ChannelCheckpoint
	Kind              string // connected, disconnected, paired, error, message, receipt
	Message           *Message
	Receipt           *Receipt
	Err               error
}
type Message struct {
	Source                                SourceRef
	Sender                                string
	ServerID                              types.MessageServerID
	ID, Chat, Text, Kind                  string // Chat is the selected E.164 phone number.
	Timestamp                             time.Time
	FromMe, Historical, Edited, Ephemeral bool
	Media                                 *Media
}
type Receipt struct {
	Chat, Type string
	IDs        []string
	Timestamp  time.Time
}

func (c *Client) emit(e Event) {
	if c.ctx.Err() == nil && c.config.OnEvent != nil {
		c.config.OnEvent(e)
	}
}

// Resolve LIDs through the protocol's authenticated mapping store, never by
// interpreting the numeric LID as a phone number or matching a display name.
func (c *Client) phone(ctx context.Context, source types.MessageSource) string {
	if source.IsGroup {
		return ""
	}
	jid := source.Chat.ToNonAD()
	if jid.Server == types.HiddenUserServer {
		alt := source.SenderAlt
		if source.IsFromMe {
			alt = source.RecipientAlt
		}
		if alt.Server == types.DefaultUserServer {
			jid = alt.ToNonAD()
		} else if c.device.LIDs != nil {
			var err error
			jid, err = c.device.LIDs.GetPNForLID(ctx, jid)
			if err != nil {
				return ""
			}
		}
	}
	if jid.Server != types.DefaultUserServer {
		return ""
	}
	phone := "+" + jid.User
	if _, err := PhoneJID(phone); err != nil || !c.selected(phone) {
		return ""
	}
	return phone
}

func (c *Client) handleEvent(raw any) {
	ctx, done, err := c.operation(c.ctx)
	if err != nil {
		return
	}
	defer done()
	switch e := raw.(type) {
	case *events.Connected:
		c.emit(Event{Kind: "connected"})
	case *events.Disconnected:
		c.emit(Event{Kind: "disconnected"})
	case *events.PairSuccess:
		c.emit(Event{Kind: "paired"})
	case events.PermanentDisconnect:
		err := errors.New(e.PermanentDisconnectDescription())
		select {
		case c.terminal <- err:
		default:
		}
		c.EndDiscovery("")
		c.emit(Event{Kind: "revoked", Err: err})
	case *events.Message:
		c.message(ctx, e, false)
	case *events.UndecryptableMessage:
		if c.phone(ctx, e.Info.MessageSource) != "" {
			c.emit(Event{Kind: "error", Err: errors.New("selected chat message could not be decrypted")})
		}
	case *events.Receipt:
		phone := c.phone(ctx, e.MessageSource)
		if phone == "" {
			return
		}
		ids := make([]string, len(e.MessageIDs))
		for i, id := range e.MessageIDs {
			ids[i] = string(id)
		}
		c.emit(Event{Kind: "receipt", Receipt: &Receipt{Chat: phone, Type: string(e.Type), IDs: ids, Timestamp: e.Timestamp}})
	case *events.HistorySync:
		if e.Data == nil || (!c.config.EnableHistory && !c.discoveryActive()) {
			return
		}
		c.history(ctx, e.Data)
	}
}

func (c *Client) message(ctx context.Context, e *events.Message, historical bool) {
	if ctx.Err() != nil || e == nil || e.Message == nil || e.Info.ID == "" {
		return
	}
	if n := e.Message.GetProtocolMessage().GetHistorySyncNotification(); n != nil {
		c.captureNotification(n)
		return
	}
	source := c.source(ctx, e.Info.MessageSource)
	phone := source.ID
	if phone == "" || (!c.selected(phone) && !c.discoveryActive()) {
		return
	}
	// View-once content is deliberately not exposed as retained evidence.
	if e.IsViewOnce {
		return
	}
	m := &Message{Source: source, Sender: e.Info.Sender.ToNonAD().String(), ServerID: e.Info.ServerID, ID: string(e.Info.ID), Chat: phone, Timestamp: e.Info.Timestamp,
		FromMe: e.Info.IsFromMe, Historical: historical, Edited: e.IsEdit, Ephemeral: e.IsEphemeral, Kind: "unsupported"}
	p := e.Message
	if p.Conversation != nil {
		m.Kind, m.Text = "text", p.GetConversation()
	}
	if p.ExtendedTextMessage != nil {
		m.Kind, m.Text = "text", p.GetExtendedTextMessage().GetText()
	}
	var payload whatsmeow.DownloadableMessage
	var size uint64
	var mime, filename string
	switch {
	case p.ImageMessage != nil:
		v := p.ImageMessage
		m.Kind, m.Text = "image", v.GetCaption()
		payload, size, mime = v, v.GetFileLength(), v.GetMimetype()
	case p.VideoMessage != nil:
		v := p.VideoMessage
		m.Kind, m.Text = "video", v.GetCaption()
		payload, size, mime = v, v.GetFileLength(), v.GetMimetype()
	case p.AudioMessage != nil:
		v := p.AudioMessage
		m.Kind = "audio"
		payload, size, mime = v, v.GetFileLength(), v.GetMimetype()
	case p.DocumentMessage != nil:
		v := p.DocumentMessage
		m.Kind, m.Text = "document", v.GetCaption()
		payload, size, mime, filename = v, v.GetFileLength(), v.GetMimetype(), v.GetFileName()
	case p.StickerMessage != nil:
		v := p.StickerMessage
		m.Kind = "sticker"
		payload, size, mime = v, v.GetFileLength(), v.GetMimetype()
	}
	if payload != nil {
		// Copy only the selected attachment; never retain the complete raw event.
		payload = proto.Clone(payload.(proto.Message)).(whatsmeow.DownloadableMessage)
		m.Media = &Media{Kind: m.Kind, MIME: mime, Filename: filename, Size: size, owner: c, phone: phone, payload: payload}
	}
	c.bufferMessage(ctx, m)
	if e.Info.PushName != "" && source.Kind == "personal" {
		c.discoveryMu.Lock()
		if ctx.Err() == nil && c.discovery != nil && c.discoveryValid(c.discovery.id) {
			old := c.discovery.sources[source.Key()]
			if len(old.Names) == 0 {
				c.addSourceLocked(Source{Ref: source, Names: []string{e.Info.PushName}})
			}
		}
		c.discoveryMu.Unlock()
	}
	if c.selected(phone) {
		c.emit(Event{Kind: "message", Message: m})
	}
}

func (c *Client) discoveryActive() bool {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	return c.discovery != nil && c.discoveryValid(c.discovery.id)
}
