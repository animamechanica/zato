// Optional, unprivileged tailnet ingress for ZATO. Only local peers with
// access to the private state directory can use the control socket.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/url"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"strings"
	"syscall"
	"time"

	"tailscale.com/feature/buildfeatures"
	"tailscale.com/tailcfg"
)

type Config struct {
	Hostname   string   `json:"hostname"`
	ControlURL string   `json:"control_url"`
	Tags       []string `json:"tags"`
	API        bool     `json:"api"`
	Console    bool     `json:"console"`
	HTTPS      bool     `json:"https"`
}

type Saved struct {
	Enabled bool   `json:"enabled"`
	Config  Config `json:"config"`
}
type request struct {
	Action  string  `json:"action"`
	Config  *Config `json:"config,omitempty"`
	AuthKey string  `json:"auth_key,omitempty"`
}
type status struct {
	State       string `json:"state"`
	Login       string `json:"login_url,omitempty"`
	IP          string `json:"ip,omitempty"`
	DNS         string `json:"dns,omitempty"`
	API         string `json:"api_url,omitempty"`
	Console     string `json:"console_url,omitempty"`
	Certificate string `json:"certificate,omitempty"`
}
type response struct {
	Saved
	status
	Remembered bool   `json:"remembered"`
	Error      string `json:"error,omitempty"`
}

var hostname = regexp.MustCompile(`^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$`)

func (c Config) valid() bool {
	if !hostname.MatchString(c.Hostname) || !c.API && !c.Console || c.Console && !c.HTTPS || len(c.Tags) > 16 {
		return false
	}
	for _, t := range c.Tags {
		if tailcfg.CheckTag(t) != nil {
			return false
		}
	}
	if c.ControlURL == "" {
		return true
	}
	u, err := url.Parse(c.ControlURL)
	if err != nil || len(c.ControlURL) > 1024 || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.ForceQuery || u.Fragment != "" || strings.Contains(c.ControlURL, "#") {
		return false
	}
	// Plaintext coordination is only allowed on loopback for local test servers.
	return u.Scheme == "https" || u.Scheme == "http" && net.ParseIP(u.Hostname()).IsLoopback()
}

type manager struct {
	dir     string
	saved   Saved
	session *session
}

func (m *manager) profile() string {
	// Never reuse one coordinator's saved device on another network.
	digest := sha256.Sum256([]byte(m.saved.Config.ControlURL))
	return filepath.Join(m.dir, fmt.Sprintf("node-%x", digest[:16]))
}

func (m *manager) persist(s Saved) error {
	data, err := json.Marshal(s)
	if err != nil {
		return err
	}
	f, err := os.CreateTemp(m.dir, ".new-")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	if _, err = f.Write(data); err == nil {
		err = f.Sync()
	}
	if e := f.Close(); err == nil {
		err = e
	}
	if err == nil {
		err = os.Rename(f.Name(), filepath.Join(m.dir, "config.json"))
	}
	if err == nil {
		m.saved = s
	}
	return err
}
func (m *manager) load() error {
	m.saved.Config = Config{Hostname: "zato", API: true, HTTPS: true, Tags: []string{}}
	data, err := os.ReadFile(filepath.Join(m.dir, "config.json"))
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil || json.Unmarshal(data, &m.saved) != nil || !m.saved.Config.valid() {
		return errors.New("invalid network settings")
	}
	if m.saved.Enabled {
		m.start("")
	}
	return nil
}

func (m *manager) start(key string) {
	m.session = start(m.saved.Config, m.profile(), filepath.Join(m.dir, "ingress.sock"), key)
}

