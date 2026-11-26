package whatsapp

import (
	"bytes"
	"context"
	"encoding/json"
	"go.mau.fi/whatsmeow/types"
	"image"
	"image/png"
	"io"
	"net/http"
	"strings"
	"sync/atomic"
	"testing"
)

type avatarTransport struct {
	data  []byte
	calls atomic.Int32
}

func (t *avatarTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	t.calls.Add(1)
	return &http.Response{StatusCode: 200, Header: http.Header{}, Body: io.NopCloser(bytes.NewReader(t.data)), ContentLength: int64(len(t.data))}, nil
}
func TestActualChannelIdentityAndTemporaryAvatar(t *testing.T) {
	c := openTest(t, Config{})
	_ = c.BeginDiscovery("visible")
	meta := &types.NewsletterMetadata{ID: types.NewJID("123", types.NewsletterServer), ThreadMeta: types.NewsletterThreadMetadata{Name: types.NewsletterText{Text: "Тaller 🚙 Noticias"}, VerificationState: types.NewsletterVerificationStateVerified, SubscriberCount: 1234, Preview: types.ProfilePictureInfo{URL: "https://pps.whatsapp.net/channel-icon"}}}
	source := channelSource(meta)
	if source.DisplayName != meta.ThreadMeta.Name.Text || !source.Verified || source.Followers == nil || *source.Followers != 1234 {
		t.Fatal(source)
	}
	c.discoveryMu.Lock()
	c.addSourceLocked(source)
	c.discoveryMu.Unlock()
	var encoded bytes.Buffer
	_ = png.Encode(&encoded, image.NewRGBA(image.Rect(0, 0, 2, 2)))
	transport := &avatarTransport{data: encoded.Bytes()}
	c.avatarHTTP = &http.Client{Transport: transport}
	avatar, err := c.SourceAvatar(context.Background(), "visible", source.Ref)
	if err != nil || avatar.MIME != "image/png" || !bytes.Equal(avatar.Data, encoded.Bytes()) {
		t.Fatal(avatar.MIME, err)
	}
	_, err = c.SourceAvatar(context.Background(), "visible", source.Ref)
	if err != nil || transport.calls.Load() != 1 {
		t.Fatal("avatar not reused", err, transport.calls.Load())
	}
	raw, _ := json.Marshal(source)
	if strings.Contains(string(raw), "pps.whatsapp.net") {
		t.Fatal("private provider URL exposed")
	}
	c.EndDiscovery("visible")
	if len(c.RetrievedAvatar("visible", source.Ref).Data) != 0 {
		t.Fatal("avatar survived cleanup")
	}
	if _, err := c.SourceAvatar(context.Background(), "visible", source.Ref); err == nil {
		t.Fatal("expired avatar reference reused")
	}
}
func TestAvatarURLRestrictsProviderHosts(t *testing.T) {
	for _, raw := range []string{"http://pps.whatsapp.net/icon", "https://127.0.0.1/icon", "https://pps.whatsapp.net.attacker.example/icon", "https://whatsapp.net@attacker.example/icon", "https://pps.whatsapp.net:9000/icon"} {
		if avatarURLAllowed(raw) {
			t.Fatal("allowed unsafe avatar URL", raw)
		}
	}
	if !avatarURLAllowed("https://pps.whatsapp.net/icon") {
		t.Fatal("provider picture rejected")
	}
}
