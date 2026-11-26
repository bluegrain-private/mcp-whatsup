// wa-client pairs and listens without sending any messages. The host application
// should call the library's explicit send methods from its reviewed outbox.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"

	qrcode "github.com/skip2/go-qrcode"
	"mechanic-helper/whatsapp"
)

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() error {
	session := flag.String("session", "", "private account directory (required)")
	chats := flag.String("chats", "", "confirmed E.164 chats, comma separated; default none")
	history := flag.Bool("history", false, "opt in to receiving available history")
	check := flag.Bool("check", false, "stop after obtaining a QR or connecting a restored session")
	flag.Parse()
	if *session == "" {
		return errors.New("-session is required")
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	var phones []string
	if *chats != "" {
		phones = strings.Split(*chats, ",")
	}
	qrPath := filepath.Join(*session, "pairing.png")
	c, err := whatsapp.Open(ctx, *session, whatsapp.Config{Chats: phones, EnableHistory: *history,
		OnEvent: func(e whatsapp.Event) {
			// Content is deliberately not printed by this pairing example.
			fmt.Fprintln(os.Stderr, e.Kind)
			if e.Kind == "connected" {
				_ = os.Remove(qrPath)
				if *check {
					cancel()
				}
			}
		},
	})
	if err != nil {
		return err
	}
	defer c.Close()
	defer os.Remove(qrPath)
	var renderErr error
	err = c.Run(ctx, func(q whatsapp.QRCode) {
		png, err := qrcode.Encode(q.Code, qrcode.Medium, 320)
		if err == nil {
			err = os.WriteFile(qrPath, png, 0600)
		}
		if err == nil {
			err = os.Chmod(qrPath, 0600)
		}
		if err != nil {
			renderErr = err
			cancel()
			return
		}
		fmt.Fprintf(os.Stderr, "Scan %s in Linked devices (expires in %s).\n", qrPath, q.ExpiresIn)
		if *check {
			cancel()
		}
	})
	if renderErr != nil {
		return renderErr
	}
	if errors.Is(err, context.Canceled) {
		return nil
	}
	return err
}
