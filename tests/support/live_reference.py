"""Build the offline 0.1.17 outbound oracle from a read-only internal/ copy.

Run in a scratch directory. Redirect stdout to MOEPIE_LIVE_REFERENCE.
Only the old Go functions make the decisions. The injected host has an empty
system proxy, no environment proxy and no DNS results. No vendor is contacted.
"""
import argparse
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory


def extract(source, name):
    declaration = re.search(r"^func " + name + r"\(.*?^\}", source, re.M | re.S)
    if declaration is None:
        raise ValueError(f"missing legacy function {name}")
    return declaration.group()


HEADER = '''package main
import (
    "context"
    "crypto/tls"
    "encoding/json"
    "math/rand"
    "net"
    "net/http"
    "net/http/httptest"
    "net/url"
    "os"
    "strconv"
    "strings"
    "sync"
    "time"
)
var upstreamTLS *tls.Config
type choiceKey struct{}
type holdKey struct{}
type config struct { Proxy string }
var current config
var settings = struct{Load func() config}{func() config { return current }}
var netproxy = struct{Func func(*http.Request) (*url.URL, error)}{Func}
func liveSystem() (Proxy, string) { return Proxy{}, "" }
'''

MAIN = r'''
func main() {
    lanLookup = func(context.Context, string) ([]net.IPAddr, error) { return nil, nil }
    seed, err := strconv.ParseInt(os.Args[1], 10, 64)
    if err != nil { panic(err) }
    random := rand.New(rand.NewSource(seed))
    server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
        http.Redirect(w, r, "/next", 307)
    }))
    defer server.Close()
    req, _ := http.NewRequest("GET", server.URL, nil)
    if req.URL.Port() == "3425" || req.URL.Port() == "3430" { panic("reserved test port") }
    transport := plainVendorTransport(time.Second)
    defer transport.CloseIdleConnections()
    var rows []map[string]any
    for _, host := range []string{"api.invalid", "localhost", "x.localhost", "127.0.0.1", "10.1.2.3", "nas.local", "[::1]", "[fe80::1]", "100.64.0.7", "192.0.2.9"} {
        for _, global := range []string{"", "direct", "global.invalid:8081"} {
            current.Proxy = global
            for _, own := range []string{"", "direct", "http://own.invalid:8123", " https://other.invalid:8124 "} {
                target := "https://" + host + "/models"
                r, _ := http.NewRequest("GET", target, nil)
                r = r.WithContext(context.WithValue(r.Context(), choiceKey{}, strings.TrimSpace(own)))
                proxy, err := Func(r)
                if err != nil { panic(err) }
                selected := ""
                if proxy != nil { selected = proxy.String() }
                response, err := transport.RoundTrip(req.Clone(r.Context()))
                if err != nil { panic(err) }
                response.Body.Close()
                rows = append(rows, map[string]any{"global":global,"own":own,"url":target,"proxy":selected,"status":response.StatusCode})
            }
        }
    }
    random.Shuffle(len(rows), func(i,j int){rows[i],rows[j] = rows[j],rows[i]})
    if err := json.NewEncoder(os.Stdout).Encode(rows); err != nil { panic(err) }
}
'''


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("internal", type=Path)
    parser.add_argument("--seed", type=int, default=731217)
    args = parser.parse_args()
    proxy = (args.internal / "netproxy/netproxy.go").read_text(encoding="utf-8")
    lan = (args.internal / "netproxy/lan.go").read_text(encoding="utf-8")
    upstream = (args.internal / "gateway/upstream_transport.go").read_text(encoding="utf-8")
    functions = [extract(proxy, name) for name in (
        "Func", "Held", "choiceOf", "forChoice", "For", "Parse", "fromEnv",
        "envOf", "noProxy", "loopback", "bypassed",
    )]
    proxy_type = re.search(r"^type Proxy struct \{.*?^\}", proxy, re.M | re.S).group()
    source = "\n".join([HEADER, proxy_type, *functions, lan[lan.index("var lanLookup"):],
                        extract(upstream, "plainVendorTransport"), MAIN])
    env = {k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")}
    env.update(GOPROXY="off", GOTOOLCHAIN="local", GOENV="off")
    with TemporaryDirectory(dir=Path.cwd()) as scratch:
        go = Path(scratch) / "main.go"
        go.write_text(source, encoding="utf-8")
        subprocess.run(["go", "run", str(go), str(args.seed)], env=env, check=True, timeout=90)


if __name__ == "__main__":
    main()
