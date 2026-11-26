package whatsapp

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"sync"
	"testing"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waAdv"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/proto/waWeb"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

const selectedPhone = "+18095550123"

type fakeTransport struct {
	qr             chan whatsmeow.QRChannelItem
	connected      chan struct{}
	mu             sync.Mutex
	sequence       []string
	sends, uploads int
	sendErr        error
	message        *waE2E.Message
	extra          whatsmeow.SendRequestExtra
	blockSend      chan struct{}
	onUpload       func()
	data           []byte
}

func (f *fakeTransport) ConnectContext(context.Context) error {
	f.mu.Lock()
	f.sequence = append(f.sequence, "connect")
	f.mu.Unlock()
	if f.connected != nil {
		close(f.connected)
	}
	return nil
}
func (f *fakeTransport) Disconnect() {}
func (f *fakeTransport) GetQRChannel(context.Context) (<-chan whatsmeow.QRChannelItem, error) {
	f.mu.Lock()
	f.sequence = append(f.sequence, "qr")
	f.mu.Unlock()
	return f.qr, nil
}
func (f *fakeTransport) SendMessage(ctx context.Context, to types.JID, msg *waE2E.Message, extra ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error) {
	if f.blockSend != nil {
		close(f.blockSend)
		<-ctx.Done()
		return whatsmeow.SendResponse{}, ctx.Err()
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	f.sends++
	f.message = msg
	f.extra = extra[0]
	return whatsmeow.SendResponse{ID: extra[0].ID, Timestamp: time.Unix(1000, 0)}, f.sendErr
}
func (f *fakeTransport) Upload(context.Context, []byte, whatsmeow.MediaType) (whatsmeow.UploadResponse, error) {
	f.uploads++
	if f.onUpload != nil {
		f.onUpload()
	}
	return whatsmeow.UploadResponse{URL: "https://media.invalid", DirectPath: "/media", MediaKey: []byte("key"), FileSHA256: []byte("hash"), FileEncSHA256: []byte("encrypted-hash")}, nil
}
func (f *fakeTransport) Download(context.Context, whatsmeow.DownloadableMessage) ([]byte, error) {
	return f.data, nil
}

func openTest(t *testing.T, cfg Config) *Client {
	t.Helper()
	c, err := Open(context.Background(), filepath.Join(t.TempDir(), "account"), cfg)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := c.Close(); err != nil {
			t.Error(err)
		}
	})
	return c
}

func TestPhoneJIDRejectsAmbiguousIdentifiers(t *testing.T) {
	for _, phone := range []string{"", "+", "18095550123", "+08095550123", "+1809 5550123", "+１８０９５５５０１２３", "+18095550123@s.whatsapp.net", "+123456", "+1234567890123456"} {
		if _, err := PhoneJID(phone); err == nil {
			t.Errorf("accepted %q", phone)
		}
	}
	jid, err := PhoneJID(selectedPhone)
	if err != nil || jid.String() != "18095550123@s.whatsapp.net" {
		t.Fatalf("%v %v", jid, err)
	}
}

func TestSessionRestoresSameIdentityAndIsolatesAccounts(t *testing.T) {
	directory := filepath.Join(t.TempDir(), "account?one#")
	c, err := Open(context.Background(), directory, Config{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = c.Close() })
	jid := types.NewADJID("18095550000", 0, 1)
	c.device.ID = &jid
	c.device.Account = &waAdv.ADVSignedDeviceIdentity{Details: []byte{}, AccountSignature: make([]byte, 64), AccountSignatureKey: make([]byte, 32), DeviceSignature: make([]byte, 64)}
	if err := c.device.Save(context.Background()); err != nil {
		t.Fatal(err)
	}
	key := *c.device.IdentityKey.Pub
	if err := c.Close(); err != nil {
		t.Fatal(err)
	}
	restored, err := Open(context.Background(), directory, Config{})
	if err != nil {
		t.Fatal(err)
	}
	defer restored.Close()
	wrong, err := Open(context.Background(), directory, Config{ExpectedPhone: "+18095550999"})
	if err == nil {
		_ = wrong.Close()
		t.Fatal("a different saved account was accepted")
	}
	if restored.device.ID == nil || *restored.device.ID != jid || *restored.device.IdentityKey.Pub != key {
		t.Fatal("identity was not restored")
	}
	other := openTest(t, Config{})
	if other.device.ID != nil || *other.device.IdentityKey.Pub == key {
		t.Fatal("another account reused the identity")
	}
	for path, mode := range map[string]os.FileMode{directory: 0700, filepath.Join(directory, "session.sqlite"): 0600} {
		stat, err := os.Stat(path)
		if err != nil || stat.Mode().Perm() != mode {
			t.Fatalf("private permissions for %s: %v %v", path, stat, err)
		}
	}
}

