package main

import (
	"context"
	"crypto/tls"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"net/netip"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/tsnet"
	"tailscale.com/types/logger"
)

type session struct {
	cancel context.CancelFunc
	done   chan struct{}
	mu     sync.Mutex
	info   status
}

func (s *session) get() status     { s.mu.Lock(); defer s.mu.Unlock(); return s.info }
func (s *session) set(info status) { s.mu.Lock(); defer s.mu.Unlock(); s.info = info }
func (s *session) stop()           { s.cancel(); <-s.done }

func start(c Config, dir, socket, key string) *session {
	ctx, cancel := context.WithCancel(context.Background())
	s := &session{cancel: cancel, done: make(chan struct{}), info: status{State: "connecting"}}
	go func() {
		defer close(s.done)
		node := &tsnet.Server{
			Dir: dir, Hostname: c.Hostname, ControlURL: c.ControlURL,
			AdvertiseTags: c.Tags, AuthKey: key,
			Logf: logger.Discard, UserLogf: logger.Discard,
		}
		lc, err := node.LocalClient()
		if err != nil {
			s.set(status{State: "failed"})
			return
		}
		defer node.Close()
		s.run(ctx, node, lc, c, socket)
	}()
	return s
}

func after(ctx context.Context, d time.Duration) bool {
	select {
	case <-ctx.Done():
		return false
	case <-time.After(d):
		return true
	}
}

func (s *session) run(ctx context.Context, node *tsnet.Server, lc *local.Client, c Config, socket string) {
	var listener net.Listener
	stop := func() {
		if listener != nil {
			listener.Close()
			listener = nil
		}
	}
	defer stop()
	var current status
	joined := false
	lastOnline := time.Now()
	failed := make(chan struct{}, 2)
	for ctx.Err() == nil {
		q, cancel := context.WithTimeout(ctx, 3*time.Second)
		st, err := lc.StatusWithoutPeers(q)
		cancel()
		if err != nil || st.BackendState != "Running" || len(st.TailscaleIPs) == 0 {
			stop()
			info := status{State: "connecting"}
			if time.Since(lastOnline) > 45*time.Second {
				info.State = "failed"
			}
			if err == nil {
				switch st.BackendState {
				case "NeedsLogin":
					info.State = "login"
					if u, e := url.Parse(st.AuthURL); e == nil && u.Scheme == "https" && u.Hostname() != "" && u.User == nil {
						info.Login = u.String()
					}
				case "NeedsMachineAuth":
					info.State = "approval"
				case "Stopped":
					info.State = "failed"
				}
			}
			s.set(info)
			if !after(ctx, time.Second) {
				return
			}
			continue
		}
		lastOnline = time.Now()
		if !joined {
			joined = os.WriteFile(filepath.Join(node.Dir, "joined"), nil, 0600) == nil
		}
		info := status{State: "connecting", IP: st.TailscaleIPs[0].String()}
		if st.Self != nil {
			info.DNS = strings.TrimSuffix(st.Self.DNSName, ".")
		}
		domains := node.CertDomains()
		magicDNS := info.DNS != "" && st.CurrentTailnet != nil && st.CurrentTailnet.MagicDNSEnabled
		canIssue := magicDNS && slices.Contains(domains, info.DNS)
		if listener != nil && (info.IP != current.IP || info.DNS != current.DNS || c.HTTPS && !canIssue) {
			stop()
		}
		if listener == nil {
			var conf *tls.Config
			port, origin := ":80", "http://"+info.DNS
			if !magicDNS {
				origin = "http://" + st.TailscaleIPs[0].String()
				if st.TailscaleIPs[0].Is6() {
					origin = "http://[" + info.IP + "]"
				}
			}
			if c.HTTPS {
				if !canIssue {
					info.State = "no_certificate"
					info.Certificate = "unavailable"
					s.set(info)
					if !after(ctx, 10*time.Second) {
						return
					}
					continue
				}
				info.State = "certificate"
				info.Certificate = "pending"
				s.set(info)
				domain := info.DNS
				// Ask for only our own advertised DNS name, never a caller-selected name.
				q, cancel := context.WithTimeout(ctx, time.Minute)
				_, _, err := lc.CertPair(q, domain)
				cancel()
				if err != nil {
					info.State = "certificate_failed"
					info.Certificate = "failed"
					s.set(info)
					if !after(ctx, 5*time.Minute) {
						return
					}
					continue
				}
				conf = tlsConfig(domain, lc.GetCertificate)
				info.Certificate = "ready"
				port, origin = ":443", "https://"+domain
			}
			listener, err = node.Listen("tcp", port)
			if err != nil {
				s.set(status{State: "failed"})
				return
			}
			if conf != nil {
				listener = tls.NewListener(listener, conf)
			}
			mode := info.expose(c, origin)
			go accept(ctx, listener, mode, socket, failed)
			info.State = "ready"
			current = info
			s.set(info)
		}
		select {
		case <-ctx.Done():
			return
		case <-failed:
			s.set(status{State: "failed"})
			return
		case <-time.After(5 * time.Second):
		}
	}
}

