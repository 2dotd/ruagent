// Command filesystem_golden emits golden vectors for the Go path helpers
// that crates/acp/src/filesystem.rs reimplements (filepath.Clean/Join/Rel/
// Dir/Base/IsAbs). The Rust test file splices the output programmatically —
// never hand-copy the vectors (see docs/port/acp.md lessons).
//
// Run: go run main.go   (stdlib only; run on the target platform — the
// vectors encode that platform's filepath semantics, macOS/Linux = unix).
package main

import (
	"encoding/json"
	"os"
	"path/filepath"
)

type vec struct {
	Fn  string   `json:"fn"`
	In  []string `json:"in"`
	Out string   `json:"out"`
	Err string   `json:"err,omitempty"`
}

func main() {
	var out []vec

	cleans := []string{
		"", ".", "..", "/", "//", "///", "//a", "a//b",
		"/a/b/../c", "/a/../../b", "a/..", "../a", "../..",
		"a/b/..", "a/b/../..", "/a/./b", "./a", "a/.",
		"/a/b/", "a/", "/a/b/..", "/../..", "/a/..",
		"a/../../b", "./../a", "/home/././../..", "a/b/c/../../..",
		"/a//b//../c", "x/", "/x/y/..", "....", "..a", "a..",
		"/...", "/a/.../b", "/a/b/c/..", "a/b/c/../..", "/./.",
		"/a/./../b", "\\", "a\\b", "/tmp//double", ".hidden/..",
		"/..a/b", "/a/b/c/../../../d", "a/./b/./../c",
	}
	for _, c := range cleans {
		out = append(out, vec{Fn: "clean", In: []string{c}, Out: filepath.Clean(c)})
	}

	joins := [][]string{
		{"/a", "b"}, {"/a", "/b"}, {"a", ".."}, {"", "a"}, {"a", ""},
		{"", ""}, {"/", "a"}, {"/a/b", "../c"}, {"/a", "b", "c"},
		{"a", "b"}, {"/", "/"}, {"..", "a"}, {"/a", "..", "b"},
		{"x", "", "y"}, {"/a/", "b/"}, {""}, {"/home", "user", "docs", "..", "x"},
		{"/var/folders", "T", "..", "x.txt"},
	}
	for _, j := range joins {
		out = append(out, vec{Fn: "join", In: j, Out: filepath.Join(j...)})
	}

	rels := [][2]string{
		{"/a", "/a"}, {"/a", "/a/b"}, {"/a/b", "/a"}, {"/a", "/b"},
		{"/", "/a"}, {"/a", "/"}, {"/a/b", "/a/b/c/.."}, {"/a", "/ab"},
		{"/ab", "/a"}, {"/a/b", "/a/c"}, {"a", "b"}, {"/a", "b"},
		{"b", "/a"}, {"/", "/"}, {"/a", "/a/"}, {"//a", "//a/b"},
		{"/a/b/c", "/a"}, {"/a/..", "/b"}, {"a/b", "a"}, {"..", "a"},
		{"/", "a"}, {".", "a"}, {"a", "."}, {"/a/b", "/a/b"},
		{"/../a", "/a"}, {"a", "a/b"}, {"", "a"}, {"/a/b/c", "/a/b/c/d/.."},
		{"/x/y", "/x"}, {"/x", "/x/y"},
	}
	for _, r := range rels {
		v, err := filepath.Rel(r[0], r[1])
		e := ""
		if err != nil {
			e = err.Error()
		}
		out = append(out, vec{Fn: "rel", In: []string{r[0], r[1]}, Out: v, Err: e})
	}

	dirs := []string{
		"/a/b", "/a/b/", "/a", "/", "", "a", "/a/..", "/a/b/c",
		"//a", "a/b", "/a/b/..", "./a", ".", "..", "/a//b",
	}
	for _, d := range dirs {
		out = append(out, vec{Fn: "dir", In: []string{d}, Out: filepath.Dir(d)})
	}

	bases := []string{
		"/a/b", "/a/b/", "/", "", "a", "/a/..", "..", "/a/b/..",
		"//a", "a/", "/a//b", "/a/b/c", ".",
	}
	for _, b := range bases {
		out = append(out, vec{Fn: "base", In: []string{b}, Out: filepath.Base(b)})
	}

	abses := []string{"/a", "a", "/", "", "./a", "//a", "..", "C:\\a"}
	for _, a := range abses {
		out = append(out, vec{Fn: "is_abs", In: []string{a}, Out: boolStr(filepath.IsAbs(a))})
	}

	enc := json.NewEncoder(os.Stdout)
	for _, v := range out {
		if err := enc.Encode(v); err != nil {
			panic(err)
		}
	}
}

func boolStr(b bool) string {
	if b {
		return "true"
	}
	return "false"
}
