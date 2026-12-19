package cli

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/daum110715/daumhost/server/internal/protocol"
	"github.com/daum110715/daumhost/server/internal/transport"
)

var aliases = map[string]string{
	"st": "status",
	"sh": "shell",
	"ws": "workspace",
}

type cmdSpec struct {
	takes    map[string]bool
	many     map[string]bool
	flags    map[string]bool
	anywhere bool
}

var commands = map[string]cmdSpec{
	"status":    {anywhere: true},
	"presets":   {anywhere: true},
	"run":       {takes: map[string]bool{"--src": true, "--out": true}},
	"shell":     {takes: map[string]bool{"--workspace": true, "--cwd": true, "--timeout": true}},
	"workspace": {takes: map[string]bool{"--path": true, "--env": true, "--unset": true}, many: map[string]bool{"--env": true, "--unset": true}, flags: map[string]bool{"--create": true}, anywhere: true},
	"ls":        {anywhere: true},
	"clip":      {takes: map[string]bool{"--file": true}, anywhere: true},
	"power":     {anywhere: true},
	"help":      {anywhere: true},
}

const mainHelp = `daumhost hands heavy jobs from this server to another machine, and looks after the workspaces there.

usage: daumhost <command> [options]

commands:
  status, st       whether the device is reached, what runs there, and its workspaces
  presets          the presets of the workspaces, and the arguments they take
  run              run a preset of a workspace, and fetch what it makes
  shell, sh        run a command in a workspace, as the owner allows
  workspace, ws    list the workspaces, or add, change or remove one
  ls               list a folder on the device, or its drives
  clip             what was copied on the device, or put something on its clipboard
  power            turn the device's screen off, or let it hibernate once the work is done
  help             show this help

Every command takes --json to print one JSON object and nothing else.
Exit status: 0 on success; job exit code if job failed; 1 on refusal/pre-run error; 2 on usage error; 3 if unreachable/paused/queue full.`

var commandHelp = map[string]string{
	"status":    "usage: daumhost status [--json]\n\nShow whether the device is reached, what runs or waits there, and its workspaces.",
	"presets":   "usage: daumhost presets [workspace] [--json]\n\nList the presets of all workspaces, or of one workspace, and the arguments they take.",
	"run":       "usage: daumhost run <workspace>/<preset> [args...] [--src DIR] [--out DIR] [--json]\n\nUpload matching input files from --src (default: .), run the preset, and write outputs to --out.",
	"shell":     "usage: daumhost shell [--workspace NAME] [--cwd REL] [--timeout SEC] [--json] -- <command...>\n\nRun a command on the device as permitted by its local Shell policy (disabled/auto/yolo).",
	"workspace": "usage: daumhost workspace [list]\n       daumhost workspace add <name> <path> [--create] [--env K=V]... [--json]\n       daumhost workspace set <name> [--path PATH] [--create] [--env K=V]... [--unset K]... [--json]\n       daumhost workspace remove <name> [--json]",
	"ls":        "usage: daumhost ls [path] [--json]\n\nList the device's drives (no path) or the entries in a folder.",
	"clip":      "usage: daumhost clip [--json]\n       daumhost clip ls [--json]\n       daumhost clip set [--file FILE] [text...] [--json]",
	"power":     "usage: daumhost power <screen-off|hibernate> [--json]\n\nTurn the device's screen off (after 60 s idle) or hibernate it (when idle and not busy).",
}

func isTTY(f *os.File) bool {
	info, err := f.Stat()
	return err == nil && (info.Mode()&os.ModeCharDevice) != 0
}