// Each enabled router contributes one bit to the private ingress header.
// Both use the same TLS listener and enforce their own access policy.
func (info *status) expose(c Config, origin string) (mode byte) {
	if c.API {
		mode |= 1
		info.API = origin + "/v1"
	}
	if c.Console {
		mode |= 2
		info.Console = origin
	}
	return mode
}

func tlsConfig(domain string, lookup func(*tls.ClientHelloInfo) (*tls.Certificate, error)) *tls.Config {
	return &tls.Config{MinVersion: tls.VersionTLS12, GetCertificate: func(hi *tls.ClientHelloInfo) (*tls.Certificate, error) {
		if !strings.EqualFold(hi.ServerName, domain) {
			return nil, errors.New("unknown name")
		}
		return lookup(hi)
	}}
}

func accept(ctx context.Context, ln net.Listener, mode byte, socket string, failed chan<- struct{}) {
	slots := make(chan struct{}, 256)
	for {
		c, e := ln.Accept()
		if e != nil {
			if !errors.Is(e, net.ErrClosed) && ctx.Err() == nil {
				select {
				case failed <- struct{}{}:
				default:
				}
			}
			return
		}
		select {
		case slots <- struct{}{}:
			go func() { defer func() { <-slots }(); relay(ctx, c, mode, socket) }()
		default:
			c.Close()
		}
	}
}

// The private socket carries one authenticated peer address followed by
// unmodified HTTP/1 bytes. No HTTP parser, proxy buffering or stream replay.
func relay(ctx context.Context, peer net.Conn, mode byte, socket string) {
	defer peer.Close()
	cancel := context.AfterFunc(ctx, func() { peer.Close() })
	defer cancel()
	addr, err := netip.ParseAddrPort(peer.RemoteAddr().String())
	if err != nil {
		return
	}
	if tlsPeer, ok := peer.(*tls.Conn); ok {
		q, done := context.WithTimeout(ctx, 10*time.Second)
		err = tlsPeer.HandshakeContext(q)
		done()
		if err != nil {
			return
		}
	}
	d := net.Dialer{Timeout: 2 * time.Second}
	local, e := d.DialContext(ctx, "unix", socket)
	if e != nil {
		return
	}
	defer local.Close()
	var header [19]byte
	header[0] = mode
	ip := addr.Addr().As16()
	copy(header[1:17], ip[:])
	binary.BigEndian.PutUint16(header[17:], addr.Port())
	if _, err = local.Write(header[:]); err != nil {
		return
	}
	go func() {
		io.Copy(local, peer)
		local.(*net.UnixConn).CloseWrite()
	}()
	io.Copy(peer, local)
}
