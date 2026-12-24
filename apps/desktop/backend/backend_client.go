package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"strings"
	"sync"
	"time"
)

type backendFailure struct {
	Code    string `json:"code"`
	Message string `json:"message"`
}

func (e *backendFailure) Error() string { return e.Message }

type backendClient struct {
	cli      string
	lifetime context.Context
	running  *sync.RWMutex
}

type operationDirKey struct{}

func (b backendClient) command(ctx context.Context, action string) (*exec.Cmd, func()) {
	b.running.RLock()
	ctx, cancel := context.WithCancel(ctx)
	stop := context.AfterFunc(b.lifetime, cancel)
	if b.lifetime.Err() != nil {
		cancel()
	}
	cmd := exec.CommandContext(ctx, b.cli, "desktop", action)
	configureDesktopCommand(cmd)
	cmd.Env = []string{"WAYLOOM_DESKTOP_MANAGED=1"}
	for _, item := range os.Environ() {
		name, _, _ := strings.Cut(item, "=")
		if !strings.EqualFold(name, "WAYLOOM_RULES_TOKEN") && !strings.EqualFold(name, "WAYLOOM_DESKTOP_MANAGED") {
			cmd.Env = append(cmd.Env, item)
		}
	}
	if dir, ok := ctx.Value(operationDirKey{}).(string); ok {
		cmd.Env = append(cmd.Env, "WAYLOOM_OPERATION_DIR="+dir)
	}
	cmd.WaitDelay = 2 * time.Second
	return cmd, func() { stop(); cancel(); b.running.RUnlock() }
}

func (b backendClient) run(ctx context.Context, action string, input []byte) ([]byte, error) {
	cmd, done := b.command(ctx, action)
	defer done()
	cmd.Stdin = bytes.NewReader(input)
	out, err := cmd.Output()
	if err != nil {
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		var exit *exec.ExitError
		if errors.As(err, &exit) && len(exit.Stderr) > 0 {
			var failure backendFailure
			if json.Unmarshal(exit.Stderr, &failure) == nil && failure.Code != "" {
				return nil, &failure
			}
			return nil, errors.New(strings.TrimSpace(string(exit.Stderr)))
		}
		return nil, fmt.Errorf("调用 Wayloom 后端失败: %w", err)
	}
	return out, nil
}

func (b backendClient) stream(ctx context.Context, operation string, request json.RawMessage, progress func(json.RawMessage)) (json.RawMessage, error) {
	cmd, done := b.command(ctx, operation+"-stream")
	defer done()
	cmd.Stdin = bytes.NewReader(request)
	var diagnostics bytes.Buffer
	cmd.Stderr = &diagnostics
	stream, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	decoder := json.NewDecoder(stream)
	var result json.RawMessage
	for {
		var packet json.RawMessage
		err = decoder.Decode(&packet)
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
			return nil, err
		}
		var final struct {
			Done   bool
			Result json.RawMessage
		}
		if err = json.Unmarshal(packet, &final); err != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
			return nil, err
		}
		if final.Done {
			result = final.Result
		} else {
			progress(packet)
		}
	}
	if err = cmd.Wait(); err != nil {
		var failure backendFailure
		if json.Unmarshal(diagnostics.Bytes(), &failure) == nil && failure.Code != "" {
			return nil, &failure
		}
		return nil, fmt.Errorf("%s 进程退出: %w", operation, err)
	}
	if result == nil {
		return nil, fmt.Errorf("%s 进程没有返回结果", operation)
	}
	return result, nil
}

func (b backendClient) text(ctx context.Context, action string, input []byte) (string, error) {
	out, err := b.run(ctx, action, input)
	return strings.TrimSpace(string(out)), err
}
