package whatsapp

import (
	"context"
	"errors"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
	"sync/atomic"
	"testing"
	"time"
)

func discoveryMessage(chat, id, text string, fromMe bool) *events.Message {
	jid, _ := types.ParseJID(chat)
	return &events.Message{Info: types.MessageInfo{MessageSource: types.MessageSource{Chat: jid, Sender: types.NewJID("18095550099", types.DefaultUserServer), IsFromMe: fromMe, IsGroup: jid.Server == types.GroupServer}, ID: id, Timestamp: time.Now()}, Message: &waE2E.Message{Conversation: proto.String(text)}}
}
func TestDiscoveryIsTemporaryAndSelectedSourcesContinue(t *testing.T) {
	var delivered []Message
	c := openTest(t, Config{OnEvent: func(e Event) {
		if e.Message != nil {
			delivered = append(delivered, *e.Message)
		}
	}})
	c.wire = &fakeTransport{data: []byte("pixels")}
	unselected := discoveryMessage("18095550123@s.whatsapp.net", "m", "private", true)
	c.handleEvent(unselected)
	if len(delivered) != 0 {
		t.Fatal("unapproved content delivered")
	}
	if err := c.BeginDiscovery("approved"); err != nil {
		t.Fatal(err)
	}
	c.handleEvent(unselected)
	photo := discoveryMessage("18095550456@s.whatsapp.net", "photo", "", true)
	photo.Message = &waE2E.Message{ImageMessage: &waE2E.ImageMessage{Mimetype: proto.String("image/jpeg")}}
	c.handleEvent(photo)
	list, _, err := c.Buffered(context.Background(), "approved")
	if err != nil || len(list) != 2 || len(delivered) != 0 {
		t.Fatal(list, err)
	}
	source := SourceRef{"personal", "+18095550456"}
	if _, _, err := c.DiscoveryImage(context.Background(), "approved", SourceRef{"personal", selectedPhone}, "photo"); err == nil {
		t.Fatal("image crossed conversations")
	}
	if b, _, err := c.DiscoveryImage(context.Background(), "approved", source, "photo"); err != nil || string(b) != "pixels" {
		t.Fatal(string(b), err)
	}
	if err := c.SetSources([]SourceRef{source, {"group", "12036300000@g.us"}, {"channel", "12036300000@newsletter"}}); err != nil {
		t.Fatal(err)
	}
	c.EndDiscovery("approved")
	if c.discovery != nil || len(c.notifications) != 0 {
		t.Fatal("temporary data retained")
	}
	if _, _, err := c.Buffered(context.Background(), "approved"); !errors.Is(err, ErrDiscoveryExpired) {
		t.Fatal(err)
	}
	c.handleEvent(photo)
	c.handleEvent(discoveryMessage("12036300000@g.us", "same", "group", false))
	c.handleEvent(discoveryMessage("12036300000@newsletter", "same", "channel", false))
	if len(delivered) != 3 || delivered[1].Source.Kind != "group" || delivered[1].Sender == delivered[1].Chat || delivered[2].Source.Kind != "channel" {
		t.Fatal(delivered)
	}
	_ = c.SetSources(nil)
	c.handleEvent(photo)
	if len(delivered) != 3 {
		t.Fatal("removed source delivered")
	}
}
func TestDiscoveryLimitsExpirationAndMissingAnchors(t *testing.T) {
	c := openTest(t, Config{})
	c.captureNotification(&waE2E.HistorySyncNotification{DirectPath: proto.String("/history"), InitialHistBootstrapInlinePayload: []byte("do not retain before consent")})
	if len(c.notifications) != 1 || c.notifications[0].InitialHistBootstrapInlinePayload != nil {
		t.Fatal("unapproved inline history retained")
	}
	_ = c.BeginDiscovery("first")
	if len(c.notifications) != 1 {
		t.Fatal("link notification lost at approval")
	}
	if err := c.RequestOlder(context.Background(), "first", SourceRef{"personal", selectedPhone}); err == nil {
		t.Fatal("invented history anchor")
	}
	c.discoveryMu.Lock()
	c.discovery.bytes = discoveryLimit
	c.discoveryMu.Unlock()
	c.handleEvent(discoveryMessage("18095550123@s.whatsapp.net", "limit", "private", false))
	messages, gaps, err := c.Buffered(context.Background(), "first")
	if err != nil || len(messages) != 0 || len(gaps) < 2 {
		t.Fatal(messages, gaps, err)
	}
	c.discoveryMu.Lock()
	c.discovery.last = time.Now().Add(-31 * time.Minute)
	c.discoveryMu.Unlock()
	if _, _, err := c.Buffered(context.Background(), "first"); !errors.Is(err, ErrDiscoveryExpired) {
		t.Fatal(err)
	}
	_ = c.BeginDiscovery("second")
	if _, _, err := c.Buffered(context.Background(), "first"); !errors.Is(err, ErrDiscoveryExpired) {
		t.Fatal("old session reused", err)
	}
}

