package whatsapp

import (
	"context"
	"errors"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"sort"
	"strings"
	"time"
)

// SourceRef separates conversation identity from the sender of a message.
type SourceRef struct {
	Kind string `json:"kind"` // personal, group, channel
	ID   string `json:"id"`   // exact E.164 or canonical protocol ID
}

func (s SourceRef) JID() (types.JID, error) {
	if s.Kind == "personal" {
		return PhoneJID(s.ID)
	}
	j, err := types.ParseJID(s.ID)
	if err != nil || j.String() != s.ID || j.User == "" || j.Device != 0 {
		return types.EmptyJID, errors.New("canonical source ID required")
	}
	if len(j.User) > 40 || strings.Count(j.User, "-") > 1 || strings.HasPrefix(j.User, "-") || strings.HasSuffix(j.User, "-") {
		return types.EmptyJID, errors.New("invalid protocol source ID")
	}
	for _, ch := range j.User {
		if ch < '0' || ch > '9' {
			if s.Kind != "group" || ch != '-' {
				return types.EmptyJID, errors.New("invalid protocol source ID")
			}
		}
	}
	if s.Kind == "group" && j.Server == types.GroupServer || s.Kind == "channel" && j.Server == types.NewsletterServer {
		return j, nil
	}
	return types.EmptyJID, errors.New("invalid source kind or ID")
}
func (s SourceRef) Key() string { return s.Kind + ":" + s.ID }
func (c *Client) SetSources(sources []SourceRef) error {
	ids := make([]string, 0, len(sources))
	for _, s := range sources {
		if _, err := s.JID(); err != nil {
			return err
		}
		ids = append(ids, s.ID)
	}
	c.selection.Lock()
	defer c.selection.Unlock()
	c.chats = map[string]struct{}{}
	for _, id := range ids {
		c.chats[id] = struct{}{}
	}
	return nil
}

type Source struct {
	DisplayName string `json:"display_name"`
	Verified    bool   `json:"verified"`
	Followers   *int   `json:"followers,omitempty"`
	avatarURL   string
	Ref         SourceRef `json:"source"`
	Names       []string  `json:"names"`
}

func (c *Client) source(ctx context.Context, src types.MessageSource) SourceRef {
	j := src.Chat.ToNonAD()
	if src.IsGroup && j.Server != types.GroupServer {
		return SourceRef{}
	}
	if j.Server == types.GroupServer {
		return SourceRef{"group", j.String()}
	}
	if j.Server == types.NewsletterServer {
		return SourceRef{"channel", j.String()}
	}
	if j.Server == types.HiddenUserServer {
		alt := src.SenderAlt
		if src.IsFromMe {
			alt = src.RecipientAlt
		}
		if alt.Server == types.DefaultUserServer {
			j = alt.ToNonAD()
		} else if c.device.LIDs != nil {
			j, _ = c.device.LIDs.GetPNForLID(ctx, j)
		}
	}
	if j.Server == types.DefaultUserServer {
		s := SourceRef{"personal", "+" + j.User}
		if _, err := s.JID(); err == nil {
			return s
		}
	}
	return SourceRef{}
}

// Enumerate only existing contacts, joined groups and followed Channels. It
// never joins, follows, sends, or creates workshop clients.
func (c *Client) Enumerate(parent context.Context, id string) ([]Source, []string, error) {
	return c.EnumerateKind(parent, id, "chats")
}

