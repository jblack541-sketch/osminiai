package node

import (
	"context"
	"tailscale.com/tsnet"
	"time"
)

func quiet(string, ...any) {}
func New(dir, name string) *tsnet.Server {
	return &tsnet.Server{Dir: dir, Hostname: name, Logf: quiet, UserLogf: quiet}
}

type Status struct{ State, URL, IP, Error string }

func Read(s *tsnet.Server) Status {
	c, e := s.LocalClient()
	if e != nil {
		return Status{State: "error", Error: e.Error()}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	st, e := c.StatusWithoutPeers(ctx)
	if e != nil {
		return Status{State: "error", Error: e.Error()}
	}
	r := Status{State: "starting"}
	switch st.BackendState {
	case "NeedsLogin", "NoState":
		r.State = "needs_login"
		r.URL = st.AuthURL
	case "Running":
		r.State = "running"
		for _, ip := range st.TailscaleIPs {
			if ip.Is4() {
				r.IP = ip.String()
				break
			}
		}
	case "NeedsMachineAuth":
		r.State = "error"
		r.Error = "Device needs administrator approval"
	case "Stopped":
		r.State = "stopped"
	}
	return r
}