func Run(argv0 string, args []string) int {
	var xclipData []byte
	if filepath.Base(argv0) == "xclip" {
		handled, data, code := HandleXclip(args)
		if handled {
			return code
		}
		xclipData = data
		args = []string{"clip", "set"}
	}

	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" {
		fmt.Println(mainHelp)
		return 0
	}

	what := args[0]
	if full, ok := aliases[what]; ok {
		what = full
	}
	spec, ok := commands[what]
	if !ok {
		return usageError(fmt.Sprintf("unknown command: %s", args[0]), containsJSON(args))
	}

	jsonOut := false
	helpFlag := false
	singleOpts := map[string]string{}
	multiOpts := map[string][]string{}
	boolOpts := map[string]bool{}
	var words []string

	rest := args[1:]
	i := 0
	for ; i < len(rest); i++ {
		a := rest[i]
		if a == "--" {
			i++
			break
		}
		if a == "--json" {
			jsonOut = true
		} else if a == "-h" || a == "--help" {
			helpFlag = true
		} else if spec.flags[a] {
			boolOpts[strings.TrimPrefix(a, "--")] = true
		} else if spec.takes[a] {
			if i+1 >= len(rest) {
				return usageError(fmt.Sprintf("%s: a value", a), jsonOut || containsJSON(args))
			}
			i++
			key := strings.TrimPrefix(a, "--")
			if spec.many[a] {
				multiOpts[key] = append(multiOpts[key], rest[i])
			} else {
				singleOpts[key] = rest[i]
			}
		} else if strings.HasPrefix(a, "--") {
			return usageError(fmt.Sprintf("unknown option: %s", a), jsonOut || containsJSON(args))
		} else if spec.anywhere {
			words = append(words, a)
		} else {
			break
		}
	}
	words = append(words, rest[i:]...)

	if helpFlag {
		if txt, ok := commandHelp[what]; ok {
			fmt.Println(txt)
		} else {
			fmt.Println(mainHelp)
		}
		return 0
	}
	if what == "help" {
		if len(words) > 0 {
			target := words[0]
			if full, ok := aliases[target]; ok {
				target = full
			}
			if txt, ok := commandHelp[target]; ok {
				fmt.Println(txt)
				return 0
			}
			return usageError(fmt.Sprintf("unknown command: %s", words[0]), jsonOut)
		}
		fmt.Println(mainHelp)
		return 0
	}

	tell := func(msg string) {
		if !jsonOut {
			fmt.Fprintln(os.Stderr, msg)
		}
	}

	if what == "clip" && (len(words) == 0 || words[0] != "set") {
		return runClipRead(words, singleOpts, jsonOut)
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	client, hello, err := transport.Discover(ctx)
	if what == "status" {
		if err != nil {
			return finishJSON(jsonOut, map[string]any{"online": false, "error": err.Error()}, 3)
		}
		if hello.Protocol != protocol.Version {
			msg := fmt.Sprintf("protocol mismatch: worker uses version %d, CLI uses version %d", hello.Protocol, protocol.Version)
			return finishJSON(jsonOut, map[string]any{"online": true, "port": client.Endpoint.Port, "error": msg}, 1)
		}
		if jsonOut {
			out := struct {
				Online bool `json:"online"`
				Port   int  `json:"port"`
				*protocol.HelloResponse
			}{Online: true, Port: client.Endpoint.Port, HelloResponse: hello}
			return finishJSON(true, out, 0)
		}
		load := fmt.Sprintf("%d of %d running", len(hello.Running), hello.Limit)
		if hello.Queued > 0 {
			load += fmt.Sprintf(", %d queued", hello.Queued)
		}
		paused := ""
		if !hello.Accepting {
			paused = "; paused"
		}
		fmt.Printf("worker on port %d: %s; %s%s; Shell %s; manage: %s\n",
			client.Endpoint.Port, hello.Platform, load, paused, hello.Shell, hello.Manage)
		for _, j := range hello.Running {
			if j.Kind == "shell" {
				fmt.Printf("  #%d shell: %s\n", j.ID, j.Command)
			} else {
				fmt.Printf("  #%d %s/%s %s\n", j.ID, j.Workspace, j.Preset, strings.Join(j.Args, " "))
			}
		}
		printWorkspaces(hello.Workspaces)
		return 0
	}

	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": err.Error()}, 3)
	}
	if hello.Protocol != protocol.Version {
		msg := fmt.Sprintf("protocol mismatch: worker uses version %d, CLI uses version %d", hello.Protocol, protocol.Version)
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": msg}, 1)
	}

	switch what {
	case "presets":
		return runPresets(hello, words, jsonOut)
	case "workspace":
		if len(words) == 0 || words[0] == "list" {
			if jsonOut {
				return finishJSON(true, map[string]any{"ok": true, "workspaces": hello.Workspaces}, 0)
			}
			printWorkspaces(hello.Workspaces)
			return 0
		}
		return runWorkspaceMutate(ctx, client, hello, words, singleOpts, multiOpts, boolOpts, jsonOut, tell)
	case "ls":
		return runBrowse(ctx, client, hello, words, jsonOut, tell)
	case "power":
		return runPower(ctx, client, hello, words, jsonOut)
	case "clip":
		return runClipSet(ctx, client, hello, words, singleOpts, xclipData, jsonOut)
	case "run", "shell":
		return runJob(ctx, client, hello, what, words, singleOpts, jsonOut, tell)
	default:
		return usageError("unknown command", jsonOut)
	}
}

