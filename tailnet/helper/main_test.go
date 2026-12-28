package main

import (
	"encoding/json"
	"io"
	"net"
	"os"
	"osminiai/tailnet/internal/node"
	"testing"
	"time"
)

func TestForward(t *testing.T) {
	l, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	defer l.Close()
	a, b := net.Pipe()
	defer a.Close()
	a.SetDeadline(time.Now().Add(time.Second * 3))
	go forward(b, l.Addr().String())
	c, e := l.Accept()
	if e != nil {
		t.Fatal(e)
	}
	defer c.Close()
	c.SetDeadline(time.Now().Add(time.Second * 3))
	for _, pair := range [][2]net.Conn{{a, c}, {c, a}} {
		if _, e := pair[0].Write([]byte("abc")); e != nil {
			t.Fatal(e)
		}
		buf := make([]byte, 3)
		if _, e := io.ReadFull(pair[1], buf); e != nil || string(buf) != "abc" {
			t.Fatal("forwarding failed")
		}
	}
}
func TestStatus(t *testing.T) {
	p := t.TempDir() + "/status.json"
	for _, state := range []string{"starting", "running"} {
		if e := write(p, node.Status{State: state}); e != nil {
			t.Fatal(e)
		}
		b, e := os.ReadFile(p)
		var v map[string]any
		if e != nil || json.Unmarshal(b, &v) != nil || v["state"] != state || v["pid"] != float64(os.Getpid()) || v["updated"] == nil {
			t.Fatal("invalid status")
		}
	}
}
func TestParse(t *testing.T) {
	args := []string{"--state", "dir", "--status", "file", "--forward", "127.0.0.1:1234"}
	if o, e := parse(args); e != nil || o.port != 7429 || o.name != "osminiai-pc" {
		t.Fatal("defaults")
	}
	args[5] = "0.0.0.0:80"
	if _, e := parse(args); e == nil {
		t.Fatal("accepted non-loopback")
	}
}