func TestSendRequiresSelectionAndPreservesUnknownOutcome(t *testing.T) {
	c := openTest(t, Config{})
	f := &fakeTransport{sendErr: context.DeadlineExceeded}
	c.wire = f
	id := c.NewMessageID()
	if _, err := c.SendText(context.Background(), selectedPhone, id, "hello"); !errors.Is(err, ErrChatNotSelected) {
		t.Fatal(err)
	}
	if f.sends != 0 {
		t.Fatal("sent with empty selection")
	}
	if err := c.SetChats([]string{selectedPhone}); err != nil {
		t.Fatal(err)
	}
	result, err := c.SendText(context.Background(), selectedPhone, id, "hello")
	var unknown *SendError
	if !errors.As(err, &unknown) || !errors.Is(err, context.DeadlineExceeded) || unknown.ID != id || result.ID != id || f.sends != 1 {
		t.Fatalf("result=%+v err=%v sends=%d", result, err, f.sends)
	}
	if f.extra.ID != id || f.message.GetConversation() != "hello" {
		t.Fatal("outbound operation changed")
	}
	if err := c.SetChats([]string{"invalid"}); err == nil || !c.selected(selectedPhone) {
		t.Fatal("invalid update replaced selection")
	}
}

func TestMediaSendChecksPolicyAfterUpload(t *testing.T) {
	c := openTest(t, Config{Chats: []string{selectedPhone}})
	f := &fakeTransport{onUpload: func() { _ = c.SetChats(nil) }}
	c.wire = f
	_, err := c.SendMedia(context.Background(), selectedPhone, c.NewMessageID(), Attachment{Kind: "image", MIME: "image/jpeg", Data: []byte("encoded")})
	if !errors.Is(err, ErrChatNotSelected) || f.sends != 0 || f.uploads != 1 {
		t.Fatalf("%v %+v", err, f)
	}
}

func TestAttachmentValidationAndEncryptedFields(t *testing.T) {
	c := openTest(t, Config{Chats: []string{selectedPhone}, MaxMediaBytes: 10})
	f := &fakeTransport{}
	c.wire = f
	for _, a := range []Attachment{
		{Kind: "image", MIME: "image/jpeg"},
		{Kind: "image", MIME: "video/mp4", Data: []byte("x")},
		{Kind: "audio", MIME: "audio/ogg", Caption: "lost caption", Data: []byte("x")},
		{Kind: "document", MIME: "application/pdf", Data: []byte("x")},
		{Kind: "image", MIME: "image/jpeg", Data: bytes.Repeat([]byte("x"), 11)},
	} {
		if _, err := c.SendMedia(context.Background(), selectedPhone, c.NewMessageID(), a); err == nil {
			t.Fatalf("accepted %+v", a)
		}
	}
	if f.uploads != 0 || f.sends != 0 {
		t.Fatal("invalid media reached transport")
	}
	for _, a := range []Attachment{
		{Kind: "image", MIME: "image/jpeg", Caption: "photo", Data: []byte("x")},
		{Kind: "video", MIME: "video/mp4", Data: []byte("x")},
		{Kind: "audio", MIME: "audio/ogg; codecs=opus", Data: []byte("x")},
		{Kind: "document", MIME: "application/pdf", Filename: "report.pdf", Data: []byte("x")},
	} {
		if _, err := c.SendMedia(context.Background(), selectedPhone, c.NewMessageID(), a); err != nil {
			t.Fatal(err)
		}
		var media whatsmeow.DownloadableMessage
		switch a.Kind {
		case "image":
			media = f.message.ImageMessage
		case "video":
			media = f.message.VideoMessage
		case "audio":
			media = f.message.AudioMessage
		case "document":
			media = f.message.DocumentMessage
		}
		if string(media.GetMediaKey()) != "key" || string(media.GetFileSHA256()) != "hash" || media.GetDirectPath() != "/media" {
			t.Fatal("missing encrypted attachment metadata")
		}
	}
}