func runPresets(hello *protocol.HelloResponse, words []string, jsonOut bool) int {
	if len(words) > 1 {
		return usageError("presets: one workspace at most", jsonOut)
	}
	type presetItem struct {
		Workspace string `json:"workspace"`
		Name      string `json:"name"`
		protocol.PresetOffer
	}
	var list []presetItem
	for _, w := range hello.Workspaces {
		if len(words) == 1 && w.Name != words[0] {
			continue
		}
		for name, p := range w.Presets {
			list = append(list, presetItem{Workspace: w.Name, Name: name, PresetOffer: p})
		}
	}
	if len(words) == 1 && len(list) == 0 {
		foundWs := false
		for _, w := range hello.Workspaces {
			if w.Name == words[0] {
				foundWs = true
			}
		}
		if !foundWs {
			return finishJSON(jsonOut, map[string]any{"ok": false, "error": fmt.Sprintf("no workspace %q there", words[0])}, 1)
		}
	}
	if len(words) == 0 && len(hello.Workspaces) == 0 {
		if jsonOut {
			return finishJSON(true, map[string]any{"ok": true, "presets": []presetItem{}}, 0)
		}
		fmt.Println("no workspaces registered")
		return 0
	}
	sort.Slice(list, func(i, j int) bool {
		if list[i].Workspace != list[j].Workspace {
			return list[i].Workspace < list[j].Workspace
		}
		return list[i].Name < list[j].Name
	})
	if jsonOut {
		if list == nil {
			list = []presetItem{}
		}
		return finishJSON(true, map[string]any{"ok": true, "presets": list}, 0)
	}
	if len(list) == 0 {
		fmt.Println("no presets")
		return 0
	}
	for _, p := range list {
		fmt.Printf("%s/%s  %s\n", p.Workspace, p.Name, p.Description)
		if len(p.Args) > 0 {
			fmt.Printf("  arguments: %s\n", strings.Join(p.Args, "  |  "))
		} else {
			fmt.Println("  arguments: none")
		}
		if len(p.Upload) > 0 {
			fmt.Printf("  brings:    %s\n", strings.Join(p.Upload, ", "))
		}
		if p.Timeout != nil {
			fmt.Printf("  limit:     %d s\n", *p.Timeout)
		}
	}
	return 0
}

func runBrowse(ctx context.Context, client *transport.Client, hello *protocol.HelloResponse, words []string, jsonOut bool, tell func(string)) int {
	if len(words) > 1 {
		return usageError("ls: one path at most", jsonOut)
	}
	if !hello.HasFeature("browse") {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost on the device is too old for ls"}, 1)
	}
	var target any
	if len(words) == 1 {
		target = words[0]
	}
	body, _ := json.Marshal(map[string]any{"path": target})
	status, rawReply, errBody, err := client.PostStream(ctx, "/browse", body, false, func(ev protocol.StreamEvent) {
		if ev.Event == "pending" {
			tell("waiting for the owner's approval on the device (up to 5 minutes)")
		}
	})
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": fmt.Sprintf("lost the connection to the worker: %v", err)}, 3)
	}
	if status == 503 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost is paused"}, 3)
	}
	if status != 200 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": fmt.Sprintf("worker answered %d: %s", status, string(errBody))}, 1)
	}
	var reply protocol.BrowseReply
	_ = json.Unmarshal(rawReply, &reply)
	if jsonOut || !reply.OK {
		code := 0
		if !reply.OK {
			code = 1
		}
		return finishJSON(jsonOut, reply, code)
	}
	if reply.Path == nil {
		for _, e := range reply.Entries {
			fmt.Println(e.Name)
		}
		return 0
	}
	fmt.Println(*reply.Path)
	for _, e := range reply.Entries {
		suffix := ""
		if e.Type == "folder" {
			suffix = "/"
		}
		sz := ""
		if e.Size != nil {
			sz = formatBytes(*e.Size)
		}
		ts := strings.Repeat(" ", 16)
		if e.Modified != nil {
			ts = time.UnixMilli(*e.Modified).Format("2006-01-02 15:04")
		}
		fmt.Printf("  %s  %9s  %s%s\n", ts, sz, e.Name, suffix)
	}
	if len(reply.Entries) == 0 {
		fmt.Println("  (empty)")
	}
	if reply.More > 0 {
		fmt.Printf("  … and %d more\n", reply.More)
	}
	return 0
}

