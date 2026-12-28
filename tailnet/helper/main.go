package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"os"
	"os/signal"
	"osminiai/tailnet/internal/node"
	"path/filepath"
	"strconv"
	"syscall"
	"time"
)

type options struct {
	dir, file, forward, name string
	port, parent             int
}

func parse(args []string) (o options, e error) {
	f := flag.NewFlagSet("tailnet", flag.ContinueOnError)
	f.StringVar(&o.dir, "state", "", "private state directory")
	f.StringVar(&o.file, "status", "", "status file")
	f.StringVar(&o.forward, "forward", "", "loopback destination")
	f.StringVar(&o.name, "hostname", "osminiai-pc", "node name")
	f.IntVar(&o.port, "listen-port", 7429, "tailnet port")
	f.IntVar(&o.parent, "parent-pid", 0, "owner process")
	if e = f.Parse(args); e != nil {
		return
	}
	h, p, _ := net.SplitHostPort(o.forward)
	n, err := strconv.ParseUint(p, 10, 16)
	if h != "127.0.0.1" || err != nil || n == 0 || o.port < 1 || o.port > 65535 || o.dir == "" || o.file == "" || o.parent < 0 || f.NArg() != 0 {
		e = fmt.Errorf("invalid helper arguments")
	}
	return
}
func write(path string, r node.Status) error {
	f, e := os.CreateTemp(filepath.Dir(path), ".status-*")
	if e != nil {
		return e
	}
	defer os.Remove(f.Name())
	e = json.NewEncoder(f).Encode(map[string]any{"state": r.State, "auth_url": r.URL, "ip4": r.IP, "error": r.Error, "pid": os.Getpid(), "updated": time.Now().Unix()})
	err := f.Close()
	if e != nil {
		return e
	}
	if err != nil {
		return err
	}
	return os.Rename(f.Name(), path)
}
func forward(c net.Conn, address string) {
	defer c.Close()
	d, e := net.DialTimeout("tcp", address, 5*time.Second)
	if e != nil {
		return
	}
	defer d.Close()
	done := make(chan struct{})
	copyTo := func(dst, src net.Conn) {
		io.Copy(dst, src)
		if w, ok := dst.(interface{ CloseWrite() error }); ok {
			w.CloseWrite()
		} else {
			dst.Close()
		}
	}
	go func() { copyTo(d, c); close(done) }()
	copyTo(c, d)
	<-done
}
func main() {
	log.SetOutput(io.Discard)
	// Always use interactive login, even if the desktop inherited CI credentials.
	for _, key := range []string{"TS_AUTHKEY", "TS_AUTH_KEY", "TS_CLIENT_SECRET", "TS_CLIENT_ID", "TS_ID_TOKEN", "TS_AUDIENCE", "TS_CONTROL_URL"} {
		os.Unsetenv(key)
	}
	o, e := parse(os.Args[1:])
	if e != nil {
		os.Exit(2)
	}
	if write(o.file, node.Status{State: "starting"}) != nil {
		os.Exit(1)
	}
	defer write(o.file, node.Status{State: "stopped"})
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, os.Interrupt, syscall.SIGTERM)
	s := node.New(o.dir, o.name)
	failed := make(chan error, 1)
	ready := make(chan struct{})
	go func() {
		l, e := s.Listen("tcp", fmt.Sprintf(":%d", o.port))
		if e != nil {
			failed <- e
			return
		}
		close(ready)
		for {
			c, e := l.Accept()
			if e != nil {
				failed <- e
				return
			}
			go forward(c, o.forward)
		}
	}()
	tick := time.NewTicker(time.Second)
	defer tick.Stop()
	var failure error
	for {
		select {
		case <-stop:
			return
		case failure = <-failed:
		case <-tick.C:
			if o.parent > 0 && !alive(o.parent) {
				return
			}
		}
		if failure != nil {
			// Record the failure and keep the status fresh (no busy loop) until stopped.
			write(o.file, node.Status{State: "error", Error: failure.Error()})
			for {
				select {
				case <-stop:
					return
				case <-tick.C:
					if o.parent > 0 && !alive(o.parent) {
						return
					}
					write(o.file, node.Status{State: "error", Error: failure.Error()})
				}
			}
		}
		select {
		case <-ready:
			write(o.file, node.Read(s))
		default:
			write(o.file, node.Status{State: "starting"})
		}
	}
}