func TestRunQRBeforeConnectAndCancellation(t *testing.T) {
	c := openTest(t, Config{})
	f := &fakeTransport{qr: make(chan whatsmeow.QRChannelItem, 2)}
	c.wire = f
	f.qr <- whatsmeow.QRChannelItem{Event: "code", Code: "private-qr", Timeout: time.Minute}
	f.qr <- whatsmeow.QRChannelSuccess
	ctx, cancel := context.WithCancel(context.Background())
	err := c.Run(ctx, func(q QRCode) {
		if q.Code != "private-qr" {
			t.Error(q)
		}
		cancel()
	})
	if !errors.Is(err, context.Canceled) || !reflect.DeepEqual(f.sequence, []string{"qr", "connect"}) {
		t.Fatalf("%v %v", err, f.sequence)
	}
}

func TestRunSurfacesPairingTimeout(t *testing.T) {
	c := openTest(t, Config{})
	f := &fakeTransport{qr: make(chan whatsmeow.QRChannelItem, 1)}
	c.wire = f
	f.qr <- whatsmeow.QRChannelTimeout
	if err := c.Run(context.Background(), func(QRCode) {}); err == nil {
		t.Fatal("timeout was hidden")
	}
}

func TestCloseCancelsRunAndPendingSend(t *testing.T) {
	c := openTest(t, Config{Chats: []string{selectedPhone}})
	f := &fakeTransport{qr: make(chan whatsmeow.QRChannelItem), connected: make(chan struct{}), blockSend: make(chan struct{})}
	c.wire = f
	runDone := make(chan error, 1)
	sendDone := make(chan error, 1)
	go func() { runDone <- c.Run(context.Background(), func(QRCode) {}) }()
	<-f.connected
	if err := c.Run(context.Background(), func(QRCode) {}); !errors.Is(err, ErrRunning) {
		t.Fatal(err)
	}
	go func() {
		_, err := c.SendText(context.Background(), selectedPhone, "PERSISTED123", "hello")
		sendDone <- err
	}()
	<-f.blockSend
	closed := make(chan error, 1)
	go func() { closed <- c.Close() }()
	select {
	case err := <-closed:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("Close hung")
	}
	if !errors.Is(<-runDone, context.Canceled) || !errors.Is(<-sendDone, context.Canceled) {
		t.Fatal("operations did not cancel")
	}
	if _, err := c.SendText(context.Background(), selectedPhone, "ID", "hello"); !errors.Is(err, ErrClosed) {
		t.Fatal(err)
	}
}