func runWorkspaceMutate(ctx context.Context, client *transport.Client, hello *protocol.HelloResponse, words []string, single map[string]string, multi map[string][]string, flags map[string]bool, jsonOut bool, tell func(string)) int {
	action := words[0]
	var name, path string
	switch action {
	case "add":
		if len(words) != 3 {
			return usageError("workspace add: a name and a path", jsonOut)
		}
		name, path = words[1], words[2]
	case "set", "remove":
		if len(words) != 2 {
			return usageError("workspace "+action+": a name", jsonOut)
		}
		name = words[1]
	default:
		return usageError("workspace: list, add, set or remove", jsonOut)
	}
	if flags["create"] && !hello.HasFeature("create") {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost on the device is too old for --create"}, 1)
	}
	envMap := map[string]string{}
	envRe := regexp.MustCompile(`(?s)^([A-Za-z_][A-Za-z0-9_]*)=(.*)$`)
	for _, pair := range multi["env"] {
		m := envRe.FindStringSubmatch(pair)
		if m == nil {
			return usageError("--env: NAME=value, not "+pair, jsonOut)
		}
		envMap[m[1]] = m[2]
	}
	if action == "add" && single["path"] != "" {
		return usageError("workspace add: pass the path as the second argument, not --path", jsonOut)
	}
	if action == "remove" && (single["path"] != "" || flags["create"] || len(envMap) > 0 || len(multi["unset"]) > 0) {
		return usageError("workspace remove: takes only the name", jsonOut)
	}
	if action == "add" && len(multi["unset"]) > 0 {
		return usageError("workspace add: --unset is for set", jsonOut)
	}
	if action == "set" && single["path"] == "" && len(envMap) == 0 && len(multi["unset"]) == 0 {
		return usageError("workspace set: give --path, --env or --unset", jsonOut)
	}
	reqObj := map[string]any{"action": action, "name": name}
	if path != "" {
		reqObj["path"] = path
	}
	if p, ok := single["path"]; ok {
		reqObj["path"] = p
	}
	if flags["create"] {
		reqObj["create"] = true
	}
	if len(envMap) > 0 {
		reqObj["env"] = envMap
	}
	if len(multi["unset"]) > 0 {
		reqObj["unset"] = multi["unset"]
	}
	body, _ := json.Marshal(reqObj)
	status, rawReply, errBody, err := client.PostStream(ctx, "/workspace", body, false, func(ev protocol.StreamEvent) {
		if ev.Event == "pending" {
			tell("waiting for the owner's approval on the device (up to 5 minutes)")
		}
	})
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "action": action, "error": err.Error()}, 3)
	}
	if status == 503 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "action": action, "error": "daumhost is paused"}, 3)
	}
	if status != 200 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "action": action, "error": fmt.Sprintf("worker answered %d: %s", status, string(errBody))}, 1)
	}
	var reply protocol.WorkspaceChangeReply
	_ = json.Unmarshal(rawReply, &reply)
	if jsonOut || !reply.OK {
		code := 0
		if !reply.OK {
			code = 1
		}
		return finishJSON(jsonOut, reply, code)
	}
	fmt.Printf("%s workspace %s\n", action, name)
	if reply.Created != nil {
		fmt.Printf("made the folder %s\n", *reply.Created)
	}
	if len(reply.Imported) > 0 {
		fmt.Printf("imported settings: %s\n", strings.Join(reply.Imported, ", "))
	}
	if reply.Workspace != nil {
		if reply.Workspace.Error != "" {
			fmt.Printf("  error: %s\n", reply.Workspace.Error)
		}
		if len(reply.Workspace.Missing) > 0 {
			fmt.Printf("  not set up yet: %s\n", strings.Join(reply.Workspace.Missing, ", "))
		}
		if len(reply.Workspace.Presets) > 0 {
			sort.Strings(reply.Workspace.Presets)
			fmt.Printf("  presets: %s\n", strings.Join(reply.Workspace.Presets, ", "))
		}
	}
	return 0
}