func (m *manager) close() {
	if m.session != nil {
		m.session.stop()
		m.session = nil
	}
}
func (m *manager) apply(r request) response {
	fail := func(code string) response { return response{Error: code} }
	if r.Action != "connect" && (r.Config != nil || r.AuthKey != "") {
		return fail("invalid_tailnet_settings")
	}
	switch r.Action {
	case "status":
	case "connect":
		if m.saved.Enabled {
			return fail("tailnet_active")
		}
		c := m.saved.Config
		if r.Config != nil {
			c = *r.Config
		}
		c.ControlURL = strings.TrimRight(c.ControlURL, "/")
		if !c.valid() || len(r.AuthKey) > 4096 || strings.ContainsAny(r.AuthKey, " \r\n\t") {
			return fail("invalid_tailnet_settings")
		}
		if m.persist(Saved{true, c}) != nil {
			return fail("tailnet_storage")
		}
		m.start(r.AuthKey)
	case "disconnect", "logout":
		if m.persist(Saved{false, m.saved.Config}) != nil {
			return fail("tailnet_storage")
		}
		m.close()
		// Forget only this local identity. Revocation of the device on the
		// coordination server is controlled by its administrator.
		if r.Action == "logout" && os.RemoveAll(m.profile()) != nil {
			return fail("tailnet_storage")
		}
	default:
		return fail("invalid_tailnet_settings")
	}
	info := status{State: "off"}
	if m.session != nil {
		info = m.session.get()
	}
	// A state file exists before the initial login has completed.
	_, err := os.Stat(filepath.Join(m.profile(), "joined"))
	return response{Saved: m.saved, status: info, Remembered: err == nil}
}

func (m *manager) serve(c net.Conn) {
	defer c.Close()
	c.SetDeadline(time.Now().Add(12 * time.Second))
	var r request
	d := json.NewDecoder(io.LimitReader(c, 16384))
	d.DisallowUnknownFields()
	if d.Decode(&r) != nil {
		json.NewEncoder(c).Encode(response{Error: "invalid_tailnet_settings"})
		return
	}
	json.NewEncoder(c).Encode(m.apply(r))
}

func run(dir string, managed bool) error {
	if dir == "" {
		return errors.New("specify -dir")
	}
	if err := os.Mkdir(dir, 0700); err != nil && !errors.Is(err, os.ErrExist) {
		return err
	}
	fi, err := os.Lstat(dir)
	if err != nil || !fi.IsDir() || fi.Mode().Perm()&0077 != 0 || int(fi.Sys().(*syscall.Stat_t).Uid) != os.Geteuid() {
		return errors.New("expected an owned, private state directory")
	}
	lock, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer lock.Close()
	if err = syscall.Flock(int(lock.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		return err
	}
	addr := filepath.Join(dir, "control.sock")
	if fi, e := os.Lstat(addr); e == nil && fi.Mode()&os.ModeSocket != 0 {
		if err = os.Remove(addr); err != nil {
			return err
		}
	}
	ln, err := net.Listen("unix", addr)
	if err != nil {
		return err
	}
	defer ln.Close()
	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()
	if managed {
		go func() { io.Copy(io.Discard, os.Stdin); cancel() }()
	}
	go func() { <-ctx.Done(); ln.Close() }()
	m := manager{dir: dir}
	if err = m.load(); err != nil {
		return err
	}
	defer m.close()
	for {
		c, e := ln.Accept()
		if e != nil {
			if ctx.Err() != nil {
				return nil
			}
			return e
		}
		// Serialize local commands including changes to the node's identity.
		m.serve(c)
	}
}

func main() {
	dir := flag.String("dir", "", "private ZATO tailnet state directory")
	managed := flag.Bool("managed", false, "exit when the gateway closes stdin")
	flag.Parse()
	if buildfeatures.HasLogTail {
		log.Fatal("build with -tags ts_omit_logtail")
	}
	syscall.Umask(0077)
	// Only explicit settings may enroll a device. Avoid inheriting credentials
	// or an alternate control server from an interactive shell.
	for _, env := range os.Environ() {
		key, _, _ := strings.Cut(env, "=")
		if strings.HasPrefix(key, "TS_") || strings.HasPrefix(key, "TSNET_") {
			os.Unsetenv(key)
		}
	}
	if err := run(*dir, *managed); err != nil {
		log.Fatal(err)
	}
}