func TestEventsFilterLIDsGroupsReceiptsAndMedia(t *testing.T) {
	var got []Event
	c := openTest(t, Config{Chats: []string{selectedPhone}, OnEvent: func(e Event) { got = append(got, e) }})
	selected, _ := PhoneJID(selectedPhone)
	makeMessage := func(chat types.JID) *events.Message {
		return &events.Message{Info: types.MessageInfo{ID: "ID", MessageSource: types.MessageSource{Chat: chat}}, Message: &waE2E.Message{Conversation: proto.String("message")}}
	}
	c.handleEvent(makeMessage(types.NewJID("18095550999", types.DefaultUserServer)))
	c.handleEvent(makeMessage(types.NewJID("18095550123", types.HiddenUserServer)))
	c.handleEvent(makeMessage(types.NewJID("1234", types.GroupServer)))
	if len(got) != 0 {
		t.Fatal("unselected chat leaked")
	}
	msg := makeMessage(types.NewJID("999", types.HiddenUserServer))
	msg.Info.SenderAlt = selected
	c.handleEvent(msg)
	msg.Info.IsFromMe = true
	msg.Info.SenderAlt = types.EmptyJID
	msg.Info.RecipientAlt = selected
	c.handleEvent(msg)
	if len(got) != 2 || !got[1].Message.FromMe || got[0].Message.Chat != selectedPhone {
		t.Fatalf("%+v", got)
	}
	c.handleEvent(&events.Receipt{MessageSource: types.MessageSource{Chat: selected}, MessageIDs: []types.MessageID{"ID"}, Type: types.ReceiptTypeRead})
	if len(got) != 3 || got[2].Receipt.Type != "read" {
		t.Fatal("missing receipt")
	}
	msg = makeMessage(selected)
	msg.IsViewOnce = true
	c.handleEvent(msg)
	if len(got) != 3 {
		t.Fatal("view-once message exposed")
	}
	msg.IsViewOnce = false
	msg.Message = &waE2E.Message{ImageMessage: &waE2E.ImageMessage{Caption: proto.String("photo"), MediaKey: []byte("private-key"), Mimetype: proto.String("image/jpeg")}}
	c.handleEvent(msg)
	media := got[3].Message.Media
	msg.Message.ImageMessage.MediaKey[0] = 'X'
	if string(media.payload.GetMediaKey()) != "private-key" {
		t.Fatal("media was not copied")
	}
	c.wire = &fakeTransport{data: []byte("decrypted")}
	if b, err := c.Download(context.Background(), media); err != nil || string(b) != "decrypted" {
		t.Fatalf("%q %v", b, err)
	}
	other := openTest(t, Config{Chats: []string{selectedPhone}})
	if _, err := other.Download(context.Background(), media); err == nil {
		t.Fatal("cross-account download accepted")
	}
	_ = c.SetChats(nil)
	if _, err := c.Download(context.Background(), media); !errors.Is(err, ErrChatNotSelected) {
		t.Fatal(err)
	}
}

func TestHistoryIsOptInAndFilteredIncludingLID(t *testing.T) {
	var got []Event
	c := openTest(t, Config{Chats: []string{selectedPhone}, OnEvent: func(e Event) { got = append(got, e) }})
	h := &events.HistorySync{Data: &waHistorySync.HistorySync{Conversations: []*waHistorySync.Conversation{
		{ID: proto.String("999@lid"), PnJID: proto.String("18095550123@s.whatsapp.net"), Messages: []*waHistorySync.HistorySyncMsg{{Message: &waWeb.WebMessageInfo{Key: &waCommon.MessageKey{ID: proto.String("HISTORY1")}, Message: &waE2E.Message{Conversation: proto.String("selected")}}}}},
		{ID: proto.String("18095550999@s.whatsapp.net"), Messages: []*waHistorySync.HistorySyncMsg{{Message: &waWeb.WebMessageInfo{Key: &waCommon.MessageKey{ID: proto.String("EXCLUDED")}, Message: &waE2E.Message{Conversation: proto.String("excluded")}}}}},
	}}}
	c.handleEvent(h)
	if len(got) != 0 {
		t.Fatal("history enabled by default")
	}
	c.config.EnableHistory = true
	c.handleEvent(h)
	if len(got) != 1 || got[0].Message == nil || !got[0].Message.Historical || got[0].Message.Text != "selected" {
		t.Fatalf("%+v", got)
	}
}

func TestDownloadBodyLimitWithoutContentLength(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(200)
		w.(http.Flusher).Flush()
		_, _ = w.Write(bytes.Repeat([]byte("x"), 100))
	}))
	defer server.Close()
	client := &http.Client{Transport: boundedTransport{base: http.DefaultTransport, limit: 10}}
	resp, err := client.Get(server.URL)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	b, err := io.ReadAll(resp.Body)
	if !errors.Is(err, ErrMediaTooLarge) || len(b) > 11 {
		t.Fatalf("size=%d error=%v", len(b), err)
	}
	resp, err = client.Post(server.URL, "application/octet-stream", bytes.NewReader([]byte("x")))
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if b, err = io.ReadAll(resp.Body); err != nil || len(b) != 100 {
		t.Fatalf("upload metadata: size=%d error=%v", len(b), err)
	}
}