func runPower(ctx context.Context, client *transport.Client, hello *protocol.HelloResponse, words []string, jsonOut bool) int {
	if len(words) != 1 || (words[0] != "screen-off" && words[0] != "hibernate") {
		return usageError("power: screen-off or hibernate", jsonOut)
	}
	if !hello.HasFeature("power") {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost on the device is too old for power"}, 1)
	}
	body, _ := json.Marshal(map[string]string{"action": words[0]})
	status, respBody, err := client.PostJSON(ctx, "/power", body)
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": err.Error()}, 3)
	}
	if status == 503 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost is paused"}, 3)
	}
	var reply protocol.PowerReply
	_ = json.Unmarshal(respBody, &reply)
	if jsonOut || !reply.OK {
		code := 0
		if !reply.OK {
			code = 1
		}
		return finishJSON(jsonOut, reply, code)
	}
	if words[0] == "hibernate" {
		fmt.Printf("the device hibernates in %d s\n", reply.In)
	} else {
		fmt.Println("the device's screen is off")
	}
	return 0
}

func runClipRead(words []string, single map[string]string, jsonOut bool) int {
	if single["file"] != "" {
		return usageError("clip: --file is for set", jsonOut)
	}
	if len(words) > 1 || (len(words) == 1 && words[0] != "ls") {
		return usageError("clip: nothing, ls or set", jsonOut)
	}
	noneMsg := fmt.Sprintf("nothing copied on the device has come here yet (%s)", strings.Join(clipDirs(), " or "))
	if len(words) == 1 && words[0] == "ls" {
		var list []clipEntry
		for _, d := range clipDirs() {
			hist := filepath.Join(d, "history")
			entries, err := os.ReadDir(hist)
			if err != nil {
				continue
			}
			for _, e := range entries {
				name := e.Name()
				if strings.HasSuffix(name, ".txt") || strings.HasSuffix(name, ".png") {
					if st, err := statClip(filepath.Join(hist, name)); err == nil {
						list = append(list, st)
					}
				}
			}
		}
		sort.Slice(list, func(i, j int) bool { return list[i].At > list[j].At })
		if jsonOut {
			return finishJSON(true, map[string]any{"ok": true, "entries": list}, 0)
		}
		if len(list) == 0 {
			return finishJSON(false, map[string]any{"ok": false, "error": noneMsg}, 1)
		}
		for _, e := range list {
			ts := time.UnixMilli(e.At).Format("2006-01-02 15:04:05")
			kind := "text   "
			detail := e.Path
			if e.Type == "image" {
				kind = "picture"
			} else if raw, rerr := os.ReadFile(e.Path); rerr == nil {
				snippet := strings.Join(strings.Fields(string(raw)), " ")
				runes := []rune(snippet)
				if len(runes) > 60 {
					snippet = string(runes[:59]) + "…"
				}
				if snippet != "" {
					detail = snippet
				}
			}
			fmt.Printf("%s  %s  %8s  %s\n", ts, kind, formatBytes(e.Size), detail)
		}
		return 0
	}

	var cands []clipEntry
	for _, n := range []string{"latest.txt", "latest.png"} {
		if p := clipFind(n); p != "" {
			if st, err := statClip(p); err == nil {
				cands = append(cands, st)
			}
		}
	}
	if len(cands) == 0 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": noneMsg}, 1)
	}
	sort.Slice(cands, func(i, j int) bool { return cands[i].At > cands[j].At })
	latest := cands[0]
	if latest.Type == "image" {
		if jsonOut {
			return finishJSON(true, map[string]any{"ok": true, "path": latest.Path, "type": latest.Type, "size": latest.Size, "at": latest.At}, 0)
		}
		fmt.Println(latest.Path)
		return 0
	}
	raw, _ := os.ReadFile(latest.Path)
	if jsonOut {
		return finishJSON(true, map[string]any{"ok": true, "path": latest.Path, "type": latest.Type, "size": latest.Size, "at": latest.At, "text": string(raw)}, 0)
	}
	_, _ = os.Stdout.Write(raw)
	if isTTY(os.Stdout) && len(raw) > 0 && raw[len(raw)-1] != '\n' {
		fmt.Println()
	}
	return 0
}

