package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestProfileStampTracksAllRuleFiles(t *testing.T) {
	dir := t.TempDir()
	read := func() string {
		value, err := profileStamp(dir)
		if err != nil {
			t.Fatal(err)
		}
		return value
	}
	for _, name := range []string{"profile.json", "system-rules.json", "corplink-rules.json"} {
		path := filepath.Join(dir, name)
		previous := read()
		for _, text := range []string{"{}", "{\n}"} {
			if err := os.WriteFile(path, []byte(text), 0600); err != nil {
				t.Fatal(err)
			}
			next := read()
			if next == previous || next != read() {
				t.Fatalf("%s 的变更标记无效", name)
			}
			previous = next
		}
		if err := os.Remove(path); err != nil {
			t.Fatal(err)
		}
		if previous == read() {
			t.Fatalf("未发现 %s 被删除", name)
		}
	}
}
