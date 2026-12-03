// Command mjolnir-auth terminates TLS for the mesh auth origins and proxies
// the canonical name to the local IdentiKey. The per-node alias redirects to
// the canonical origin so the issuer URL and the passkey origin stay one name.
package main

import (
	"crypto/tls"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"strings"
	"time"
)

func main() {
	listen := flag.String("listen", "0.0.0.0:443", "TLS listen address")
	cert := flag.String("cert", "/etc/mjolnir/auth/fullchain.pem", "certificate chain")
	key := flag.String("key", "/etc/mjolnir/auth/privkey.pem", "private key")
	canonical := flag.String("canonical", "auth.mesh.worldtree.network", "issuer host")
	alias := flag.String("alias", "", "per-node host that redirects to the canonical issuer")
	upstreamFile := flag.String("upstream-file", "/etc/mjolnir/auth/upstream", "host:port of identikey-server")
	conduitFile := flag.String("conduit-upstream-file", "/etc/mjolnir/auth/conduit-upstream", "host:port of conduit for /_matrix callbacks")
	flag.Parse()

	if *canonical == "" || strings.ContainsAny(*canonical, " /\t") {
		log.Fatal("canonical host is empty or invalid")
	}

	certPEM, err := tls.LoadX509KeyPair(*cert, *key)
	if err != nil {
		log.Fatalf("load certificate: %v", err)
	}

	proxy := newProxy(*upstreamFile, *conduitFile, *canonical)
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		host := hostOnly(r.Host)
		switch host {
		case strings.ToLower(*canonical):
			file := *upstreamFile
			if strings.HasPrefix(r.URL.Path, "/_matrix/") {
				file = *conduitFile
			}
			raw := strings.TrimSpace(readUpstream(file))
			if _, err := parseUpstream(raw); err != nil {
				http.Error(w, "auth upstream is not configured\n", http.StatusServiceUnavailable)
				return
			}
			proxy.ServeHTTP(w, r)
		case strings.ToLower(*alias):
			if *alias == "" {
				http.Error(w, "unknown auth host", http.StatusMisdirectedRequest)
				return
			}
			target := "https://" + *canonical + r.URL.RequestURI()
			http.Redirect(w, r, target, http.StatusFound)
		default:
			http.Error(w, "unknown auth host", http.StatusMisdirectedRequest)
		}
	})

	srv := &http.Server{
		Addr:              *listen,
		Handler:           handler,
		ReadHeaderTimeout: 10 * time.Second,
		IdleTimeout:       120 * time.Second,
		TLSConfig: &tls.Config{
			MinVersion:   tls.VersionTLS12,
			Certificates: []tls.Certificate{certPEM},
		},
	}
	ln, err := net.Listen("tcp", *listen)
	if err != nil {
		log.Fatalf("listen %s: %v", *listen, err)
	}
	log.Printf("auth tls listening on %s canonical=%s alias=%s", *listen, *canonical, *alias)
	if err := srv.Serve(tls.NewListener(ln, srv.TLSConfig)); err != nil && err != http.ErrServerClosed {
		log.Fatal(err)
	}
}

func hostOnly(hostport string) string {
	host := hostport
	if h, _, err := net.SplitHostPort(hostport); err == nil {
		host = h
	}
	return strings.ToLower(strings.TrimSuffix(host, "."))
}

func newProxy(upstreamFile, conduitFile, canonical string) http.Handler {
	return &httputil.ReverseProxy{
		Rewrite: func(pr *httputil.ProxyRequest) {
			file := upstreamFile
			if strings.HasPrefix(pr.In.URL.Path, "/_matrix/") {
				file = conduitFile
			}
			raw := strings.TrimSpace(readUpstream(file))
			target, err := parseUpstream(raw)
			if err != nil {
				target = &url.URL{Scheme: "http", Host: "127.0.0.1:1"}
			}
			pr.SetURL(target)
			pr.Out.Host = canonical
			pr.Out.Header.Set("X-Forwarded-Proto", "https")
			pr.Out.Header.Set("X-Forwarded-Host", canonical)
		},
		ErrorHandler: func(w http.ResponseWriter, r *http.Request, err error) {
			file := upstreamFile
			if r != nil && strings.HasPrefix(r.URL.Path, "/_matrix/") {
				file = conduitFile
			}
			raw := strings.TrimSpace(readUpstream(file))
			log.Printf("upstream %s: %v", raw, err)
			http.Error(w, "auth upstream unreachable\n", http.StatusBadGateway)
		},
		Transport: &http.Transport{
			Proxy:                 nil,
			DialContext:           (&net.Dialer{Timeout: 5 * time.Second}).DialContext,
			ResponseHeaderTimeout: 30 * time.Second,
			IdleConnTimeout:       30 * time.Second,
		},
	}
}

func readUpstream(path string) string {
	b, err := os.ReadFile(path)
	if err != nil {
		return ""
	}
	return string(b)
}

func parseUpstream(raw string) (*url.URL, error) {
	if raw == "" || strings.ContainsAny(raw, " \t/") {
		return nil, fmt.Errorf("missing upstream")
	}
	if !strings.Contains(raw, "://") {
		raw = "http://" + raw
	}
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" || (u.Scheme != "http" && u.Scheme != "https") {
		return nil, fmt.Errorf("bad upstream")
	}
	return u, nil
}