func runClipSet(ctx context.Context, client *transport.Client, hello *protocol.HelloResponse, words []string, single map[string]string, xclipData []byte, jsonOut bool) int {
	if !hello.HasFeature("clip") {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost on the device is too old for clip set"}, 1)
	}
	if !hello.Clipboard {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "clipboard sync is disabled in local daumhost settings"}, 1)
	}
	given := words[1:]
	if single["file"] != "" && len(given) > 0 {
		return usageError("clip set: use either --file or text arguments, not both", jsonOut)
	}
	var data []byte
	var err error
	if xclipData != nil {
		data = xclipData
	} else if f := single["file"]; f != "" {
		data, err = os.ReadFile(f)
	} else if len(given) > 0 {
		data = []byte(strings.Join(given, " "))
	} else if isTTY(os.Stdin) {
		return usageError("clip set: give text, --file, or pipe data on stdin", jsonOut)
	} else {
		data, err = io.ReadAll(os.Stdin)
	}
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": err.Error()}, 1)
	}
	if len(data) == 0 || len(data) > protocol.MaxClipSize {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "clip set: empty or over 20 MB"}, 1)
	}
	kind := "text"
	payload := map[string]any{}
	if isPicture(data) {
		kind = "image"
		payload["type"] = "image"
		payload["data"] = base64.StdEncoding.EncodeToString(data)
	} else {
		payload["type"] = "text"
		payload["text"] = string(data)
	}
	body, _ := json.Marshal(payload)
	status, respBody, err := client.PostJSON(ctx, "/clip", body)
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": err.Error()}, 3)
	}
	if status == 503 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": "daumhost is paused"}, 3)
	}
	var reply protocol.ClipSetReply
	_ = json.Unmarshal(respBody, &reply)
	if jsonOut || !reply.OK {
		code := 0
		if !reply.OK {
			code = 1
		}
		return finishJSON(jsonOut, reply, code)
	}
	if xclipData != nil {
		return 0
	}
	fmt.Printf("put on the device's clipboard: %s, %s\n", kind, formatBytes(int64(len(data))))
	return 0
}

