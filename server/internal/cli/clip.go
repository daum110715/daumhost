package cli

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"io"
	"os"
	"os/user"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

type clipEntry struct {
	Path string `json:"path"`
	Type string `json:"type"`
	Size int64  `json:"size"`
	At   int64  `json:"at"`
}

func clipDirs() []string {
	var homes []string
	if env := os.Getenv("DAUMHOST_HOMES"); env != "" {
		homes = strings.Split(env, string(os.PathListSeparator))
	} else {
		if h, err := os.UserHomeDir(); err == nil && h != "" {
			homes = append(homes, h)
		}
		if u, err := user.Current(); err == nil && u.HomeDir != "" {
			homes = append(homes, u.HomeDir)
		}
	}
	seen := make(map[string]bool)
	var dirs []string
	for _, h := range homes {
		if h == "" || seen[h] {
			continue
		}
		seen[h] = true
		dirs = append(dirs, filepath.Join(h, ".daumhost", "clipboard"))
	}
	return dirs
}

func clipFind(name string) string {
	type cand struct {
		path  string
		mtime time.Time
	}
	var cands []cand
	for _, d := range clipDirs() {
		p := filepath.Join(d, name)
		if st, err := os.Stat(p); err == nil {
			cands = append(cands, cand{path: p, mtime: st.ModTime()})
		}
	}
	if len(cands) == 0 {
		return ""
	}
	sort.Slice(cands, func(i, j int) bool { return cands[i].mtime.After(cands[j].mtime) })
	return cands[0].path
}

func statClip(p string) (clipEntry, error) {
	st, err := os.Stat(p)
	if err != nil {
		return clipEntry{}, err
	}
	kind := "text"
	if strings.HasSuffix(strings.ToLower(p), ".png") {
		kind = "image"
	}
	return clipEntry{
		Path: p,
		Type: kind,
		Size: st.Size(),
		At:   st.ModTime().UnixMilli(),
	}, nil
}

func isPicture(b []byte) bool {
	if len(b) > 8 && binary.BigEndian.Uint32(b[:4]) == 0x89504e47 {
		return true
	}
	if len(b) > 3 && b[0] == 0xff && b[1] == 0xd8 && b[2] == 0xff {
		return true
	}
	if len(b) > 6 && (bytes.HasPrefix(b, []byte("GIF87a")) || bytes.HasPrefix(b, []byte("GIF89a"))) {
		return true
	}
	if len(b) > 14 && b[0] == 0x42 && b[1] == 0x4d && int(binary.LittleEndian.Uint32(b[2:6])) == len(b) {
		return true
	}
	if len(b) > 4 && (bytes.Equal(b[:4], []byte{0x49, 0x49, 0x2a, 0x00}) || bytes.Equal(b[:4], []byte{0x4d, 0x4d, 0x00, 0x2a})) {
		return true
	}
	return false
}

// HandleXclip emulates xclip when invoked via a symlink named `xclip`.
func HandleXclip(args []string) (bool, []byte, int) {
	known := []string{"out", "in", "target", "selection", "display", "loops", "filter", "rmlastnl", "quiet", "silent", "verbose", "noutf8", "sensitive", "version", "help"}
	flags := make(map[string]bool)
	vals := make(map[string]string)
	var files []string

	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == "--" {
			files = append(files, args[i+1:]...)
			break
		}
		if strings.HasPrefix(arg, "-") {
			trimmed := strings.TrimLeft(arg, "-")
			var matched string
			for _, k := range known {
				if trimmed != "" && strings.HasPrefix(k, trimmed) {
					matched = k
					break
				}
			}
			if matched == "" {
				files = append(files, arg)
				continue
			}
			if matched == "target" || matched == "selection" || matched == "display" || matched == "loops" {
				if i+1 < len(args) {
					i++
					vals[matched] = args[i]
				}
			} else {
				flags[matched] = true
			}
		} else {
			files = append(files, arg)
		}
	}

	if flags["version"] || flags["help"] {
		fmt.Println("xclip of daumhost: the device's clipboard (daumhost help clip)")
		return true, nil, 0
	}

	if flags["out"] {
		pngPath := clipFind("latest.png")
		txtPath := clipFind("latest.txt")
		target := vals["target"]
		if target == "" {
			target = "UTF8_STRING"
		}
		textTargets := []string{"UTF8_STRING", "STRING", "TEXT", "text/plain", "text/plain;charset=utf-8"}
		if target == "TARGETS" {
			var list []string
			if pngPath != "" {
				list = append(list, "image/png")
			}
			if txtPath != "" {
				list = append(list, textTargets...)
			}
			if len(list) == 0 {
				return true, nil, 1
			}
			fmt.Printf("TARGETS\n%s\n", strings.Join(list, "\n"))
			return true, nil, 0
		}
		isText := false
		for _, t := range textTargets {
			if strings.EqualFold(t, target) {
				isText = true
				break
			}
		}
		var file string
		if target == "image/png" && pngPath != "" {
			file = pngPath
		} else if isText && txtPath != "" {
			file = txtPath
		}
		if file == "" {
			if !flags["quiet"] && !flags["silent"] {
				fmt.Fprintf(os.Stderr, "Error: target %s not available\n", target)
			}
			return true, nil, 1
		}
		data, err := os.ReadFile(file)
		if err != nil {
			return true, nil, 1
		}
		if flags["rmlastnl"] && len(data) > 0 && data[len(data)-1] == '\n' {
			data = data[:len(data)-1]
			if len(data) > 0 && data[len(data)-1] == '\r' {
				data = data[:len(data)-1]
			}
		}
		_, _ = os.Stdout.Write(data)
		return true, nil, 0
	}

	var data []byte
	var err error
	if len(files) > 0 {
		var buf bytes.Buffer
		for _, f := range files {
			b, rerr := os.ReadFile(f)
			if rerr != nil {
				fmt.Fprintf(os.Stderr, "xclip: %v\n", rerr)
				return true, nil, 1
			}
			buf.Write(b)
		}
		data = buf.Bytes()
	} else {
		data, err = io.ReadAll(os.Stdin)
		if err != nil {
			fmt.Fprintf(os.Stderr, "xclip: %v\n", err)
			return true, nil, 1
		}
	}
	if flags["filter"] {
		_, _ = os.Stdout.Write(data)
	}
	return false, data, 0
}
