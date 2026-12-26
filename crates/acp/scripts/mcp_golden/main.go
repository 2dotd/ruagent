// Command mcp_golden emits JSONL golden vectors for the Rust mcp.rs port.
//
// Stdlib-only (go run main.go, no go.mod, GOPROXY=off). Two kinds:
//
//	{"kind":"url","in":<raw>,"out":<valid>}   — the exact URL predicate of
//	validateClientMCPServers (mcp.go): url.Parse plus the scheme/hostname/
//	userinfo/'#'/opaque checks.
//	{"kind":"tool","ns":...,"name":...,"out":...} — clientMCPToolName
//	(mcp.go): "acp_" + hex(sha256(ns NUL name)[:24]).
//
// The Go test tables (mcp_test.go TestClientMCPValidation, mcp_remote_test.go
// TestClientRemoteMCPValidation) are included as the first vectors so the
// Rust parity test pins them too.
package main

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"net/url"
	"os"
	"strings"
)

// validEndpoint mirrors the URL branch of validateClientMCPServers (mcp.go).
func validEndpoint(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Hostname() == "" || u.User != nil || strings.Contains(raw, "#") || u.Opaque != "" {
		return false
	}
	return true
}

// toolName mirrors clientMCPToolName (mcp.go).
func toolName(namespace, name string) string {
	hash := sha256.Sum256([]byte(namespace + "\x00" + name))
	return fmt.Sprintf("acp_%x", hash[:24])
}

func main() {
	endpoints := []string{
		// mcp_remote_test.go endpoint table (all must be invalid).
		"relative",
		"file:///tmp/mcp",
		"unix:///tmp/mcp",
		"https:///mcp",
		"https://user:secret@example.org/mcp",
		"https://example.org/#",
		"https://example.org/#fragment",
		"https://example.org:bad/",
		"https://example.org/\x00",
		// mcp_remote_test.go mixed-test URLs (must be valid).
		"https://example.org/mcp?key=secret",
		"https://example.org/events",
		// Replica edge vectors: happy paths and the parse rules.
		"http://example.org",
		"https://example.org:8443/mcp",
		"HTTPS://EXAMPLE.ORG/MCP",
		"http://example.org/a?b=c",
		"http://127.0.0.1:8080/x",
		"https://[::1]:8080/mcp",
		"http://[::1]/x",
		"https://example.org:",
		"http://example.org:80",
		"http://ex%FEmple.org/",
		"https://ex%25ple.org/",
		"http:foo",
		"https:",
		"http://",
		"//example.org/x",
		"///foo",
		"https://example.org/%zz",
		"https://example.org/%c3",
		"https://exa%mple.org/",
		":8080",
		"1foo:bar",
		"https://example.org/path;p=q",
		"http://user@example.org/",
		"https://@example.org/",
		"mailto:foo@bar",
		"HTTP://EXAMPLE.ORG",
		"https://example.org/a b",
		"http://exa mple.org/",
		"https://example.org\t/x",
		"http://example.org:80:90/",
		"https://[::1",
		"http://a[b]c.org/",
	}
	enc := json.NewEncoder(os.Stdout)
	for _, e := range endpoints {
		if err := enc.Encode(map[string]any{"kind": "url", "in": e, "out": validEndpoint(e)}); err != nil {
			panic(err)
		}
	}
	tools := [][2]string{
		{"server", "tool"},
		{"", ""},
		{"a\x00b", "c"},
		{"ns with spaces", "t"},
		{"üni", "код"},
		{"a", "b\000c"},
		{"acp", "x"},
	}
	for _, p := range tools {
		if err := enc.Encode(map[string]any{"kind": "tool", "ns": p[0], "name": p[1], "out": toolName(p[0], p[1])}); err != nil {
			panic(err)
		}
	}
}
