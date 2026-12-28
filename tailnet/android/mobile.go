package minitailnet

import (
	"encoding/json"
	"errors"
	"osminiai/tailnet/internal/node"
	"sync"
	_ "tailscale.com/feature/androidbin"
	"tailscale.com/tsnet"
	"time"
)

var mu, lifecycle sync.Mutex
var server *tsnet.Server
var status = node.Status{State: "stopped"}

func Start(dir string) error {
	mu.Lock()
	defer mu.Unlock()
	if server != nil {
		return nil
	}
	s := node.New(dir, "mini-phone")
	server = s
	status = node.Status{State: "starting"}
	go func() {
		// A previous node may still be closing the same state directory.
		lifecycle.Lock()
		defer lifecycle.Unlock()
		mu.Lock()
		current := server == s
		mu.Unlock()
		if !current {
			return
		}
		defer s.Close()
		for {
			r := node.Read(s)
			mu.Lock()
			if server != s {
				mu.Unlock()
				return
			}
			status = r
			mu.Unlock()
			time.Sleep(time.Second)
		}
	}()
	return nil
}
func Stop() {
	mu.Lock()
	defer mu.Unlock()
	server = nil
	status = node.Status{State: "stopped"}
}
func encode(m map[string]string) string { b, _ := json.Marshal(m); return string(b) }
func StatusJSON() string {
	mu.Lock()
	defer mu.Unlock()
	return encode(map[string]string{"state": status.State, "authUrl": status.URL, "ip4": status.IP, "error": status.Error})
}
func ProxyJSON() (string, error) {
	mu.Lock()
	defer mu.Unlock()
	if server == nil || status.State != "running" {
		return "", errors.New("Tailscale is not connected")
	}
	a, p, _, e := server.Loopback()
	return encode(map[string]string{"addr": a, "user": "tsnet", "pass": p}), e
}