// EnumerateKind avoids unrelated network requests. Independent catalogs run in
// parallel, and successful metadata stays in this temporary session for a minute.
func (c *Client) EnumerateKind(parent context.Context, id, kind string) ([]Source, []string, error) {
	ctx, done, err := c.discoveryOperation(parent, id)
	if err != nil {
		return nil, nil, err
	}
	defer done()
	kinds := []string{kind}
	if kind == "chats" || kind == "" {
		kinds = []string{"personal", "group"}
	}
	if kind == "all" {
		kinds = []string{"personal", "group", "channel"}
	}
	type result struct {
		kind    string
		sources []Source
		gaps    []string
	}
	results := make(chan result, len(kinds))
	for _, wanted := range kinds {
		if wanted != "personal" && wanted != "group" && wanted != "channel" {
			return nil, nil, errors.New("invalid source kind")
		}
		go func(k string) { sources, gaps := c.catalogSources(ctx, id, k); results <- result{k, sources, gaps} }(wanted)
	}
	gaps := []string{}
	allowed := map[string]bool{}
	for range kinds {
		r := <-results
		gaps = append(gaps, r.gaps...)
		for _, source := range r.sources {
			allowed[source.Ref.Key()] = true
		}
	}
	if ctx.Err() != nil {
		return nil, nil, ctx.Err()
	}
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) || ctx.Err() != nil {
		return nil, nil, ErrDiscoveryExpired
	}
	out := []Source{}
	for key, s := range c.discovery.sources {
		if (kind == "chats" || kind == "") && s.Ref.Kind == "channel" {
			continue
		}
		if kind != "all" && kind != "chats" && kind != "" && s.Ref.Kind != kind {
			continue
		}
		if s.Ref.ID == c.SavedPhone() {
			continue
		}
		if s.Ref.Kind != "personal" && !allowed[key] {
			continue
		}
		out = append(out, s)
	}
	sort.Slice(out, func(i, j int) bool {
		a, b := out[i], out[j]
		if a.Ref.Kind != b.Ref.Kind {
			return a.Ref.Kind == "personal" || a.Ref.Kind == "group" && b.Ref.Kind == "channel"
		}
		return a.Ref.ID < b.Ref.ID
	})
	if c.discovery.partial {
		gaps = append(gaps, "memory_limit_partial")
	}
	return out, gaps, nil
}
func (c *Client) catalogSources(parent context.Context, id, kind string) ([]Source, []string) {
	c.discoveryMu.Lock()
	if !c.discoveryValid(id) {
		c.discoveryMu.Unlock()
		return nil, []string{"discovery_expired"}
	}
	if cached, ok := c.discovery.catalogs[kind]; ok && time.Since(cached.at) < time.Minute {
		sources := []Source{}
		for _, key := range cached.keys {
			if source, ok := c.discovery.sources[key]; ok {
				sources = append(sources, source)
			}
		}
		gaps := append([]string(nil), cached.gaps...)
		c.discoveryMu.Unlock()
		return sources, gaps
	}
	c.discoveryMu.Unlock()
	ctx, cancel := context.WithTimeout(parent, 5*time.Second)
	defer cancel()
	sources := []Source{}
	gaps := []string{}
	switch kind {
	case "personal":
		if c.device.Contacts == nil {
			gaps = append(gaps, "contacts_unavailable")
			break
		}
		contacts, err := c.device.Contacts.GetAllContacts(ctx)
		if err != nil {
			gaps = append(gaps, "contacts_unavailable")
		}
		unresolved := false
		for jid, n := range contacts {
			if ctx.Err() != nil {
				gaps = append(gaps, "contacts_incomplete")
				break
			}
			ref := c.source(ctx, types.MessageSource{Chat: jid})
			if ref.ID == "" {
				unresolved = true
				continue
			}
			names := []string{}
			for _, name := range []string{n.FullName, n.FirstName, n.PushName, n.BusinessName} {
				if strings.TrimSpace(name) != "" {
					names = append(names, name)
				}
			}
			if ref.ID != c.SavedPhone() {
				sources = append(sources, Source{Ref: ref, Names: names})
			}
		}
		if unresolved {
			gaps = append(gaps, "unresolved_contact_identity")
		}
	case "group":
		groups, err := c.catalog.GetJoinedGroups(ctx)
		if err != nil {
			gaps = append(gaps, "groups_unavailable")
		}
		for _, g := range groups {
			sources = append(sources, Source{Ref: SourceRef{"group", g.JID.String()}, Names: []string{g.Name}, DisplayName: g.Name})
		}
	case "channel":
		channels, err := c.catalog.GetSubscribedNewsletters(ctx)
		if err != nil {
			gaps = append(gaps, "channels_unavailable")
		}
		for _, ch := range channels {
			sources = append(sources, channelSource(ch))
		}
	}
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) || parent.Err() != nil {
		return nil, []string{"discovery_expired"}
	}
	keys := []string{}
	for _, source := range sources {
		c.addSourceLocked(source)
		if _, ok := c.discovery.sources[source.Ref.Key()]; ok {
			keys = append(keys, source.Ref.Key())
		}
	}
	// Failed providers are retried on the next request rather than cached as empty.
	if len(gaps) == 0 && kind != "personal" {
		c.discovery.catalogs[kind] = catalogCache{at: time.Now(), keys: keys}
	}
	return sources, gaps
}

// Read-only account discovery operations and primary-device history requests.
type sourceCatalog interface {
	GetProfilePictureInfo(context.Context, types.JID, *whatsmeow.GetProfilePictureParams) (*types.ProfilePictureInfo, error)
	GetNewsletterInfo(context.Context, types.JID) (*types.NewsletterMetadata, error)
	GetJoinedGroups(context.Context) ([]*types.GroupInfo, error)
	GetSubscribedNewsletters(context.Context) ([]*types.NewsletterMetadata, error)
	GetNewsletterMessages(context.Context, types.JID, *whatsmeow.GetNewsletterMessagesParams) ([]*types.NewsletterMessage, error)
	BuildHistorySyncRequest(*types.MessageInfo, int) *waE2E.Message
	SendPeerMessage(context.Context, *waE2E.Message) (whatsmeow.SendResponse, error)
}

// Restore a selected Channel's last retained server ID after process restart.
func (c *Client) SetChannelCursors(cursors map[string]int) {
	c.channelMu.Lock()
	defer c.channelMu.Unlock()
	for id, high := range cursors {
		if types.MessageServerID(high) > c.channelHigh[id] {
			c.channelHigh[id] = types.MessageServerID(high)
		}
	}
}

func channelSource(ch *types.NewsletterMetadata) Source {
	source := Source{Ref: SourceRef{"channel", ch.ID.String()}, Names: []string{ch.ThreadMeta.Name.Text}, DisplayName: ch.ThreadMeta.Name.Text, Verified: ch.ThreadMeta.VerificationState == types.NewsletterVerificationStateVerified, avatarURL: channelPicture(ch)}
	if ch.ThreadMeta.SubscriberCount > 0 {
		count := ch.ThreadMeta.SubscriberCount
		source.Followers = &count
	}
	return source
}
func channelPicture(ch *types.NewsletterMetadata) string {
	if ch == nil {
		return ""
	}
	if ch.ThreadMeta.Preview.URL != "" {
		return ch.ThreadMeta.Preview.URL
	}
	if ch.ThreadMeta.Picture != nil {
		return ch.ThreadMeta.Picture.URL
	}
	return ""
}