type cancellingDownload struct {
	*fakeTransport
	started chan struct{}
}

func (f *cancellingDownload) Download(ctx context.Context, _ whatsmeow.DownloadableMessage) ([]byte, error) {
	close(f.started)
	<-ctx.Done()
	return []byte("late pixels"), nil
}
func TestDiscoveryCancellationRejectsLateImage(t *testing.T) {
	c := openTest(t, Config{})
	_ = c.BeginDiscovery("approved")
	photo := discoveryMessage("18095550123@s.whatsapp.net", "photo", "", true)
	photo.Message = &waE2E.Message{ImageMessage: &waE2E.ImageMessage{Mimetype: proto.String("image/jpeg")}}
	c.handleEvent(photo)
	wire := &cancellingDownload{fakeTransport: &fakeTransport{}, started: make(chan struct{})}
	c.wire = wire
	result := make(chan error, 1)
	go func() {
		_, _, err := c.DiscoveryImage(context.Background(), "approved", SourceRef{"personal", selectedPhone}, "photo")
		result <- err
	}()
	<-wire.started
	c.EndDiscovery("approved")
	if err := <-result; err == nil {
		t.Fatal("late download accepted")
	}
	if c.discovery != nil {
		t.Fatal("late data retained")
	}
}

type catalogFixture struct {
	protocol  *whatsmeow.Client
	before    []types.MessageServerID
	requested int
	anchor    *types.MessageInfo
	messages  []*types.NewsletterMessage
}

func (f *catalogFixture) GetJoinedGroups(context.Context) ([]*types.GroupInfo, error) {
	return nil, nil
}
func (f *catalogFixture) GetSubscribedNewsletters(context.Context) ([]*types.NewsletterMetadata, error) {
	return nil, nil
}
func (f *catalogFixture) GetNewsletterMessages(ctx context.Context, jid types.JID, params *whatsmeow.GetNewsletterMessagesParams) ([]*types.NewsletterMessage, error) {
	f.before = append(f.before, params.Before)
	out := []*types.NewsletterMessage{}
	for _, m := range f.messages {
		if params.Before == 0 || m.MessageServerID < params.Before {
			out = append(out, m)
			if len(out) == params.Count {
				break
			}
		}
	}
	return out, nil
}
func (f *catalogFixture) BuildHistorySyncRequest(info *types.MessageInfo, count int) *waE2E.Message {
	f.anchor = info
	f.requested = count
	return f.protocol.BuildHistorySyncRequest(info, count)
}
func (f *catalogFixture) SendPeerMessage(context.Context, *waE2E.Message) (whatsmeow.SendResponse, error) {
	return whatsmeow.SendResponse{}, nil
}
func TestChannelCatchupPagesAndRestoresCheckpoint(t *testing.T) {
	delivered := []Message{}
	checkpoint := 0
	c := openTest(t, Config{OnEvent: func(e Event) {
		if e.Message != nil {
			delivered = append(delivered, *e.Message)
		}
		if e.ChannelCheckpoint != nil {
			checkpoint = e.ChannelCheckpoint.High
		}
	}})
	fixture := &catalogFixture{protocol: c.protocol}
	c.catalog = fixture
	for id := 123; id > 0; id-- {
		fixture.messages = append(fixture.messages, &types.NewsletterMessage{MessageServerID: types.MessageServerID(id), Timestamp: time.Now(), Message: &waE2E.Message{Conversation: proto.String("channel")}})
	}
	ref := SourceRef{"channel", "123@newsletter"}
	_ = c.SetSources([]SourceRef{ref})
	c.SetChannelCursors(map[string]int{ref.ID: 5})
	if err := c.PollChannels(context.Background()); err != nil {
		t.Fatal(err)
	}
	if len(delivered) != 118 || len(fixture.before) != 3 || checkpoint != 123 {
		t.Fatal(len(delivered), fixture.before, checkpoint)
	}
	if err := c.PollChannels(context.Background()); err != nil {
		t.Fatal(err)
	}
	if len(delivered) != 118 {
		t.Fatal("checkpoint replayed retained messages")
	}
	_ = c.SetSources(nil)
	_ = c.PollChannels(context.Background())
	if len(fixture.before) != 4 {
		t.Fatal("removed channel still polled")
	}
}
func TestHistoryRequestsUseExactSourceOldestAnchorAndFifty(t *testing.T) {
	c := openTest(t, Config{})
	fixture := &catalogFixture{protocol: c.protocol}
	c.catalog = fixture
	_ = c.BeginDiscovery("approved")
	old := discoveryMessage("18095550123@s.whatsapp.net", "older", "old", true)
	old.Info.Timestamp = time.Now().Add(-time.Hour)
	c.handleEvent(old)
	c.handleEvent(discoveryMessage("18095550123@s.whatsapp.net", "newer", "new", false))
	c.handleEvent(discoveryMessage("18095550456@s.whatsapp.net", "unrelated", "other", false))
	if err := c.RequestOlder(context.Background(), "approved", SourceRef{"personal", selectedPhone}); err != nil {
		t.Fatal(err)
	}
	if fixture.requested != 50 || fixture.anchor.ID != "older" || !fixture.anchor.IsFromMe || fixture.anchor.Chat.String() != "18095550123@s.whatsapp.net" {
		t.Fatal(fixture.anchor, fixture.requested)
	}
}

