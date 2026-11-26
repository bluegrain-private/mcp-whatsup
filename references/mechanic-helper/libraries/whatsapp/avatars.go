package whatsapp

import (
	"bytes"
	"context"
	"errors"
	"go.mau.fi/whatsmeow"
	"image"
	_ "image/gif"
	_ "image/jpeg"
	_ "image/png"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"
)

type Avatar struct {
	Data []byte
	MIME string
}

const maxAvatarBytes = 512 << 10

func avatarURLAllowed(raw string) bool {
	uri, err := url.Parse(raw)
	if err != nil || uri.Scheme != "https" || uri.User != nil || uri.Port() != "" && uri.Port() != "443" {
		return false
	}
	host := strings.ToLower(uri.Hostname())
	for _, domain := range []string{"whatsapp.net", "whatsapp.com", "fbcdn.net", "fbsbx.com"} {
		if host == domain || strings.HasSuffix(host, "."+domain) {
			return true
		}
	}
	return false
}

// SourceAvatar returns the actual WhatsApp profile/channel icon, never a chat
// attachment or an administrator's personal profile picture for a Channel.
func (c *Client) SourceAvatar(parent context.Context, id string, source SourceRef) (Avatar, error) {
	ctx, done, err := c.discoveryOperation(parent, id)
	if err != nil {
		return Avatar{}, err
	}
	defer done()
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	c.discoveryMu.Lock()
	if !c.discoveryValid(id) {
		c.discoveryMu.Unlock()
		return Avatar{}, ErrDiscoveryExpired
	}
	cached, ok := c.discovery.avatars[source.Key()]
	metadata, known := c.discovery.sources[source.Key()]
	c.discoveryMu.Unlock()
	if !known {
		return Avatar{}, errors.New("unknown source")
	}
	if ok {
		return Avatar{append([]byte(nil), cached.Data...), cached.MIME}, nil
	}
	jid, err := source.JID()
	if err != nil {
		return Avatar{}, err
	}
	raw := metadata.avatarURL
	if raw == "" {
		if source.Kind == "channel" {
			info, err := c.catalog.GetNewsletterInfo(ctx, jid)
			if err != nil {
				return Avatar{}, errors.New("channel icon unavailable")
			}
			raw = channelPicture(info)
		} else {
			info, err := c.catalog.GetProfilePictureInfo(ctx, jid, &whatsmeow.GetProfilePictureParams{Preview: true})
			if err != nil || info == nil {
				return Avatar{}, errors.New("profile picture unavailable")
			}
			raw = info.URL
		}
	}
	if !avatarURLAllowed(raw) {
		return Avatar{}, errors.New("source picture unavailable")
	}
	client := c.avatarHTTP
	if client == nil {
		client = &http.Client{Timeout: 5 * time.Second, CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if len(via) >= 3 || !avatarURLAllowed(req.URL.String()) {
				return errors.New("invalid picture redirect")
			}
			return nil
		}}
	}
	request, err := http.NewRequestWithContext(ctx, "GET", raw, nil)
	if err != nil {
		return Avatar{}, errors.New("source picture unavailable")
	}
	response, err := client.Do(request)
	if err != nil {
		return Avatar{}, errors.New("source picture unavailable")
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK || response.ContentLength > maxAvatarBytes {
		return Avatar{}, errors.New("source picture unavailable")
	}
	data, err := io.ReadAll(io.LimitReader(response.Body, maxAvatarBytes+1))
	if err != nil || len(data) > maxAvatarBytes {
		return Avatar{}, ErrMediaTooLarge
	}
	config, format, err := image.DecodeConfig(bytes.NewReader(data))
	if err != nil || config.Width < 1 || config.Height < 1 || config.Width > 2048 || config.Height > 2048 {
		return Avatar{}, errors.New("invalid source picture")
	}
	mime := "image/" + format
	if format == "jpg" {
		mime = "image/jpeg"
	}
	avatar := Avatar{data, mime}
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) || ctx.Err() != nil {
		return Avatar{}, ErrDiscoveryExpired
	}
	if existing, ok := c.discovery.avatars[source.Key()]; ok {
		return Avatar{append([]byte(nil), existing.Data...), existing.MIME}, nil
	}
	if c.discovery.mediaBytes+len(data) > 32<<20 {
		c.discovery.partial = true
		return Avatar{}, ErrMediaTooLarge
	}
	c.discovery.mediaBytes += len(data)
	c.discovery.avatars[source.Key()] = avatar
	return Avatar{append([]byte(nil), data...), mime}, nil
}
func (c *Client) RetrievedAvatar(id string, source SourceRef) Avatar {
	c.discoveryMu.Lock()
	defer c.discoveryMu.Unlock()
	if !c.discoveryValid(id) {
		return Avatar{}
	}
	avatar := c.discovery.avatars[source.Key()]
	return Avatar{append([]byte(nil), avatar.Data...), avatar.MIME}
}