func runJob(ctx context.Context, client *transport.Client, hello *protocol.HelloResponse, what string, words []string, single map[string]string, jsonOut bool, tell func(string)) int {
	payload := map[string]any{}
	meta := map[string]any{}
	if what == "run" {
		if len(words) == 0 {
			return usageError("run: name the preset as <workspace>/<preset>", jsonOut)
		}
		parts := strings.Split(words[0], "/")
		if len(parts) != 2 || parts[0] == "" || parts[1] == "" {
			return usageError("run: name the preset as <workspace>/<preset>", jsonOut)
		}
		wsName, presetName := parts[0], parts[1]
		jobArgs := words[1:]
		var ws *protocol.WorkspaceOffer
		for idx := range hello.Workspaces {
			if hello.Workspaces[idx].Name == wsName {
				ws = &hello.Workspaces[idx]
				break
			}
		}
		if ws == nil {
			return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": fmt.Sprintf("no workspace %q there", wsName)}, 1)
		}
		preset, ok := ws.Presets[presetName]
		if !ok {
			return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": fmt.Sprintf("workspace %s has no preset %q", wsName, presetName)}, 1)
		}
		src := single["src"]
		if src == "" {
			src = "."
		}
		absSrc, _ := filepath.Abs(src)
		rels, err := Gather(absSrc, preset.Upload)
		if err != nil {
			return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": err.Error()}, 1)
		}
		files := map[string]string{}
		totalSize := 0
		for _, rel := range rels {
			if !SafeRel(rel) {
				continue
			}
			b, rerr := os.ReadFile(filepath.Join(absSrc, filepath.FromSlash(rel)))
			if rerr != nil {
				return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": rerr.Error()}, 1)
			}
			totalSize += len(b)
			files[rel] = base64.StdEncoding.EncodeToString(b)
		}
		if totalSize > protocol.MaxUploadSize {
			return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": "files over 48 MB limit"}, 1)
		}
		if len(preset.Upload) > 0 && len(files) == 0 {
			return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": fmt.Sprintf("none of the preset's files (%s) under %s", strings.Join(preset.Upload, ", "), absSrc)}, 1)
		}
		payload = map[string]any{
			"type":      "preset",
			"workspace": wsName,
			"preset":    presetName,
			"args":      jobArgs,
			"files":     files,
		}
		meta = map[string]any{
			"kind":      "preset",
			"workspace": wsName,
			"preset":    presetName,
			"args":      jobArgs,
		}
	} else {
		cmdStr := strings.Join(words, " ")
		if strings.TrimSpace(cmdStr) == "" {
			return usageError("shell: no command", jsonOut)
		}
		payload = map[string]any{"type": "shell", "command": cmdStr}
		if ws := single["workspace"]; ws != "" {
			payload["workspace"] = ws
		}
		if cwd := single["cwd"]; cwd != "" {
			payload["cwd"] = cwd
		}
		if tStr := single["timeout"]; tStr != "" {
			t, err := strconv.Atoi(tStr)
			if err != nil || t < 1 || t > 86400 {
				return usageError("--timeout: whole seconds from 1 to 86400", jsonOut)
			}
			payload["timeout"] = t
		}
		var wsMeta any = nil
		if ws := single["workspace"]; ws != "" {
			wsMeta = ws
		}
		meta = map[string]any{"kind": "shell", "command": cmdStr, "workspace": wsMeta}
	}

	gzBody, err := protocol.GzipJSON(payload)
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "error": err.Error()}, 1)
	}

	t0 := time.Now()
	waited := false
	status, rawReply, errBody, err := client.PostStream(ctx, "/job", gzBody, true, func(ev protocol.StreamEvent) {
		switch ev.Event {
		case "pending":
			tell("waiting for the owner's approval on the device (up to 5 minutes)")
		case "queued":
			waited = true
			if ev.Ahead > 0 {
				tell(fmt.Sprintf("queued on the device: %d jobs ahead", ev.Ahead))
			} else {
				tell("queued on the device: next to start")
			}
		case "started":
			if waited {
				tell("started")
			}
		}
	})
	if err != nil {
		return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": fmt.Sprintf("lost the connection to the worker: %v", err)}, 3)
	}
	if status == 429 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": "too many jobs are already waiting on the device"}, 3)
	}
	if status == 503 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": "daumhost is paused"}, 3)
	}
	if status != 200 {
		return finishJSON(jsonOut, map[string]any{"ok": false, "exitCode": nil, "error": fmt.Sprintf("worker answered %d: %s", status, string(errBody))}, 1)
	}

	var reply protocol.JobReply
	_ = json.Unmarshal(rawReply, &reply)

	var written []string
	var outDir any = nil
	if len(reply.Files) > 0 {
		dir := single["out"]
		if dir == "" {
			dir = filepath.Join(".tools", "results", time.Now().Format("2006-01-02T15-04-05"))
		}
		absOut, _ := filepath.Abs(dir)
		outDir = absOut
		var names []string
		for k := range reply.Files {
			if SafeRel(k) {
				names = append(names, k)
			}
		}
		sort.Strings(names)
		for _, name := range names {
			raw, decErr := base64.StdEncoding.DecodeString(reply.Files[name])
			if decErr != nil {
				continue
			}
			dst := filepath.Join(absOut, filepath.FromSlash(name))
			_ = os.MkdirAll(filepath.Dir(dst), 0o755)
			if os.WriteFile(dst, raw, 0o644) == nil {
				written = append(written, dst)
			}
		}
	}

	secs := float64(time.Since(t0).Milliseconds()/100) / 10.0
	exitStatus := 0
	if !reply.OK {
		if reply.Code == nil {
			exitStatus = 1
		} else {
			exitStatus = *reply.Code & 255
			if exitStatus == 0 {
				exitStatus = 1
			}
		}
	}

	if jsonOut {
		res := map[string]any{
			"ok":       reply.OK,
			"exitCode": reply.Code,
			"port":     client.Endpoint.Port,
			"seconds":  secs,
			"outDir":   outDir,
			"files":    written,
			"log":      reply.Log,
			"error":    nil,
		}
		for k, v := range meta {
			res[k] = v
		}
		if !reply.OK {
			if reply.Code != nil {
				res["error"] = fmt.Sprintf("exit code %d", *reply.Code)
			} else {
				lines := strings.Split(strings.TrimSpace(reply.Log), "\n")
				res["error"] = lines[len(lines)-1]
			}
		}
		return finishJSON(true, res, exitStatus)
	}

	if meta["kind"] == "shell" {
		fmt.Println(strings.TrimRight(reply.Log, "\r\n"))
		if reply.Code != nil {
			fmt.Printf("exit code: %d\n", *reply.Code)
		} else {
			fmt.Println("exit code: not started")
		}
	} else {
		trimmed := strings.TrimSpace(reply.Log)
		if trimmed != "" {
			lines := strings.Split(trimmed, "\n")
			if len(lines) > 20 {
				lines = lines[len(lines)-20:]
			}
			fmt.Println(strings.Join(lines, "\n"))
		}
	}
	for _, f := range written {
		fmt.Println(f)
	}
	label := "done"
	if !reply.OK {
		label = "failed"
	}
	fmt.Printf("%s in %.1f s\n", label, secs)
	return exitStatus
}