type parallelCatalog struct {
	*catalogFixture
	started chan string
	release chan struct{}
	calls   atomic.Int32
}

func (f *parallelCatalog) GetJoinedGroups(ctx context.Context) ([]*types.GroupInfo, error) {
	f.calls.Add(1)
	f.started <- "group"
	select {
	case <-f.release:
		return nil, nil
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}
func (f *parallelCatalog) GetSubscribedNewsletters(ctx context.Context) ([]*types.NewsletterMetadata, error) {
	f.calls.Add(1)
	f.started <- "channel"
	select {
	case <-f.release:
		return nil, nil
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}
func TestCatalogsRunInParallelAndReuseTemporaryCache(t *testing.T) {
	c := openTest(t, Config{})
	_ = c.BeginDiscovery("search")
	fixture := &parallelCatalog{catalogFixture: &catalogFixture{protocol: c.protocol}, started: make(chan string, 2), release: make(chan struct{})}
	c.catalog = fixture
	finished := make(chan error, 1)
	go func() { _, _, err := c.EnumerateKind(context.Background(), "search", "all"); finished <- err }()
	for range 2 {
		select {
		case <-fixture.started:
		case <-time.After(time.Second):
			close(fixture.release)
			t.Fatal("group and Channel requests did not overlap")
		}
	}
	close(fixture.release)
	if err := <-finished; err != nil {
		t.Fatal(err)
	}
	if _, _, err := c.EnumerateKind(context.Background(), "search", "all"); err != nil {
		t.Fatal(err)
	}
	if fixture.calls.Load() != 2 {
		t.Fatal("catalog metadata was fetched again", fixture.calls.Load())
	}
}
func TestPersonalSearchSkipsRemoteGroupAndChannelCatalogs(t *testing.T) {
	c := openTest(t, Config{})
	_ = c.BeginDiscovery("search")
	fixture := &parallelCatalog{catalogFixture: &catalogFixture{protocol: c.protocol}, started: make(chan string, 2), release: make(chan struct{})}
	c.catalog = fixture
	defer close(fixture.release)
	if _, _, err := c.EnumerateKind(context.Background(), "search", "personal"); err != nil {
		t.Fatal(err)
	}
	if fixture.calls.Load() != 0 {
		t.Fatal("personal search called unrelated remote catalogs")
	}
}

func (f *catalogFixture) GetProfilePictureInfo(context.Context, types.JID, *whatsmeow.GetProfilePictureParams) (*types.ProfilePictureInfo, error) {
	return nil, errors.New("picture unavailable")
}
func (f *catalogFixture) GetNewsletterInfo(context.Context, types.JID) (*types.NewsletterMetadata, error) {
	return nil, errors.New("channel info unavailable")
}

func TestDefaultEnumerationDoesNotRequestChannels(t *testing.T) {
	c := openTest(t, Config{})
	_ = c.BeginDiscovery("default")
	fixture := &parallelCatalog{catalogFixture: &catalogFixture{protocol: c.protocol}, started: make(chan string, 2), release: make(chan struct{})}
	close(fixture.release)
	c.catalog = fixture
	if _, _, err := c.Enumerate(context.Background(), "default"); err != nil {
		t.Fatal(err)
	}
	if fixture.calls.Load() != 1 {
		t.Fatal("default enumeration queried Channels", fixture.calls.Load())
	}
	if kind := <-fixture.started; kind != "group" {
		t.Fatal(kind)
	}
}
