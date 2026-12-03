package main

import (
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestHostOnlyStripsPortAndDot(t *testing.T) {
	if got := hostOnly("Auth.Mesh.Worldtree.Network.:443"); got != "auth.mesh.worldtree.network" {
		t.Fatalf("got %q", got)
	}
	if got := hostOnly("auth.mesh.worldtree.network"); got != "auth.mesh.worldtree.network" {
		t.Fatalf("got %q", got)
	}
}

func TestParseUpstream(t *testing.T) {
	u, err := parseUpstream("10.42.58.227:8070")
	if err != nil || u.Host != "10.42.58.227:8070" || u.Scheme != "http" {
		t.Fatalf("parse: %v %v", u, err)
	}
	if _, err := parseUpstream(""); err == nil {
		t.Fatal("empty upstream should fail")
	}
	if _, err := parseUpstream("http://user:pass@host/path"); err == nil {
		t.Fatal("path should fail")
	}
}

func TestAliasRedirect(t *testing.T) {
	canonical := "auth.mesh.worldtree.network"
	alias := "auth.example.mesh.worldtree.network"
	h := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		host := hostOnly(r.Host)
		if host == alias {
			http.Redirect(w, r, "https://"+canonical+r.URL.RequestURI(), http.StatusFound)
			return
		}
		http.Error(w, "no", http.StatusMisdirectedRequest)
	})
	req := httptest.NewRequest(http.MethodGet, "https://"+alias+"/authorize?x=1", nil)
	req.Host = alias
	rr := httptest.NewRecorder()
	h.ServeHTTP(rr, req)
	if rr.Code != http.StatusFound {
		t.Fatalf("status %d", rr.Code)
	}
	if loc := rr.Header().Get("Location"); loc != "https://auth.mesh.worldtree.network/authorize?x=1" {
		t.Fatalf("location %q", loc)
	}
}