func printWorkspaces(list []protocol.WorkspaceOffer) {
	if len(list) == 0 {
		fmt.Println("no workspaces registered")
		return
	}
	for _, w := range list {
		par := ""
		if w.Parallel > 1 {
			par = fmt.Sprintf("  [up to %d at once]", w.Parallel)
		}
		fmt.Printf("\n%s  (%s)%s\n", w.Name, w.Path, par)
		if w.Error != "" {
			fmt.Printf("  error: %s\n", w.Error)
		}
		if len(w.Missing) > 0 {
			fmt.Printf("  not set up yet: %s\n", strings.Join(w.Missing, ", "))
		}
		pnames := make([]string, 0, len(w.Presets))
		for name := range w.Presets {
			pnames = append(pnames, name)
		}
		sort.Strings(pnames)
		for _, name := range pnames {
			fmt.Printf("  %s/%s  %s\n", w.Name, name, w.Presets[name].Description)
		}
	}
}

func containsJSON(args []string) bool {
	for _, a := range args {
		if a == "--json" {
			return true
		}
	}
	return false
}

func usageError(msg string, jsonOut bool) int {
	if jsonOut {
		return finishJSON(true, map[string]any{"ok": false, "error": msg}, 2)
	}
	fmt.Fprintln(os.Stderr, msg)
	return 2
}

func finishJSON(jsonOut bool, v any, status int) int {
	if jsonOut {
		enc := json.NewEncoder(os.Stdout)
		enc.SetIndent("", "  ")
		_ = enc.Encode(v)
		return status
	}
	if m, ok := v.(map[string]any); ok {
		if e, exists := m["error"]; exists && e != nil && e != "" {
			fmt.Fprintln(os.Stderr, e)
		}
	}
	return status
}

func formatBytes(n int64) string {
	switch {
	case n < 1024:
		return fmt.Sprintf("%d B", n)
	case n < 1024*1024:
		return fmt.Sprintf("%.1f KB", float64(n)/1024)
	case n < 1024*1024*1024:
		return fmt.Sprintf("%.1f MB", float64(n)/(1024*1024))
	default:
		return fmt.Sprintf("%.1f GB", float64(n)/(1024*1024*1024))
	}
}
