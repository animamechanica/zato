package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"encoding/json"
	"io"
	"net"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestSharedOrigin(t *testing.T) {
	const origin = "https://gateway.example.test"
	for _, tc := range []struct {
		api, console       bool
		mode               byte
		apiURL, consoleURL string
	}{
		{true, false, 1, origin + "/v1", ""},
		{false, true, 2, "", origin},
		{true, true, 3, origin + "/v1", origin},
	} {
		var info status
		mode := info.expose(Config{API: tc.api, Console: tc.console, HTTPS: true}, origin)
		if mode != tc.mode || info.API != tc.apiURL || info.Console != tc.consoleURL {
			t.Errorf("mode %d: unexpected addresses %q %q", mode, info.API, info.Console)
		}
	}
}

func TestSettings(t *testing.T) {
	valid := Config{Hostname: "lab-1", API: true, HTTPS: true, Tags: []string{"tag:llm"}}
	for _, u := range []string{"", "https://control.example.test", "http://127.0.0.1:8080"} {
		valid.ControlURL = u
		if !valid.valid() {
			t.Fatal(u)
		}
	}
	for _, u := range []string{"http://control.example.test", "file:///tmp/x", "https://a:b@host", "https://host?q=x", "https://host#fragment"} {
		cfg := valid
		cfg.ControlURL = u
		if cfg.valid() {
			t.Fatal(u)
		}
	}
	for _, invalid := range []Config{
		{Hostname: "bad host", API: true},
		{Hostname: "zato", Console: true},
		{Hostname: "zato", HTTPS: true},
		{Hostname: "zato", API: true, Tags: []string{"owner"}},
	} {
		if invalid.valid() {
			t.Fatal(invalid)
		}
	}
}

func TestProfiles(t *testing.T) {
	m := manager{dir: t.TempDir()}
	if err := m.load(); err != nil {
		t.Fatal(err)
	}
	if m.saved.Enabled || !m.saved.Config.API || m.saved.Config.Console || !m.saved.Config.HTTPS {
		t.Fatal("unsafe defaults")
	}
	original := m.profile()
	m.saved.Config.ControlURL = "https://other.example.test"
	current := m.profile()
	if current == original {
		t.Fatal("shared identity")
	}
	for _, p := range []string{current, original} {
		if err := os.Mkdir(p, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(p, "joined"), nil, 0600); err != nil {
			t.Fatal(err)
		}
	}
	if !m.apply(request{Action: "disconnect"}).Remembered {
		t.Fatal("lost node")
	}
	if m.apply(request{Action: "logout"}).Remembered {
		t.Fatal("retained node")
	}
	if _, err := os.Stat(original); err != nil {
		t.Fatal("removed unrelated state")
	}
	fresh := manager{dir: m.dir}
	if err := fresh.load(); err != nil || fresh.saved.Config.ControlURL != m.saved.Config.ControlURL || fresh.saved.Enabled {
		t.Fatal("restart")
	}
	secret := "disposable-secret"
	r := m.apply(request{Action: "connect", Config: &Config{}, AuthKey: secret})
	raw, _ := json.Marshal(r)
	if r.Error == "" || bytes.Contains(raw, []byte(secret)) {
		t.Fatal("invalid configuration accepted or credential returned")
	}
}

type peerConn struct{ net.Conn }

func TestPrivateTLS(t *testing.T) {
	test := httptest.NewTLSServer(nil)
	defer test.Close()
	domain := test.Certificate().DNSNames[0]
	roots := x509.NewCertPool()
	roots.AddCert(test.Certificate())
	cfg := tlsConfig(domain, func(*tls.ClientHelloInfo) (*tls.Certificate, error) {
		return &test.TLS.Certificates[0], nil
	})
	for _, name := range []string{"", "another.example.test"} {
		if _, err := cfg.GetCertificate(&tls.ClientHelloInfo{ServerName: name}); err == nil {
			t.Fatal("unexpected SNI accepted")
		}
	}
	a, b := net.Pipe()
	defer a.Close()
	defer b.Close()
	ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
	defer cancel()
	server := tls.Server(a, cfg)
	client := tls.Client(b, &tls.Config{RootCAs: roots, ServerName: domain})
	result := make(chan error, 1)
	go func() { result <- server.HandshakeContext(ctx) }()
	if err := client.HandshakeContext(ctx); err != nil {
		t.Fatal(err)
	}
	if err := <-result; err != nil {
		t.Fatal(err)
	}
}

func (peerConn) RemoteAddr() net.Addr {
	return net.TCPAddrFromAddrPort(netip.MustParseAddrPort("100.95.1.2:1512"))
}

func TestRelay(t *testing.T) {
	dir, err := os.MkdirTemp("/tmp", "zt-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	path := filepath.Join(dir, "in")
	l, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	deadline := time.Now().Add(4 * time.Second)
	l.(*net.UnixListener).SetDeadline(deadline)
	a, b := net.Pipe()
	defer b.Close()
	b.SetDeadline(deadline)
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	go relay(ctx, peerConn{a}, 1, path)
	c, err := l.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	c.SetDeadline(deadline)
	var h [19]byte
	if _, e := io.ReadFull(c, h[:]); e != nil {
		t.Fatal(e)
	}
	addr, _ := netip.AddrFromSlice(h[1:17])
	if h[0] != 1 || addr.Unmap().String() != "100.95.1.2" || binary.BigEndian.Uint16(h[17:]) != 1512 {
		t.Fatal("missing peer")
	}
	line := "data: first\n"
	c.Write([]byte(line))
	if got, err := bufio.NewReader(b).ReadString('\n'); err != nil || got != line {
		t.Fatal("buffered first event")
	}
	b.Write([]byte{0, 255, 1})
	raw := make([]byte, 3)
	if _, err := io.ReadFull(c, raw); err != nil || !bytes.Equal(raw, []byte{0, 255, 1}) {
		t.Fatal("changed frame")
	}
	cancel()
	if n, e := c.Read(raw); n != 0 || e != io.EOF {
		t.Fatal("peer did not close", n, e)
	}
}
